//! Ferris bar above every composer.
//!
//! Only Ferris reads the note: it never goes into the email, the local draft
//! text or Sent. Notes persist session-only per composer slot
//! (`reply:<threadKey>`, `new`, `nudge:<messageId>`) and are cleared when the
//! mail is sent or discarded. Enter/⌘↵ asks Ferris, ⌘J returns to the mail,
//! and an unused note warns before sending.
//!
//! The bar also puts what Ferris writes into the mail editor and keeps the
//! text from before, for Undo, Try again and errors. The shell only delivers
//! the text.

use std::collections::HashMap;

use ferripost_core::i18n::StringKey;
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::dictation_strip::{DictationState, DictationStrip};
use super::{RichDocument, RichEditorView};

/// Session slot of the new-message composer.
pub const NEW_NOTE_SLOT: &str = "new";

/// The reply composer's slot for a thread key.
pub fn reply_note_slot(thread_key: &str) -> String {
    format!("reply:{thread_key}")
}

/// The nudge composer's slot for a message ID.
pub fn nudge_note_slot(message_id: i64) -> String {
    format!("nudge:{message_id}")
}

/// A note Ferris has not acted on yet (sending would leave it unused).
/// Port of `isNoteUnused`.
pub fn is_note_unused(note: &str, asked: Option<&str>) -> bool {
    let trimmed = note.trim();
    !trimmed.is_empty() && asked.unwrap_or("") != trimmed
}

/// Session-only ferris notes per composer slot. Not stored on disk.
#[derive(Default)]
pub struct FerrisNoteStore {
    notes: HashMap<String, String>,
    /// The note as it was when Ferris last wrote for this slot.
    asked: HashMap<String, String>,
    /// ⌘J from outside a composer: the next ferris bar that mounts takes focus.
    pending_focus: bool,
}

impl FerrisNoteStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The store that all composers of the app share.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        struct Shared(Entity<FerrisNoteStore>);
        impl gpui::Global for Shared {}
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let store = cx.new(|_| Self::new());
        cx.set_global(Shared(store.clone()));
        store
    }

    pub fn set_note(&mut self, slot: &str, note: &str) {
        self.notes.insert(slot.to_owned(), note.to_owned());
    }

    pub fn note(&self, slot: &str) -> &str {
        self.notes.get(slot).map(String::as_str).unwrap_or("")
    }

    /// Marks the note Ferris last acted on (stored trimmed).
    pub fn mark_asked(&mut self, slot: &str, note: &str) {
        self.asked.insert(slot.to_owned(), note.trim().to_owned());
    }

    pub fn asked(&self, slot: &str) -> Option<&str> {
        self.asked.get(slot).map(String::as_str)
    }

    /// Clears the slot when the mail is sent or discarded.
    pub fn clear(&mut self, slot: &str) {
        self.notes.remove(slot);
        self.asked.remove(slot);
    }

    /// Whether the slot's note is unused (warn before sending).
    pub fn is_unused(&self, slot: &str) -> bool {
        is_note_unused(self.note(slot), self.asked(slot))
    }

    pub fn request_focus(&mut self) {
        self.pending_focus = true;
    }

    pub fn clear_focus_request(&mut self) {
        self.pending_focus = false;
    }

    /// Takes a pending ⌘J focus request (the mounting bar focuses itself).
    pub fn take_pending_focus(&mut self) -> bool {
        std::mem::take(&mut self.pending_focus)
    }
}

/// Which composer the bar belongs to (decides the "ferris wrote" label).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FerrisVariant {
    New,
    Reply,
    Nudge,
}

/// Events the bar emits to its composer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FerrisBarEvent {
    /// Write or rewrite the mail. The note (if any) is the instruction, the
    /// draft is what is in the editor. The receiver answers with
    /// [`FerrisBar::begin`].
    Ask { note: String, draft: String },
    /// Esc while Ferris writes: stop. The text is back already.
    Stopped,
    /// Ferris finished or was undone, so there is other text in the editor.
    TextChanged,
    /// ⌘D or the mic button: start/stop dictating the note.
    DictateRequested,
}

/// What Ferris is doing for this composer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Activity {
    #[default]
    Idle,
    /// Asked, but there is no text yet.
    Waiting,
    /// A local model is thinking first.
    Thinking,
    Writing,
}

impl gpui::EventEmitter<FerrisBarEvent> for FerrisBar {}

actions!(
    ferripost,
    [
        FerrisAsk,
        FerrisUndo,
        FerrisTryAgain,
        FerrisToMail,
        FerrisLeave,
        FerrisDictate
    ]
);

/// The AI instruction strip pinned above the composer body.
pub struct FerrisBar {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    store: Entity<FerrisNoteStore>,
    slot: String,
    variant: FerrisVariant,
    editor: Entity<RichEditorView>,
    activity: Activity,
    /// The mail from before Ferris wrote.
    original: Option<RichDocument>,
    /// Ferris wrote the text below: shows Undo and Try again.
    written: bool,
    failed: bool,
    dictation: Entity<DictationStrip>,
}

impl FerrisBar {
    pub fn new(
        env: ComposerEnv,
        store: Entity<FerrisNoteStore>,
        slot: &str,
        variant: FerrisVariant,
        editor: Entity<RichEditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let dictation = cx.new(|cx| DictationStrip::new(env, cx));
        // ⌘J returns to the mail, ⌘D dictates the note, Enter asks Ferris
        // (port of `ferrisBarKey`; nothing here sends the email).
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-j", FerrisToMail, Some("FerrisNote")),
            gpui::KeyBinding::new("cmd-d", FerrisDictate, Some("FerrisNote")),
            gpui::KeyBinding::new("enter", FerrisAsk, Some("FerrisNote")),
            gpui::KeyBinding::new("escape", FerrisLeave, Some("FerrisNote")),
        ]);
        // An empty bar can ask as soon as the mail has text.
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        Self {
            env,
            focus: cx.focus_handle(),
            store,
            slot: slot.to_owned(),
            variant,
            editor,
            activity: Activity::Idle,
            original: None,
            written: false,
            failed: false,
            dictation,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn slot(&self) -> &str {
        &self.slot
    }

    pub fn set_slot(&mut self, slot: String, cx: &mut Context<Self>) {
        if self.slot != slot {
            self.slot = slot;
            self.reset(cx);
        }
    }

    pub fn dictation(&self) -> Entity<DictationStrip> {
        self.dictation.clone()
    }

    pub fn note(&self, cx: &App) -> String {
        self.store.read(cx).note(&self.slot).to_owned()
    }

    pub fn set_note(&mut self, note: &str, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, _| store.set_note(&self.slot, note));
        cx.notify();
    }

    pub fn is_busy(&self) -> bool {
        self.activity != Activity::Idle
    }

    pub fn is_written(&self) -> bool {
        self.written
    }

    /// Forgets what Ferris wrote, for a new or another mail.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.original = None;
        self.written = false;
        self.failed = false;
        self.set_activity(Activity::Idle, cx);
    }

    /// The mail is locked while Ferris writes into it.
    fn set_activity(&mut self, activity: Activity, cx: &mut Context<Self>) {
        self.activity = activity;
        let locked = activity != Activity::Idle;
        self.editor
            .update(cx, |editor, _| editor.set_locked(locked));
        cx.notify();
    }

    /// Ferris starts to write.
    pub fn begin(&mut self, cx: &mut Context<Self>) {
        let note = self.note(cx);
        self.store
            .update(cx, |store, _| store.mark_asked(&self.slot, &note));
        self.original = Some(self.editor.read(cx).document().clone());
        self.written = false;
        self.failed = false;
        self.set_activity(Activity::Waiting, cx);
    }

    /// The model thinks before it writes.
    pub fn show_thinking(&mut self, cx: &mut Context<Self>) {
        if self.activity == Activity::Waiting {
            self.set_activity(Activity::Thinking, cx);
        }
    }

    /// Shows all text that arrived so far.
    pub fn show_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.is_busy() {
            return;
        }
        self.set_activity(Activity::Writing, cx);
        self.set_document(RichDocument::from_plain_text(text), cx);
    }

    /// Ferris is done. After an error the text from before is back.
    pub fn finish(&mut self, success: bool, cx: &mut Context<Self>) {
        if !self.is_busy() {
            return;
        }
        if !success {
            self.restore_original(cx);
        }
        self.written = success;
        self.failed = !success;
        self.set_activity(Activity::Idle, cx);
        cx.emit(FerrisBarEvent::TextChanged);
    }

    /// Stops Ferris and brings the text from before back.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            self.restore_original(cx);
            self.set_activity(Activity::Idle, cx);
            cx.emit(FerrisBarEvent::Stopped);
        }
    }

    fn restore_original(&mut self, cx: &mut Context<Self>) {
        if let Some(original) = self.original.take() {
            self.set_document(original, cx);
        }
    }

    fn set_document(&mut self, document: RichDocument, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_document(document, cx));
    }

    /// A note Ferris has not acted on yet (warn before sending).
    pub fn is_note_unused(&self, cx: &App) -> bool {
        self.store.read(cx).is_unused(&self.slot)
    }

    /// Clears the slot's note (sent or discarded).
    pub fn clear_note(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, _| store.clear(&self.slot));
        cx.notify();
    }

    /// Enter and ⌘↵ ask Ferris — nothing in this bar sends the email.
    pub fn can_ask(&self, cx: &App) -> bool {
        let has_text = || {
            let mail = self.editor.read(cx).document();
            !mail.to_plain_text().trim().is_empty()
        };
        self.is_free(cx) && (!self.note(cx).trim().is_empty() || has_text())
    }

    /// Ferris is not writing and nobody dictates.
    fn is_free(&self, cx: &App) -> bool {
        !self.is_busy() && self.dictation.read(cx).state() == DictationState::Idle
    }

    /// Applies one key press to the editable note. Returns `true` when the
    /// key was consumed (typing, Backspace, ⌘V paste, Shift+Enter newline,
    /// ⌘↵ ask). Plain Enter returns `false` so the `enter → FerrisAsk` key
    /// binding fires exactly one ask; ⌘J/⌘D fall through to their bindings.
    pub fn handle_note_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        // ⌘↵ asks Ferris from the note (never sends the email).
        if key.modifiers.platform && key.key == "enter" {
            self.ask(cx);
            return true;
        }
        // ⌘V pastes clipboard text into the note.
        if key.modifiers.platform && key.key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return false;
            };
            let mut note = self.note(cx);
            note.push_str(&text);
            self.set_note(&note, cx);
            return true;
        }
        // Other ⌘/ctrl chords (⌘J, ⌘D, …) belong to the key bindings.
        if key.modifiers.platform || key.modifiers.control {
            return false;
        }
        match key.key.as_str() {
            // Shift+Enter inserts a newline; plain Enter is left to the
            // FerrisAsk binding (returns false).
            "enter" => {
                if key.modifiers.shift {
                    let mut note = self.note(cx);
                    note.push('\n');
                    self.set_note(&note, cx);
                    true
                } else {
                    false
                }
            }
            "backspace" => {
                let mut note = self.note(cx);
                let changed = note.pop().is_some();
                if changed {
                    self.set_note(&note, cx);
                }
                changed
            }
            _ => {
                let mut note = self.note(cx);
                if !crate::keyboard::edit_line(&mut note, event) {
                    return false;
                }
                self.set_note(&note, cx);
                true
            }
        }
    }

    pub fn ask(&mut self, cx: &mut Context<Self>) {
        if self.can_ask(cx) {
            self.emit_ask(cx);
        }
    }

    fn emit_ask(&mut self, cx: &mut Context<Self>) {
        cx.emit(FerrisBarEvent::Ask {
            note: self.note(cx),
            draft: self.editor.read(cx).document().to_plain_text().to_owned(),
        });
    }

    /// Another version, or a first one without any note.
    pub fn redraft(&mut self, cx: &mut Context<Self>) {
        if self.written {
            self.try_again(cx);
        } else if self.is_free(cx) {
            self.emit_ask(cx);
        }
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.written && self.is_free(cx) {
            self.restore_original(cx);
            self.reset(cx);
            cx.emit(FerrisBarEvent::TextChanged);
        }
    }

    /// The same note on the text from before Ferris wrote.
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        if self.is_free(cx) {
            if self.written {
                self.restore_original(cx);
            }
            self.emit_ask(cx);
        }
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.failed = false;
        cx.notify();
    }

    fn focus_mail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.editor.read(cx).focus_handle());
    }

    /// Adds a dictated sentence to the note.
    pub fn append_to_note(&mut self, text: &str, cx: &mut Context<Self>) {
        let note = self.note(cx);
        let note = format!("{} {}", note.trim_end(), text.trim());
        self.set_note(note.trim(), cx);
    }

    /// What Ferris is doing right now, with an explanation if it takes long.
    fn status(&self) -> Option<(&'static str, Option<&'static str>)> {
        match self.activity {
            Activity::Idle => None,
            Activity::Thinking => Some((
                self.env.t(StringKey::ComposerThinking),
                Some(self.env.t(StringKey::ComposerThinkingNote)),
            )),
            Activity::Waiting | Activity::Writing => {
                Some((self.env.t(StringKey::ComposerGenerating), None))
            }
        }
    }

    fn wrote_label(&self) -> &'static str {
        match self.variant {
            FerrisVariant::Reply => self.env.t(StringKey::FerrisWroteReply),
            FerrisVariant::Nudge => self.env.t(StringKey::FerrisWroteNudge),
            FerrisVariant::New => self.env.t(StringKey::FerrisWroteEmail),
        }
    }
}

impl gpui::Render for FerrisBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let note = self.note(cx);
        let can_ask = self.can_ask(cx);
        let written = self.written;
        let busy = self.is_busy();
        // ⌘J from outside a composer focuses the bar once it is on screen.
        if self.store.update(cx, |store, _| store.take_pending_focus()) {
            window.focus(&self.focus);
        }
        let wrote_label = self.wrote_label();
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        let note_focused = self.focus.is_focused(window);
        div()
            .debug_selector(|| "ferris-bar-wrap".into())
            .track_focus(&self.focus)
            .key_context("FerrisNote")
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.handle_note_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &FerrisAsk, _, cx| this.ask(cx)))
            .on_action(cx.listener(|this, _: &FerrisUndo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &FerrisTryAgain, _, cx| this.try_again(cx)))
            .on_action(
                cx.listener(|this, _: &FerrisToMail, window, cx| this.focus_mail(window, cx)),
            )
            .on_action(cx.listener(|this, _: &FerrisLeave, window, cx| {
                if this.is_busy() {
                    this.stop(cx);
                } else {
                    this.focus_mail(window, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &FerrisDictate, _, cx| {
                cx.emit(FerrisBarEvent::DictateRequested);
            }))
            .child(
                div()
                    .debug_selector(|| "ferris-bar".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(p.ferris_line))
                    .bg(rgb(p.ferris_bg))
                    .child(div().debug_selector(|| "ferris-bar-icon".into()).child(
                        crate::icons::ferris_when_working(
                            ("ferris-bar-mascot", self.slot.len() as u64),
                            if listening {
                                crate::icons::FerrisPose::Listen
                            } else if busy {
                                crate::icons::FerrisPose::Scan
                            } else {
                                crate::icons::FerrisPose::Awake
                            },
                            18.,
                            rgb(p.ferris),
                        ),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-label".into())
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(format!("{} ⌘J", self.env.t(StringKey::FerrisBarLabel))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-note".into())
                            .flex_1()
                            .min_w(px(80.))
                            .text_sm()
                            .border_b_1()
                            .border_color(rgb(if note_focused {
                                p.ferris
                            } else {
                                p.ferris_line
                            }))
                            .text_color(rgb(if note.is_empty() { p.text3 } else { p.text }))
                            .child(if note.is_empty() {
                                self.env.t(StringKey::FerrisBarPlaceholder).to_owned()
                            } else {
                                note
                            }),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-speak".into())
                            .id("ferris-bar-speak")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_color(rgb(if listening { p.danger } else { p.text2 }))
                            .hover(|el| el.bg(rgb(p.hover)))
                            .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                                cx.emit(FerrisBarEvent::DictateRequested);
                            }))
                            .child("🎤"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-ask".into())
                            .id("ferris-bar-ask")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_color(rgb(if can_ask { p.on_ferris } else { p.text3 }))
                            .bg(rgb(if can_ask { p.ferris } else { p.hover }))
                            .hover(|el| el.bg(rgb(if can_ask { p.ferris_line } else { p.hover })))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.ask(cx);
                            }))
                            .child("➤"),
                    ),
            )
            .child(self.dictation.clone())
            .when_some(self.status(), |el, (label, note)| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-bar-status".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .child(div().text_color(rgb(p.ferris)).child(label))
                        .when_some(note, |el, note| {
                            el.child(div().text_color(rgb(p.text3)).child(note))
                        }),
                )
            })
            .when(self.failed, |el| {
                let action = |id: &'static str, label: &'static str| {
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_color(rgb(p.accent))
                        .hover(|el| el.bg(rgb(p.accent_subtle)))
                        .child(label)
                };
                el.child(
                    div()
                        .debug_selector(|| "ferris-bar-error".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(rgb(p.danger))
                        .child(
                            div()
                                .flex_1()
                                .child(self.env.t(StringKey::ComposerGenerationError)),
                        )
                        .child(
                            action("ferris-bar-retry", self.env.t(StringKey::ComposerRetry))
                                .on_click(cx.listener(|this, _, _, cx| this.try_again(cx))),
                        )
                        .child(
                            action("ferris-bar-dismiss", self.env.t(StringKey::ComposerDismiss))
                                .on_click(cx.listener(|this, _, _, cx| this.dismiss_error(cx))),
                        ),
                )
            })
            .when(written && !busy, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-bar-result".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(rgb(p.text2))
                        .child(div().text_color(rgb(p.success)).child("✓"))
                        .child(wrote_label.to_owned())
                        .child(
                            div()
                                .debug_selector(|| "ferris-bar-undo".into())
                                .id("ferris-bar-undo")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_color(rgb(p.accent))
                                .hover(|el| el.bg(rgb(p.accent_subtle)))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.undo(cx);
                                }))
                                .child(self.env.t(StringKey::FerrisUndo)),
                        )
                        .child(
                            div()
                                .debug_selector(|| "ferris-bar-try-again".into())
                                .id("ferris-bar-try-again")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_color(rgb(p.accent))
                                .hover(|el| el.bg(rgb(p.accent_subtle)))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.try_again(cx);
                                }))
                                .child(self.env.t(StringKey::FerrisTryAgain)),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    #[test]
    fn note_slots_and_unused_detection() {
        assert_eq!(reply_note_slot("thread-1"), "reply:thread-1");
        assert_eq!(nudge_note_slot(42), "nudge:42");
        assert_eq!(NEW_NOTE_SLOT, "new");
        assert!(is_note_unused("Frag Ferris", None));
        assert!(is_note_unused("Frag Ferris", Some("etwas anderes")));
        assert!(!is_note_unused("Frag Ferris", Some("Frag Ferris")));
        assert!(!is_note_unused("   ", None));
        assert!(!is_note_unused("", None));
    }

    #[test]
    fn store_persists_per_slot_and_clears() {
        let mut store = FerrisNoteStore::new();
        store.set_note("reply:t1", "Kurz halten");
        store.set_note("new", "Neu");
        assert_eq!(store.note("reply:t1"), "Kurz halten");
        assert_eq!(store.note("new"), "Neu");
        assert!(store.is_unused("reply:t1"));
        store.mark_asked("reply:t1", "  Kurz halten  ");
        assert!(!store.is_unused("reply:t1"));
        // A changed note is unused again.
        store.set_note("reply:t1", "Doch lang");
        assert!(store.is_unused("reply:t1"));
        store.clear("reply:t1");
        assert_eq!(store.note("reply:t1"), "");
        assert_eq!(store.note("new"), "Neu");
        assert!(!store.take_pending_focus());
        store.request_focus();
        assert!(store.take_pending_focus());
        assert!(!store.take_pending_focus());
    }

    #[gpui::test]
    fn ferris_bar_asks_undoes_and_warns_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| {
                let store = cx.new(|_| FerrisNoteStore::new());
                let editor = cx.new(|cx| RichEditorView::new(env, cx));
                FerrisBar::new(env, store, NEW_NOTE_SLOT, FerrisVariant::New, editor, cx)
            });
            let events = Rc::new(RefCell::new(Vec::new()));
            let captured = events.clone();
            let _subscription = view.update(cx, |_, cx| {
                cx.subscribe_self(move |_, event: &FerrisBarEvent, _| {
                    captured.borrow_mut().push(event.clone());
                })
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-bar").is_some());
            assert!(cx.debug_bounds("ferris-bar-note").is_some());

            // Nothing to ask without a note or text.
            view.update(cx, |bar, cx| bar.ask(cx));
            assert!(events.borrow().is_empty());

            view.update(cx, |bar, cx| {
                bar.set_document(RichDocument::from_plain_text("mein Text"), cx);
                bar.set_note("Schreib eine kurze Antwort", cx);
                bar.ask(cx);
            });
            cx.run_until_parked();
            assert_eq!(
                events.borrow().as_slice(),
                [FerrisBarEvent::Ask {
                    note: "Schreib eine kurze Antwort".to_owned(),
                    draft: "mein Text".to_owned(),
                }]
            );

            // Ferris writes: the note counts as used and nobody can ask twice.
            view.update(cx, |bar, cx| {
                bar.begin(cx);
                assert!(!bar.is_note_unused(cx));
                assert!(!bar.can_ask(cx));
                bar.show_thinking(cx);
                bar.show_text("Hallo", cx);
                bar.show_thinking(cx);
                assert_eq!(bar.activity, Activity::Writing);
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-bar-status").is_some());
            assert!(cx.debug_bounds("ferris-bar-result").is_none());

            view.update(cx, |bar, cx| {
                bar.show_text("Hallo Jan", cx);
                bar.finish(true, cx);
                bar.set_note("Neue Anweisung", cx);
                // The changed note is unused again (warn before send).
                assert!(bar.is_note_unused(cx));
                assert_eq!(mail(bar, cx), "Hallo Jan");
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-bar-undo").is_some());
            assert!(cx.debug_bounds("ferris-bar-try-again").is_some());

            // Another try starts from the text of the user.
            view.update(cx, |bar, cx| bar.try_again(cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().last(),
                Some(&FerrisBarEvent::Ask {
                    note: "Neue Anweisung".to_owned(),
                    draft: "mein Text".to_owned(),
                })
            );
            view.update(cx, |bar, cx| {
                bar.begin(cx);
                bar.show_text("Anders", cx);
                bar.finish(true, cx);
                bar.undo(cx);
                assert_eq!(mail(bar, cx), "mein Text");
                assert!(!bar.is_written());
            });
        }
    }

    fn mail(bar: &FerrisBar, cx: &App) -> String {
        bar.editor.read(cx).document().to_plain_text().to_owned()
    }

    #[gpui::test]
    fn errors_and_stopping_bring_the_text_back(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::De);
        let (view, cx) = cx.add_window_view(|_, cx| {
            let editor = cx.new(|cx| RichEditorView::new(env, cx));
            let store = FerrisNoteStore::shared(cx);
            FerrisBar::new(env, store, NEW_NOTE_SLOT, FerrisVariant::New, editor, cx)
        });
        view.update(cx, |bar, cx| {
            bar.set_document(RichDocument::from_plain_text("mein Text"), cx);
            bar.begin(cx);
            bar.show_text("Hal", cx);
            bar.finish(false, cx);
            assert_eq!(mail(bar, cx), "mein Text");
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("ferris-bar-error").is_some());

        view.update(cx, |bar, cx| {
            bar.begin(cx);
            bar.show_text("Hal", cx);
            bar.stop(cx);
            assert_eq!(mail(bar, cx), "mein Text");
            // Text that is still on its way does not come back.
            bar.show_text("Hallo", cx);
            assert_eq!(mail(bar, cx), "mein Text");
            assert!(!bar.failed);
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
    fn ferris_bar_note_is_editable_by_keyboard(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| {
            let store = cx.new(|_| FerrisNoteStore::new());
            let editor = cx.new(|cx| RichEditorView::new(env, cx));
            FerrisBar::new(env, store, NEW_NOTE_SLOT, FerrisVariant::New, editor, cx)
        });
        cx.run_until_parked();

        // Typing appends to the note.
        view.update(cx, |bar, cx| {
            assert!(bar.handle_note_key(&char_event("h"), cx));
            assert!(bar.handle_note_key(&char_event("i"), cx));
        });
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "hi"));

        // Backspace removes the last character.
        view.update(cx, |bar, cx| {
            assert!(bar.handle_note_key(&key_event("backspace"), cx));
        });
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "h"));

        // Shift+Enter inserts a newline; plain Enter is left to the binding.
        let mut shift_enter = key_event("enter");
        shift_enter.keystroke.modifiers.shift = true;
        view.update(cx, |bar, cx| {
            assert!(bar.handle_note_key(&shift_enter, cx));
            assert!(!bar.handle_note_key(&key_event("enter"), cx));
        });
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "h\n"));

        // A bare ⌘ chord (⌘J) is not consumed by the note editor.
        let mut cmd_j = char_event("j");
        cmd_j.keystroke.modifiers.platform = true;
        view.update(cx, |bar, cx| {
            assert!(!bar.handle_note_key(&cmd_j, cx));
        });
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "h\n"));
    }
}
