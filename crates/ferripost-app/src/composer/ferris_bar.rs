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

use crate::type_scale::TypeScale as _;
use std::collections::HashMap;

use ferripost_core::i18n::StringKey;
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::dictation_strip::{DictationState, DictationStrip};
use super::{ComposerEnv, parts};
use super::{RichDocument, RichEditorView};
use crate::text_edit::TextField;
use crate::ui_kit::ListenerAction as _;

/// Below this width the bar drops its label and shortens the placeholder.
const NARROW_BAR: f32 = 400.;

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
    /// What Ferris wrote. Once the user changes it, Undo would lose that.
    result: Option<String>,
    /// Whose style Ferris writes in.
    voice: String,
    failed: bool,
    dictation: Entity<DictationStrip>,
    narrow: bool,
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
            gpui::KeyBinding::new("cmd-enter", FerrisAsk, Some("FerrisNote")),
            gpui::KeyBinding::new("escape", FerrisLeave, Some("FerrisNote")),
        ]);
        // An empty bar can ask as soon as the mail has text.
        cx.observe(&editor, |bar, editor, cx| {
            let changed = |result: &String| *result != editor.read(cx).document().to_safe_html();
            if bar.written && bar.result.as_ref().is_some_and(changed) {
                bar.reset(cx);
            }
            cx.notify();
        })
        .detach();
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
            result: None,
            voice: String::new(),
            failed: false,
            dictation,
            narrow: false,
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
        self.result = None;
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

    pub(crate) fn set_voice(&mut self, voice: String) {
        self.voice = voice;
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
        self.result = success.then(|| self.editor.read(cx).document().to_safe_html());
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

    /// The hint beside Send while the note has not been used.
    pub(crate) fn unused_hint(&self, cx: &App) -> Option<StringKey> {
        self.is_note_unused(cx)
            .then_some(StringKey::FerrisNoteUnused)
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
    fn status(&self) -> Option<(&'static str, Option<String>)> {
        match self.activity {
            Activity::Idle => None,
            Activity::Thinking => Some((
                self.env.t(StringKey::ComposerThinking),
                Some(self.env.t(StringKey::ComposerThinkingNote).to_owned()),
            )),
            Activity::Waiting | Activity::Writing => {
                let prefix = self.env.t(StringKey::VoicePrefix);
                let voice = (!self.voice.is_empty()).then(|| format!("{prefix} {}", self.voice));
                Some((self.env.t(StringKey::ComposerGenerating), voice))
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
        let look = self.env.look();
        let narrow = self.narrow;
        let ask_label = if !can_ask {
            StringKey::FerrisBarNeedsText
        } else if note.trim().is_empty() {
            StringKey::FerrisBarAskPolish
        } else {
            StringKey::FerrisBarAsk
        };
        let wrote_label = self.wrote_label();
        let listening = self.dictation.read(cx).state() == DictationState::Listening;
        let note_focused = self.focus.is_focused(window);
        div()
            .debug_selector(|| "ferris-bar-wrap".into())
            .key_context("FerrisNote")
            .flex_none()
            .flex()
            .flex_col()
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
            .pt(px(10.))
            .child(
                div()
                    .debug_selector(|| "ferris-bar".into())
                    .relative()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .py(px(8.))
                    .rounded(look.control())
                    .when(written && !busy, |el| {
                        el.rounded_bl(px(0.)).rounded_br(px(0.))
                    })
                    .border(px(1.5))
                    .when(!note_focused, |el| el.border_dashed())
                    .border_color(rgb(if note_focused {
                        p.ferris
                    } else {
                        p.ferris_line
                    }))
                    .bg(rgb(p.ferris_bg))
                    .child(crate::ui_kit::measure_width({
                        let bar = cx.entity().downgrade();
                        move |width, cx| {
                            let _ = bar.update(cx, |bar, cx| {
                                let narrow = width < NARROW_BAR;
                                if bar.narrow != narrow {
                                    bar.narrow = narrow;
                                    cx.notify();
                                }
                            });
                        }
                    }))
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-icon".into())
                            .flex_none()
                            .mt(px(if narrow { 2. } else { 7. }))
                            .child(crate::icons::ferris_when_working(
                                ("ferris-bar-mascot", self.slot.len() as u64),
                                if listening {
                                    crate::icons::FerrisPose::Listen
                                } else if busy {
                                    crate::icons::FerrisPose::Scan
                                } else {
                                    crate::icons::FerrisPose::Awake
                                },
                                24.,
                                rgb(p.ferris),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .when(!narrow, |el| {
                                el.child(
                                    div()
                                        .debug_selector(|| "ferris-bar-label".into())
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .fs_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.ferris))
                                        .child(self.env.t(StringKey::FerrisBarLabel))
                                        .child(
                                            look.kbd("⌘J")
                                                .border_color(rgb(p.ferris_line))
                                                .text_color(rgb(p.ferris)),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .debug_selector(|| "ferris-bar-note".into())
                                    .id("ferris-bar-note")
                                    .max_h(px(162.))
                                    .overflow_y_scroll()
                                    .fs_base()
                                    .line_height(gpui::relative(1.45))
                                    .text_color(rgb(p.text))
                                    .child(
                                        TextField::bound(
                                            &self.focus,
                                            &note,
                                            p,
                                            cx,
                                            |bar, text, cx| {
                                                bar.set_note(text, cx);
                                            },
                                        )
                                        .placeholder(self.env.t(if narrow {
                                            StringKey::FerrisBarPlaceholderNarrow
                                        } else {
                                            StringKey::FerrisBarPlaceholder
                                        }))
                                        .placeholder_color(p.ferris)
                                        .max_chars(4000)
                                        .multiline(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-speak".into())
                            .id("ferris-bar-speak")
                            .flex_none()
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(look.control())
                            .cursor_pointer()
                            .hover(|el| el.bg(rgb(p.hover)))
                            .tooltip(crate::chrome::sidebar::tooltip_for(
                                self.env
                                    .t(if listening {
                                        StringKey::ComposerStopRecording
                                    } else {
                                        StringKey::FerrisBarSpeak
                                    })
                                    .to_owned(),
                                Some("⌘D"),
                                self.env.language,
                            ))
                            .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                                cx.emit(FerrisBarEvent::DictateRequested);
                            }))
                            .child(crate::icons::icon_with_stroke(
                                crate::icons::IconKind::Mic,
                                16.,
                                1.9,
                                rgb(if listening { p.danger } else { p.ferris }),
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ferris-bar-ask".into())
                            .id("ferris-bar-ask")
                            .flex_none()
                            .size(px(32.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(look.control())
                            .bg(rgb(p.ferris))
                            .when(!can_ask, |el| el.opacity(0.45))
                            .when(can_ask, |el| el.cursor_pointer())
                            .tooltip(crate::chrome::sidebar::tooltip_for(
                                self.env.t(ask_label).to_owned(),
                                can_ask.then_some("↵"),
                                self.env.language,
                            ))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.ask(cx);
                            }))
                            .child(crate::icons::icon_with_stroke(
                                crate::icons::IconKind::Arrow,
                                16.,
                                2.2,
                                rgb(p.on_ferris),
                            )),
                    ),
            )
            .child(self.dictation.clone())
            .when_some(self.status(), |el, (label, note)| {
                el.child(
                    parts::notice_row(self.env, false)
                        .debug_selector(|| "ferris-bar-status".into())
                        .mt(px(6.))
                        .border_1()
                        .rounded(look.control())
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(label),
                        )
                        .children(note),
                )
            })
            .when(self.failed, |el| {
                el.child(
                    parts::notice_row(self.env, true)
                        .debug_selector(|| "ferris-bar-error".into())
                        .mt(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .child(self.env.t(StringKey::ComposerGenerationError)),
                        )
                        .child(parts::notice_action(
                            self.env,
                            "ferris-bar-retry",
                            self.env.t(StringKey::ComposerRetry),
                            cx.listener_action(|bar: &mut Self, cx| bar.try_again(cx)),
                        ))
                        .child(parts::notice_action(
                            self.env,
                            "ferris-bar-dismiss",
                            self.env.t(StringKey::ComposerDismiss),
                            cx.listener_action(|bar: &mut Self, cx| bar.dismiss_error(cx)),
                        )),
                )
            })
            .when(written && !busy, |el| {
                el.child(
                    div()
                        .debug_selector(|| "ferris-bar-result".into())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(12.))
                        .gap_y(px(4.))
                        .px(px(12.))
                        .py(px(6.))
                        .border_1()
                        .border_t_0()
                        .border_color(rgb(p.ferris_line))
                        .rounded_bl(look.control())
                        .rounded_br(look.control())
                        .fs_sm()
                        .child(crate::icons::icon_with_stroke(
                            crate::icons::IconKind::Check,
                            14.,
                            2.4,
                            rgb(p.success),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(wrote_label),
                        )
                        .child(parts::notice_action(
                            self.env,
                            "ferris-bar-undo",
                            self.env.t(StringKey::FerrisUndo),
                            cx.listener_action(|bar: &mut Self, cx| bar.undo(cx)),
                        ))
                        .child(parts::notice_action(
                            self.env,
                            "ferris-bar-try-again",
                            self.env.t(StringKey::FerrisTryAgain),
                            cx.listener_action(|bar: &mut Self, cx| bar.try_again(cx)),
                        )),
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

    #[gpui::test]
    fn the_note_is_typed_and_enter_asks(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| {
            let store = cx.new(|_| FerrisNoteStore::new());
            let editor = cx.new(|cx| RichEditorView::new(env, cx));
            FerrisBar::new(env, store, NEW_NOTE_SLOT, FerrisVariant::New, editor, cx)
        });
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let notes = asked.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if let FerrisBarEvent::Ask { note, .. } = event {
                    notes.borrow_mut().push(note.clone());
                }
            })
        });
        let focus = view.read_with(cx, |bar, _| bar.focus.clone());
        cx.update(|window, _| window.focus(&focus));
        cx.simulate_input("hio");
        cx.simulate_keystrokes("backspace shift-enter");
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "hi\n"));
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("cmd-enter");
        view.read_with(cx, |bar, cx| assert_eq!(bar.note(cx), "hi\n"));
        assert_eq!(asked.borrow().len(), 2);
    }
}
