//! The interactive GPUI rich-text editor.
//!
//! Renders the [`RichDocument`] with per-run styling, squiggle underlines for
//! misspelled words from the pluggable [`SpellChecker`], and a toggleable
//! formatting bar (⌘⇧F): Bold, Italic, Underline, Size 2/3/4 and a Link
//! popover with `https://`/`mailto:` enforcement. Cursor, selection and
//! typing come from [`crate::text_edit`]; formatting applies to the selection.

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::rich_document::{FontSizeStep, RichDocument};
use super::rich_html::safe_href;
use super::spell::{DictionaryChecker, SpellChecker, SpellMark, SpellSession, strip_german_clitic};
use crate::text_edit::{
    StyledRun, TextCore, TextField, TextHost, TextLook, mark_composition, plain_run,
    selection_color, split_runs, text_area,
};

actions!(
    ferripost,
    [
        ToggleFormatBar,
        EditorBold,
        EditorItalic,
        EditorUnderline,
        EditorSizeSmall,
        EditorSizeNormal,
        EditorSizeLarge,
        EditorLinkPopover
    ]
);

/// Typing pauses this long before the text is checked.
const SPELL_DELAY: Duration = Duration::from_millis(400);
/// The corrections stay open while the mouse moves to them.
const TIP_LINGER: Duration = Duration::from_millis(250);

/// Corrections for the misspelled word under the mouse.
struct SpellTip {
    mark: SpellMark,
    at: gpui::Point<gpui::Pixels>,
    /// `None` while they are being looked up.
    suggestions: Option<Vec<String>>,
}

/// The rich-text editor view with formatting bar and spellcheck squiggles.
pub struct RichEditorView {
    pub(crate) env: ComposerEnv,
    core: TextCore,
    show_format_bar: bool,
    spell: Option<Arc<dyn SpellChecker>>,
    session: Arc<SpellSession>,
    spell_task: Option<gpui::Task<()>>,
    misspelled: Vec<SpellMark>,
    tip: Option<SpellTip>,
    tip_hovered: bool,
    tip_task: Option<gpui::Task<()>>,
    link_popover: bool,
    link_draft: String,
    link_error: bool,
    link_focus: FocusHandle,
    link_wants_focus: bool,
    /// Take the keyboard once the editor is on screen.
    wants_focus: bool,
}

impl RichEditorView {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        // ⌘⇧F toggles the formatting bar (port of the composer 'format'
        // shortcut).
        let scope = Some("RichEditor");
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-shift-f", ToggleFormatBar, scope),
            gpui::KeyBinding::new("cmd-b", EditorBold, scope),
            gpui::KeyBinding::new("cmd-i", EditorItalic, scope),
            gpui::KeyBinding::new("cmd-u", EditorUnderline, scope),
        ]);
        Self {
            env,
            core: TextCore::new(cx.focus_handle(), true),
            show_format_bar: false,
            // Tests that need it bring their own.
            spell: (!cfg!(test)).then(DictionaryChecker::shared),
            session: SpellSession::shared(),
            spell_task: None,
            misspelled: Vec::new(),
            tip: None,
            tip_hovered: false,
            tip_task: None,
            link_popover: false,
            link_draft: String::new(),
            link_error: false,
            link_focus: cx.focus_handle(),
            link_wants_focus: false,
            wants_focus: false,
        }
    }

    pub fn set_locked(&mut self, locked: bool) {
        self.core.locked = locked;
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<gpui::SharedString>) {
        self.core.placeholder = placeholder.into();
    }

    /// Takes the keyboard with the next frame.
    pub fn request_focus(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = true;
        cx.notify();
    }

    /// Adds a dictated text as its own paragraph.
    pub fn append_paragraph(&mut self, text: &str, cx: &mut Context<Self>) {
        self.with_document(
            |doc| {
                doc.set_cursor(doc.len_chars());
                let text = text.trim();
                if doc.to_plain_text().trim().is_empty() {
                    doc.insert_text(text);
                } else {
                    doc.insert_text(&format!("\n\n{text}"));
                }
            },
            cx,
        );
    }

    /// An editor with its own dictionary.
    pub fn with_spellchecker(
        env: ComposerEnv,
        spell: Arc<dyn SpellChecker>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(env, cx);
        view.spell = Some(spell);
        view.session = Arc::default();
        view
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.core.focus.clone()
    }

    pub fn document(&self) -> &RichDocument {
        &self.core.doc
    }

    pub fn misspelled(&self) -> &[SpellMark] {
        &self.misspelled
    }

    pub fn is_format_bar_visible(&self) -> bool {
        self.show_format_bar
    }

    /// Whether the link popover is open.
    pub fn is_link_popover_open(&self) -> bool {
        self.link_popover
    }

    /// The current link popover URL draft.
    pub fn link_draft(&self) -> &str {
        &self.link_draft
    }

    /// Mutates the document (selection, formatting, text), then refreshes the
    /// spellcheck marks and repaints.
    pub fn with_document(&mut self, f: impl FnOnce(&mut RichDocument), cx: &mut Context<Self>) {
        f(&mut self.core.doc);
        self.schedule_spell(cx);
        cx.notify();
    }

    pub fn set_document(&mut self, doc: RichDocument, cx: &mut Context<Self>) {
        self.core.doc = doc;
        self.schedule_spell(cx);
        cx.notify();
    }

    /// Inserts typed/dictated text at the cursor (replacing the selection).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.insert_text(text), cx);
    }

    /// Checks the text once typing pauses, away from the main thread.
    fn schedule_spell(&mut self, cx: &mut Context<Self>) {
        self.tip = None;
        let Some(checker) = self.spell.clone() else {
            return;
        };
        let session = self.session.clone();
        self.spell_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SPELL_DELAY).await;
            let Ok(text) = view.read_with(cx, |view, _| view.core.doc.to_plain_text().to_owned())
            else {
                return;
            };
            let checked = text.clone();
            let marks = cx
                .background_executor()
                .spawn(async move { session.find_misspellings(&checked, &*checker) })
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.core.doc.to_plain_text() == text {
                    view.misspelled = marks;
                    cx.notify();
                }
            });
        }));
    }

    /// The marks to show: the word that is being typed is not finished yet.
    fn shown_marks(&self, focused: bool) -> impl Iterator<Item = &SpellMark> {
        let cursor = focused.then(|| self.core.doc.cursor());
        self.misspelled.iter().filter(move |mark| {
            !self.core.locked && !cursor.is_some_and(|at| (mark.start..=mark.end).contains(&at))
        })
    }

    /// Opens the corrections when the mouse is over a marked word.
    fn hover_word(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.misspelled.is_empty() && self.tip.is_none() {
            return;
        }
        let focused = self.core.focus.is_focused(window);
        let hit = self.shown_marks(focused).find_map(|mark| {
            let boxes = self.core.boxes(&(mark.start..mark.end));
            let area = boxes.iter().find(|area| area.contains(&event.position))?;
            Some((mark.clone(), area.bottom_left()))
        });
        let Some((mark, at)) = hit else {
            self.close_tip_soon(cx);
            return;
        };
        self.tip_task = None;
        if self.tip.as_ref().is_some_and(|tip| tip.mark == mark) {
            return;
        }
        let word = strip_german_clitic(&mark.word).to_owned();
        self.tip = Some(SpellTip {
            mark: mark.clone(),
            at,
            suggestions: None,
        });
        cx.notify();
        let Some(checker) = self.spell.clone() else {
            return;
        };
        let found = cx
            .background_executor()
            .spawn(async move { checker.suggest(&word) });
        cx.spawn(async move |view, cx| {
            let found = found.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(tip) = view.tip.as_mut().filter(|tip| tip.mark == mark) {
                    tip.suggestions = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_tip_soon(&mut self, cx: &mut Context<Self>) {
        if self.tip.is_none() || self.tip_hovered || self.tip_task.is_some() {
            return;
        }
        self.tip_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(TIP_LINGER).await;
            let _ = view.update(cx, |view, cx| {
                view.tip_task = None;
                if !view.tip_hovered {
                    view.close_tip(cx);
                }
            });
        }));
    }

    fn close_tip(&mut self, cx: &mut Context<Self>) {
        self.tip = None;
        self.tip_hovered = false;
        cx.notify();
    }

    fn correct_word(&mut self, correction: &str, cx: &mut Context<Self>) {
        if let Some(tip) = self.tip.take() {
            self.tip_hovered = false;
            self.misspelled.retain(|mark| *mark != tip.mark);
            self.with_document(
                |doc| {
                    doc.select(tip.mark.start..tip.mark.end);
                    doc.insert_text(correction);
                },
                cx,
            );
        }
    }

    fn ignore_word(&mut self, cx: &mut Context<Self>) {
        if let Some(tip) = &self.tip {
            let word = tip.mark.word.clone();
            self.session.ignore_word(&word);
            self.misspelled.retain(|mark| mark.word != word);
            self.close_tip(cx);
        }
    }

    fn render_tip(&self, tip: &SpellTip, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let row = |id: String, label: String| {
            div()
                .id(gpui::ElementId::from(gpui::SharedString::from(id.clone())))
                .debug_selector(move || id)
                .px_3()
                .py_1()
                .cursor_pointer()
                .hover(|el| el.bg(rgb(p.selected)))
                .child(label)
        };
        let list = div()
            .id("spell-tip")
            .debug_selector(|| "spell-tip".into())
            .occlude()
            .min_w(px(140.))
            .max_w(px(240.))
            .py(px(3.))
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .text_sm()
            .text_color(rgb(p.text))
            .shadow_md()
            .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                view.tip_hovered = *hovered;
                if !hovered {
                    view.close_tip_soon(cx);
                }
            }))
            .children(tip.suggestions.iter().flatten().take(3).enumerate().map(
                |(index, suggestion)| {
                    let correction = suggestion.clone();
                    row(format!("spell-suggestion-{index}"), suggestion.clone()).on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            view.correct_word(&correction, cx);
                            cx.stop_propagation();
                        }),
                    )
                },
            ))
            .when(tip.suggestions.as_ref().is_some_and(Vec::is_empty), |el| {
                el.child(
                    div()
                        .px_3()
                        .py_1()
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::SpellNoSuggestions)),
                )
            })
            .child(
                row(
                    "spell-ignore".to_owned(),
                    self.env.t(StringKey::SpellIgnore).to_owned(),
                )
                .mt(px(3.))
                .border_t_1()
                .border_color(rgb(p.border))
                .text_xs()
                .text_color(rgb(p.text2))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.ignore_word(cx);
                        cx.stop_propagation();
                    }),
                ),
            );
        gpui::deferred(
            gpui::anchored()
                .position(tip.at + gpui::point(px(0.), px(3.)))
                .snap_to_window_with_margin(px(8.))
                .child(list),
        )
    }

    pub fn toggle_format_bar(&mut self, cx: &mut Context<Self>) {
        self.show_format_bar = !self.show_format_bar;
        cx.notify();
    }

    pub fn toggle_bold(&mut self, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.toggle_bold(), cx);
    }

    pub fn toggle_italic(&mut self, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.toggle_italic(), cx);
    }

    pub fn toggle_underline(&mut self, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.toggle_underline(), cx);
    }

    pub fn set_size(&mut self, size: FontSizeStep, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.set_size(size), cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.with_document(
            |doc| {
                doc.undo();
            },
            cx,
        );
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.with_document(
            |doc| {
                doc.redo();
            },
            cx,
        );
    }

    pub fn open_link_popover(&mut self, cx: &mut Context<Self>) {
        self.link_popover = true;
        self.link_error = false;
        self.link_wants_focus = true;
        self.link_draft = self.core.doc.current_format().link.unwrap_or_default();
        cx.notify();
    }

    pub fn close_link_popover(&mut self, cx: &mut Context<Self>) {
        self.link_popover = false;
        self.link_error = false;
        cx.notify();
    }

    pub fn set_link_draft(&mut self, draft: &str, cx: &mut Context<Self>) {
        self.link_draft = draft.to_owned();
        self.link_error = false;
        cx.notify();
    }

    /// Applies the link draft to the selection. Only `https://` and `mailto:`
    /// targets are accepted; anything else (e.g. `javascript:`) shows the
    /// invalid-link warning and changes nothing.
    pub fn apply_link_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if safe_href(&self.link_draft).is_none() {
            self.link_error = true;
            cx.notify();
            return false;
        }
        let draft = self.link_draft.clone();
        self.with_document(|doc| doc.set_link(Some(&draft)), cx);
        self.link_popover = false;
        self.link_error = false;
        cx.notify();
        true
    }

    pub fn remove_link(&mut self, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.set_link(None), cx);
        self.link_popover = false;
        cx.notify();
    }

    /// Enter applies the link and Escape closes the popover.
    fn handle_link_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => {
                if self.apply_link_draft(cx) {
                    self.request_focus(cx);
                }
            }
            "escape" => {
                self.close_link_popover(cx);
                self.request_focus(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn format_button(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        label: String,
        active: bool,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let p = self.env.palette();
        div()
            .debug_selector(|| id.into())
            .id(id)
            .cursor_pointer()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .text_color(rgb(if active { p.accent } else { p.text2 }))
            .bg(rgb(if active { p.accent_subtle } else { p.raised }))
            .hover(|el| el.bg(rgb(p.hover)))
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| f(this, cx)))
            .child(label)
    }
}

impl gpui::Render for RichEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.core.focus);
        }
        if std::mem::take(&mut self.link_wants_focus) {
            window.focus(&self.link_focus);
        }
        let p = self.env.palette();
        let format = self.core.doc.current_format();
        let tip = self
            .tip
            .as_ref()
            .map(|tip| self.render_tip(tip, cx).into_any_element());
        let show_bar = self.show_format_bar;
        let link_popover = self.link_popover;
        let link_error = self.link_error;
        let link_draft = self.link_draft.clone();
        let has_link = format.link.is_some();

        div()
            .debug_selector(|| "rich-editor".into())
            .key_context("RichEditor")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .on_action(cx.listener(|this, _: &ToggleFormatBar, _, cx| {
                this.toggle_format_bar(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorBold, _, cx| this.toggle_bold(cx)))
            .on_action(cx.listener(|this, _: &EditorItalic, _, cx| this.toggle_italic(cx)))
            .on_action(cx.listener(|this, _: &EditorUnderline, _, cx| {
                this.toggle_underline(cx);
            }))
            .on_action(cx.listener(|this, _: &EditorSizeSmall, _, cx| {
                this.set_size(FontSizeStep::Small, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorSizeNormal, _, cx| {
                this.set_size(FontSizeStep::Normal, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorSizeLarge, _, cx| {
                this.set_size(FontSizeStep::Large, cx);
            }))
            .on_action(cx.listener(|this, _: &EditorLinkPopover, _, cx| {
                this.open_link_popover(cx);
            }))
            .when(show_bar, |el| {
                el.child(
                    div()
                        .debug_selector(|| "format-bar".into())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .p_1()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.pane))
                        .child(self.format_button(
                            cx,
                            "format-bold",
                            self.env.t(StringKey::ComposeBold).to_owned(),
                            format.bold,
                            |this, cx| this.toggle_bold(cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-italic",
                            self.env.t(StringKey::ComposeItalic).to_owned(),
                            format.italic,
                            |this, cx| this.toggle_italic(cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-underline",
                            self.env.t(StringKey::ComposeUnderline).to_owned(),
                            format.underline,
                            |this, cx| this.toggle_underline(cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-size-small",
                            self.env.t(StringKey::ComposeSizeSmall).to_owned(),
                            format.size == FontSizeStep::Small,
                            |this, cx| this.set_size(FontSizeStep::Small, cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-size-normal",
                            self.env.t(StringKey::ComposeSizeNormal).to_owned(),
                            format.size == FontSizeStep::Normal,
                            |this, cx| this.set_size(FontSizeStep::Normal, cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-size-large",
                            self.env.t(StringKey::ComposeSizeLarge).to_owned(),
                            format.size == FontSizeStep::Large,
                            |this, cx| this.set_size(FontSizeStep::Large, cx),
                        ))
                        .child(self.format_button(
                            cx,
                            "format-link",
                            self.env.t(StringKey::ComposeLink).to_owned(),
                            has_link,
                            |this, cx| this.open_link_popover(cx),
                        )),
                )
            })
            .when(link_popover, |el| {
                el.child(
                    div()
                        .debug_selector(|| "link-popover".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .on_key_down(
                            cx.listener(|this, event, _, cx| this.handle_link_key(event, cx)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "link-draft".into())
                                .flex_1()
                                .text_sm()
                                .child(
                                    TextField::new("link-url", &link_draft, p)
                                        .placeholder("https://…")
                                        .focus_handle(&self.link_focus)
                                        .on_change({
                                            let editor = cx.entity();
                                            move |text, _, cx| {
                                                editor.update(cx, |editor, cx| {
                                                    editor.set_link_draft(text, cx);
                                                });
                                            }
                                        }),
                                ),
                        )
                        .when(link_error, |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "link-error".into())
                                    .text_sm()
                                    .text_color(rgb(p.danger))
                                    .child(self.env.t(StringKey::ToastInvalidLink)),
                            )
                        })
                        .child(
                            div()
                                .debug_selector(|| "link-apply".into())
                                .id("link-apply")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .text_color(rgb(p.accent))
                                .hover(|el| el.bg(rgb(p.accent_subtle)))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.apply_link_draft(cx);
                                }))
                                .child(self.env.t(StringKey::ComposeApply)),
                        )
                        .when(has_link, |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "link-remove".into())
                                    .id("link-remove")
                                    .cursor_pointer()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(rgb(p.text3))
                                    .hover(|el| el.text_color(rgb(p.danger)))
                                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                        this.remove_link(cx);
                                    }))
                                    .child(self.env.label("Link entfernen", "Remove link")),
                            )
                        }),
                )
            })
            .child(
                text_area(self, cx)
                    .debug_selector(|| "editor-body".into())
                    .on_mouse_move(cx.listener(Self::hover_word))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.content)),
            )
            .children(tip)
    }
}

impl TextHost for RichEditorView {
    fn text_core(&self) -> &TextCore {
        &self.core
    }

    fn text_core_mut(&mut self) -> &mut TextCore {
        &mut self.core
    }

    fn text_changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.schedule_spell(cx);
        cx.notify();
    }

    fn look(&self, font: gpui::Font, size: gpui::Pixels, focused: bool) -> TextLook {
        let p = self.env.palette();
        let mut start = 0;
        let mut runs = Vec::new();
        for run in self.core.doc.runs() {
            let format = run.format();
            let range = start..start + run.text.len();
            start = range.end;
            let mut font = font.clone();
            if format.bold {
                font.weight = gpui::FontWeight::BOLD;
            }
            if format.italic {
                font.style = gpui::FontStyle::Italic;
            }
            let link = format.link.is_some();
            let mut style = plain_run(font, rgb(if link { p.accent } else { p.text }).into());
            if format.underline || link {
                style.underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                });
            }
            runs.push(StyledRun {
                range,
                font_size: match format.size {
                    FontSizeStep::Small => size * 0.85,
                    FontSizeStep::Normal => size,
                    FontSizeStep::Large => size * 1.25,
                },
                style,
            });
        }
        for mark in self.shown_marks(focused) {
            split_runs(
                &mut runs,
                &self.core.bytes(&(mark.start..mark.end)),
                |style| {
                    style.underline = Some(gpui::UnderlineStyle {
                        thickness: px(1.),
                        color: Some(rgb(p.danger).into()),
                        wavy: true,
                    });
                },
            );
        }
        mark_composition(&self.core, &mut runs);
        TextLook {
            runs,
            placeholder: rgb(p.text3).into(),
            cursor: rgb(p.accent).into(),
            selection: selection_color(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;
    use std::collections::HashSet;

    struct TestChecker {
        known: HashSet<String>,
    }

    impl SpellChecker for TestChecker {
        fn check_word(&self, word: &str) -> bool {
            self.known.contains(&word.to_lowercase())
        }

        fn suggest(&self, _word: &str) -> Vec<String> {
            Vec::new()
        }
    }

    fn checker() -> Arc<dyn SpellChecker> {
        Arc::new(TestChecker {
            known: ["hallo", "welt", "geht"]
                .iter()
                .map(|w| w.to_string())
                .collect(),
        })
    }

    #[gpui::test]
    fn editor_renders_formats_and_squiggles_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let view = RichEditorView::with_spellchecker(env, checker(), cx);
                window.focus(&view.focus_handle());
                view
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("rich-editor").is_some());
            assert!(cx.debug_bounds("editor-body").is_some());

            view.update(cx, |editor, cx| {
                editor.insert_text("Hallo qxz Welt", cx);
                editor.with_document(|doc| doc.select(0..5), cx);
                editor.toggle_bold(cx);
            });
            cx.run_until_parked();
            cx.executor().advance_clock(SPELL_DELAY);
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.document().to_plain_text(), "Hallo qxz Welt");
                assert_eq!(
                    editor.document().to_safe_html(),
                    "<p><b>Hallo</b> qxz Welt</p>"
                );
                // The unknown word is marked for the squiggle underline.
                assert_eq!(editor.misspelled().len(), 1);
                assert_eq!(editor.misspelled()[0].word, "qxz");
            });

            // ⌘⇧F toggles the formatting bar (simulated keystrokes exercise
            // the keybinding registered by the view, not just the action).
            cx.simulate_keystrokes("cmd-shift-f");
            cx.run_until_parked();
            assert!(cx.debug_bounds("format-bar").is_some());
            assert!(cx.debug_bounds("format-bold").is_some());
            assert!(cx.debug_bounds("format-link").is_some());
            cx.simulate_keystrokes("cmd-shift-f");
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert!(!editor.is_format_bar_visible());
            });

            cx.simulate_keystrokes("cmd-z");
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.document().to_safe_html(), "<p>Hallo qxz Welt</p>");
            });
            cx.simulate_keystrokes("cmd-shift-z");
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(
                    editor.document().to_safe_html(),
                    "<p><b>Hallo</b> qxz Welt</p>"
                );
            });
        }
    }

    #[gpui::test]
    fn link_popover_enforces_safe_schemes(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| RichEditorView::new(env, cx));
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            editor.insert_text("Ferripost", cx);
            editor.with_document(|doc| doc.select(0..9), cx);
            editor.open_link_popover(cx);
            editor.set_link_draft("javascript:alert(1)", cx);
            assert!(!editor.apply_link_draft(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("link-popover").is_some());
        assert!(cx.debug_bounds("link-error").is_some());
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
        });

        view.update(cx, |editor, cx| {
            editor.set_link_draft("https://ferripost.example", cx);
            assert!(editor.apply_link_draft(cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(
                editor.document().to_safe_html(),
                "<p><a href=\"https://ferripost.example\">Ferripost</a></p>"
            );
        });

        // Removing the link restores plain text.
        view.update(cx, |editor, cx| {
            editor.with_document(|doc| doc.select(0..9), cx);
            editor.open_link_popover(cx);
            editor.remove_link(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
        });
    }

    #[gpui::test]
    fn a_link_is_typed_into_the_popover(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| RichEditorView::new(env, cx));
        view.update(cx, |editor, cx| {
            editor.insert_text("Ferripost", cx);
            editor.with_document(|doc| doc.select(0..9), cx);
            editor.open_link_popover(cx);
        });
        cx.run_until_parked();
        cx.simulate_input("httpx");
        cx.simulate_keystrokes("backspace");
        view.read_with(cx, |editor, _| assert_eq!(editor.link_draft(), "http"));
        // Escape closes the popover and leaves the text alone.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |editor, _| {
            assert!(!editor.is_link_popover_open());
            assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
        });

        view.update(cx, |editor, cx| editor.open_link_popover(cx));
        cx.run_until_parked();
        cx.simulate_input("https://ferripost.example");
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |editor, _| {
            assert!(!editor.is_link_popover_open());
            assert_eq!(
                editor.document().to_safe_html(),
                "<p><a href=\"https://ferripost.example\">Ferripost</a></p>"
            );
        });
    }

    #[gpui::test]
    fn a_misspelled_word_offers_corrections(cx: &mut TestAppContext) {
        struct Suggests;
        impl SpellChecker for Suggests {
            fn check_word(&self, word: &str) -> bool {
                word != "Wlet"
            }
            fn suggest(&self, _: &str) -> Vec<String> {
                vec!["Welt".into(), "Wert".into()]
            }
        }
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = RichEditorView::with_spellchecker(env, Arc::new(Suggests), cx);
            window.focus(&view.focus_handle());
            view
        });
        cx.simulate_input("Hallo Wlet");
        cx.executor().advance_clock(SPELL_DELAY);
        cx.run_until_parked();
        let shown = |cx: &gpui::VisualTestContext| {
            view.read_with(cx, |editor, _| editor.shown_marks(true).count())
        };
        // Nobody is told about a word that is still being typed.
        assert_eq!(shown(cx), 0);
        cx.simulate_input(" ok");
        cx.executor().advance_clock(SPELL_DELAY);
        cx.run_until_parked();
        assert_eq!(shown(cx), 1);

        let word = view.read_with(cx, |editor, _| editor.core.boxes(&(6..10))[0]);
        cx.simulate_mouse_move(word.center(), None, gpui::Modifiers::default());
        cx.run_until_parked();
        let first = cx.debug_bounds("spell-suggestion-0").expect("a correction");
        cx.simulate_click(first.center(), gpui::Modifiers::default());
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_plain_text(), "Hallo Welt ok");
        });
        view.read_with(cx, |editor, _| assert!(editor.tip.is_none()));
    }

    #[gpui::test]
    fn editor_cursor_selection_and_clipboard(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = RichEditorView::new(env, cx);
            window.focus(&view.focus_handle());
            view
        });
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            editor.insert_text("ab\ncd", cx);
        });
        cx.run_until_parked();

        // Shift+Right extends the selection from the cursor.
        view.update(cx, |editor, cx| {
            editor.with_document(|doc| doc.set_cursor(0), cx);
        });
        cx.simulate_keystrokes("shift-right shift-right");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().selection(), Some(0..2));
            assert_eq!(editor.document().selected_text(), "ab");
        });

        // Cmd+A selects the whole document; Cmd+C copies it.
        cx.simulate_keystrokes("cmd-a");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().selection(), Some(0..5));
        });
        cx.simulate_keystrokes("cmd-c");
        cx.run_until_parked();

        // Collapse to the start, then Cmd+V pastes the copied text.
        view.update(cx, |editor, cx| {
            editor.with_document(|doc| doc.set_cursor(0), cx);
        });
        cx.simulate_keystrokes("cmd-v");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_plain_text(), "ab\ncdab\ncd");
        });

        // Home/End move within the line; Shift+End extends to line end.
        view.update(cx, |editor, cx| {
            editor.set_document(crate::composer::RichDocument::from_plain_text("ab\ncd"), cx);
            editor.with_document(|doc| doc.set_cursor(3), cx); // start of "cd"
        });
        cx.simulate_keystrokes("shift-end");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().selected_text(), "cd");
            assert_eq!(editor.document().selection(), Some(3..5));
        });
        // Home collapses to the line start.
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().cursor(), 3);
            assert_eq!(editor.document().selection(), None);
        });
        // Up from column 1 of "cd" lands on column 1 of "ab".
        view.update(cx, |editor, cx| {
            editor.with_document(|doc| doc.set_cursor(4), cx);
        });
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().cursor(), 1);
        });
    }
}
