//! The interactive GPUI rich-text editor.
//!
//! Renders the [`RichDocument`] with per-run styling, squiggle underlines for
//! misspelled words from the pluggable [`SpellChecker`], and a toggleable
//! formatting bar (⌘⇧F): Bold, Italic, Underline, Size 2/3/4 and a Link
//! popover with `https://`/`mailto:` enforcement. Text entry itself goes
//! through [`RichEditorView::insert_text`] (the IME `EntityInputHandler`
//! wiring is a follow-up); all formatting is applied to the selection.

use std::sync::Arc;

use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::rich_document::{FontSizeStep, Format, RichDocument};
use super::rich_html::safe_href;
use super::spell::{SpellChecker, SpellMark, SpellSession};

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
        EditorLinkPopover,
        EditorUndo,
        EditorRedo
    ]
);

/// One styled segment of the rendered editor text.
#[derive(Clone, Debug)]
struct Segment {
    text: String,
    format: Format,
    misspelled: bool,
}

/// Splits the document into paragraphs of segments, breaking runs at
/// misspelled-word boundaries so squiggles can be styled per word.
fn styled_paragraphs(doc: &RichDocument, misspelled: &[SpellMark]) -> Vec<Vec<Segment>> {
    let mut paragraphs: Vec<Vec<Segment>> = vec![Vec::new()];
    let mut offset = 0usize;
    for run in doc.runs() {
        let run_len = run.text.chars().count();
        let run_start = offset;
        let run_end = offset + run_len;
        offset = run_end;
        let mut points: Vec<usize> = vec![run_start, run_end];
        for mark in misspelled {
            if mark.start > run_start && mark.start < run_end {
                points.push(mark.start);
            }
            if mark.end > run_start && mark.end < run_end {
                points.push(mark.end);
            }
        }
        points.sort_unstable();
        points.dedup();
        for window in points.windows(2) {
            let (a, b) = (window[0], window[1]);
            if a == b {
                continue;
            }
            let is_misspelled = misspelled.iter().any(|m| m.start <= a && b <= m.end);
            let text: String = run.text.chars().skip(a - run_start).take(b - a).collect();
            let format = run.format();
            // A run can span paragraph breaks; split them here.
            let mut rest = text.as_str();
            loop {
                match rest.find('\n') {
                    Some(index) => {
                        let (head, tail) = rest.split_at(index);
                        if !head.is_empty()
                            && let Some(last) = paragraphs.last_mut()
                        {
                            last.push(Segment {
                                text: head.to_owned(),
                                format: format.clone(),
                                misspelled: is_misspelled,
                            });
                        }
                        paragraphs.push(Vec::new());
                        rest = &tail[1..];
                    }
                    None => {
                        if !rest.is_empty()
                            && let Some(last) = paragraphs.last_mut()
                        {
                            last.push(Segment {
                                text: rest.to_owned(),
                                format,
                                misspelled: is_misspelled,
                            });
                        }
                        break;
                    }
                }
            }
        }
    }
    paragraphs
}

/// The rich-text editor view with formatting bar and spellcheck squiggles.
pub struct RichEditorView {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    doc: RichDocument,
    show_format_bar: bool,
    spell: Option<Arc<dyn SpellChecker>>,
    session: SpellSession,
    misspelled: Vec<SpellMark>,
    link_popover: bool,
    link_draft: String,
    link_error: bool,
    /// Ferris is writing here, so typing waits.
    locked: bool,
    /// Take the keyboard once the editor is on screen.
    wants_focus: bool,
}

impl RichEditorView {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        // ⌘⇧F toggles the formatting bar (port of the composer 'format'
        // shortcut). The shell may re-scope these bindings when it mounts
        // the composer.
        let scope = Some("RichEditor");
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-shift-f", ToggleFormatBar, scope),
            gpui::KeyBinding::new("cmd-b", EditorBold, scope),
            gpui::KeyBinding::new("cmd-i", EditorItalic, scope),
            gpui::KeyBinding::new("cmd-u", EditorUnderline, scope),
            gpui::KeyBinding::new("cmd-z", EditorUndo, scope),
            gpui::KeyBinding::new("cmd-shift-z", EditorRedo, scope),
        ]);
        Self {
            env,
            focus: cx.focus_handle(),
            doc: RichDocument::new(),
            show_format_bar: false,
            spell: None,
            session: SpellSession::new(),
            misspelled: Vec::new(),
            link_popover: false,
            link_draft: String::new(),
            link_error: false,
            locked: false,
            wants_focus: false,
        }
    }

    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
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
                let end = doc.len_chars();
                doc.set_cursor(end);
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

    /// Attaches a spellcheck backend (macOS `NSSpellChecker` / `spellbook`).
    pub fn with_spellchecker(
        env: ComposerEnv,
        spell: Arc<dyn SpellChecker>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(env, cx);
        view.spell = Some(spell);
        view
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn document(&self) -> &RichDocument {
        &self.doc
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
        f(&mut self.doc);
        self.refresh_spell();
        cx.notify();
    }

    pub fn set_document(&mut self, doc: RichDocument, cx: &mut Context<Self>) {
        self.doc = doc;
        self.refresh_spell();
        cx.notify();
    }

    /// Inserts typed/dictated text at the cursor (replacing the selection).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.insert_text(text), cx);
    }

    fn refresh_spell(&mut self) {
        if let Some(checker) = self.spell.clone() {
            self.misspelled = self
                .session
                .find_misspellings(self.doc.to_plain_text(), checker.as_ref());
        }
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
        self.link_draft = self.doc.current_format().link.unwrap_or_default();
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

    /// Applies one key press to the link popover's URL input. Returns `true`
    /// when the key was consumed: typing, Backspace, ⌘V paste, Enter confirms
    /// (applies the draft) and Escape cancels (closes the popover).
    pub fn handle_link_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        if key.modifiers.platform && key.key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return false;
            };
            let mut draft = self.link_draft.clone();
            draft.push_str(&text);
            self.set_link_draft(&draft, cx);
            return true;
        }
        if key.modifiers.platform || key.modifiers.control {
            return false;
        }
        match key.key.as_str() {
            "enter" => {
                self.apply_link_draft(cx);
                true
            }
            "escape" => {
                self.close_link_popover(cx);
                true
            }
            _ => {
                let mut draft = self.link_draft.clone();
                if !crate::keyboard::edit_line(&mut draft, event) {
                    return false;
                }
                self.set_link_draft(&draft, cx);
                true
            }
        }
    }

    /// Copies the selected text to the clipboard (⌘C).
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let text = self.doc.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    /// Cuts the selected text to the clipboard (⌘X).
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        let text = self.doc.selected_text();
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.with_document(|doc| doc.insert_text(""), cx);
    }

    /// Pastes clipboard text at the cursor, replacing the selection (⌘V).
    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        self.insert_text(&text, cx);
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
            window.focus(&self.focus);
        }
        let p = self.env.palette();
        let format = self.doc.current_format();
        let paragraphs = styled_paragraphs(&self.doc, &self.misspelled);
        let show_bar = self.show_format_bar;
        let link_popover = self.link_popover;
        let link_error = self.link_error;
        let link_draft = self.link_draft.clone();
        let has_link = format.link.is_some();

        div()
            .debug_selector(|| "rich-editor".into())
            .track_focus(&self.focus)
            .key_context("RichEditor")
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, _| window.focus(&this.focus)),
            )
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if this.locked {
                    return;
                }
                // While the link popover is open its URL input owns the
                // keyboard (typing, Backspace, ⌘V, Enter confirm, Esc cancel).
                if this.link_popover {
                    if this.handle_link_key(event, cx) {
                        cx.stop_propagation();
                    }
                    return;
                }
                // Clipboard and select-all chords.
                if key.modifiers.platform {
                    match key.key.as_str() {
                        "a" => this.with_document(|doc| doc.select_all(), cx),
                        "c" => this.copy_selection(cx),
                        "x" => this.cut_selection(cx),
                        "v" => this.paste_clipboard(cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                if key.modifiers.control {
                    return;
                }
                let extend = key.modifiers.shift;
                match key.key.as_str() {
                    "enter" => this.insert_text("\n", cx),
                    "backspace" | "delete" => this.with_document(
                        |doc| {
                            if doc.selection().is_none() {
                                let pos = doc.cursor();
                                doc.select(if key.key == "backspace" {
                                    pos.saturating_sub(1)..pos
                                } else {
                                    pos..pos + 1
                                });
                            }
                            doc.insert_text("");
                        },
                        cx,
                    ),
                    "left" => this.with_document(|doc| doc.move_cursor(-1, extend), cx),
                    "right" => this.with_document(|doc| doc.move_cursor(1, extend), cx),
                    "up" => this.with_document(|doc| doc.move_line_vertical(true, extend), cx),
                    "down" => this.with_document(|doc| doc.move_line_vertical(false, extend), cx),
                    "home" => this.with_document(|doc| doc.move_line_boundary(false, extend), cx),
                    "end" => this.with_document(|doc| doc.move_line_boundary(true, extend), cx),
                    _ => {
                        if let Some(text) = crate::keyboard::typed_text(event) {
                            this.insert_text(text, cx)
                        } else {
                            return;
                        }
                    }
                }
                cx.stop_propagation();
            }))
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
            .on_action(cx.listener(|this, _: &EditorUndo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &EditorRedo, _, cx| this.redo(cx)))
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
                        .child(
                            div()
                                .debug_selector(|| "link-draft".into())
                                .flex_1()
                                .text_sm()
                                .text_color(rgb(if link_draft.is_empty() {
                                    p.text3
                                } else {
                                    p.text
                                }))
                                .child(if link_draft.is_empty() {
                                    "https://…".to_owned()
                                } else {
                                    link_draft
                                }),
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
                div()
                    .debug_selector(|| "editor-body".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.content))
                    .children(paragraphs.iter().map(|paragraph| {
                        let segments = paragraph.clone();
                        div()
                            .debug_selector(|| "editor-paragraph".into())
                            .flex()
                            .flex_wrap()
                            .min_h(px(20.))
                            .children(segments.iter().map(|segment| {
                                let mut el = div()
                                    .debug_selector(|| {
                                        if segment.misspelled {
                                            "editor-misspelled".into()
                                        } else {
                                            "editor-run".into()
                                        }
                                    })
                                    .text_color(rgb(p.text))
                                    .child(segment.text.clone());
                                if segment.format.bold {
                                    el = el.font_weight(gpui::FontWeight::BOLD);
                                }
                                if segment.format.italic {
                                    el = el.italic();
                                }
                                if segment.format.underline {
                                    el = el.underline();
                                }
                                el = match segment.format.size {
                                    FontSizeStep::Small => el.text_sm(),
                                    FontSizeStep::Normal => el,
                                    FontSizeStep::Large => el.text_lg(),
                                };
                                if segment.format.link.is_some() {
                                    el = el.text_color(rgb(p.accent)).underline();
                                }
                                if segment.misspelled {
                                    // The live app draws a wavy squiggle; the
                                    // headless platform renders a danger
                                    // underline instead.
                                    el = el.text_color(rgb(p.danger)).underline();
                                }
                                el
                            }))
                    })),
            )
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
            assert!(cx.debug_bounds("editor-misspelled").is_some());
            assert!(cx.debug_bounds("editor-run").is_some());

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

            // Undo/redo through actions.
            cx.dispatch_action(EditorUndo);
            cx.run_until_parked();
            view.read_with(cx, |editor, _| {
                assert_eq!(editor.document().to_safe_html(), "<p>Hallo qxz Welt</p>");
            });
            cx.dispatch_action(EditorRedo);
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

    fn char_event(c: &str) -> gpui::KeyDownEvent {
        gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: c.to_owned(),
                key_char: Some(c.to_owned()),
            },
            is_held: false,
        }
    }

    fn key_event(key: &str) -> gpui::KeyDownEvent {
        gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
        }
    }

    #[gpui::test]
    fn link_popover_url_input_is_editable(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| RichEditorView::new(env, cx));
        cx.run_until_parked();
        view.update(cx, |editor, cx| {
            editor.insert_text("Ferripost", cx);
            editor.with_document(|doc| doc.select(0..9), cx);
            editor.open_link_popover(cx);
            // Typing appends to the URL draft.
            for c in ["h", "t", "t", "p", "s"] {
                assert!(editor.handle_link_key(&char_event(c), cx));
            }
            assert_eq!(editor.link_draft(), "https");
            // Backspace removes the last character.
            assert!(editor.handle_link_key(&key_event("backspace"), cx));
            assert_eq!(editor.link_draft(), "http");
            // Escape cancels and closes the popover without applying.
            assert!(editor.handle_link_key(&key_event("escape"), cx));
            assert!(!editor.is_link_popover_open());
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
        });

        // Enter confirms: a safe draft applies the link and closes.
        view.update(cx, |editor, cx| {
            editor.with_document(|doc| doc.select(0..9), cx);
            editor.open_link_popover(cx);
            editor.set_link_draft("https://ferripost.example", cx);
            assert!(editor.handle_link_key(&key_event("enter"), cx));
            assert!(!editor.is_link_popover_open());
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(
                editor.document().to_safe_html(),
                "<p><a href=\"https://ferripost.example\">Ferripost</a></p>"
            );
        });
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
