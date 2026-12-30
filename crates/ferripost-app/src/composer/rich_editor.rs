//! The interactive GPUI rich-text editor.
//!
//! Renders the [`RichDocument`] with per-run styling, squiggle underlines for
//! misspelled words from the pluggable [`SpellChecker`], and a toggleable
//! formatting bar (⌘⇧F): Bold, Italic, Underline, Size 2/3/4 and a Link
//! popover with `https://`/`mailto:` enforcement. Cursor, selection and
//! typing come from [`crate::text_edit`]; formatting applies to the selection.

use crate::type_scale::{LETTER_FONT, TypeScale as _};
use std::sync::Arc;

use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::rich_document::{FontSizeStep, RichDocument};
use super::spell::{SpellChecker, SpellMark};
use crate::text_edit::{
    StyledRun, TextCore, TextHost, TextLook, mark_composition, plain_run, selection_color,
    split_runs, text_area,
};

mod format_bar;
mod spelling;

use format_bar::LinkField;
use spelling::Spelling;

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
        NextGap
    ]
);

/// The rich-text editor view with formatting bar and spellcheck squiggles.
pub struct RichEditorView {
    pub(crate) env: ComposerEnv,
    core: TextCore,
    show_format_bar: bool,
    spelling: Spelling,
    link: LinkField,
    min_height: f32,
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
            gpui::KeyBinding::new("tab", NextGap, scope),
        ]);
        Self {
            env,
            core: TextCore::new(cx.focus_handle(), true),
            show_format_bar: false,
            spelling: Spelling::new(),
            link: LinkField::new(cx),
            wants_focus: false,
            min_height: 140.,
        }
    }

    /// How much room an empty mail gets. Longer text makes the editor grow.
    pub fn set_min_height(&mut self, height: f32) {
        self.min_height = height;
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
        view.spelling.checker = Some(spell);
        view.spelling.session = Arc::default();
        view
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.core.focus.clone()
    }

    pub fn document(&self) -> &RichDocument {
        &self.core.doc
    }

    pub fn misspelled(&self) -> &[SpellMark] {
        &self.spelling.marks
    }

    pub fn is_format_bar_visible(&self) -> bool {
        self.show_format_bar
    }

    /// Whether the link popover is open.
    pub fn is_link_popover_open(&self) -> bool {
        self.link.open
    }

    /// The current link popover URL draft.
    pub fn link_draft(&self) -> &str {
        &self.link.draft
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
}

impl gpui::Render for RichEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.wants_focus) {
            window.focus(&self.core.focus, cx);
        }
        if std::mem::take(&mut self.link.wants_focus) {
            window.focus(&self.link.focus, cx);
        }
        let p = self.env.palette();
        let tip = self.render_tip(cx);
        div()
            .debug_selector(|| "rich-editor".into())
            .key_context("RichEditor")
            .flex_grow_1()
            .flex_shrink_0()
            .flex()
            .flex_col()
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
            .on_action(cx.listener(|this, _: &NextGap, _, cx| {
                if this.core.locked || !this.go_to_gap(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &EditorLinkPopover, _, cx| {
                this.open_link_popover(cx);
            }))
            .when(self.show_format_bar || self.link.open, |el| {
                el.child(self.render_format_bar(cx))
            })
            .child(
                text_area(self, cx)
                    .debug_selector(|| "editor-body".into())
                    .on_mouse_move(cx.listener(Self::hover_word))
                    .flex_grow_1()
                    .min_h(px(self.min_height))
                    .pt(px(12.))
                    .pb(px(16.))
                    // The font the mail goes out in.
                    .font_family(LETTER_FONT)
                    .fs_base()
                    .line_height(gpui::relative(1.6))
                    .text_color(rgb(p.text)),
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
        for gap in super::templates::open_gaps(self.core.doc.to_plain_text()) {
            split_runs(&mut runs, &self.core.bytes(&gap.range), |style| {
                style.color = rgb(p.warning).into();
                style.background_color = Some(rgb(p.warning_subtle).into());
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
mod tests;
