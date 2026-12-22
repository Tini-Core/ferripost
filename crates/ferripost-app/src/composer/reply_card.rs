//! The inline reply/reply-all/forward card.
//!
//! Embedded at the bottom of the message sheet: recipient row computed by
//! [`compute_reply_recipients`], ⌘⇧A toggling Reply vs Reply-All, an editable
//! subject toggle, [`FerrisBar`] (slot `reply:<threadKey>`), [`DictationStrip`],
//! [`RichEditorView`], attachments and Send/Discard with the same guards as
//! the compose sheet. Forward mode prefills subject and quoted body via
//! [`forward_subject`]/[`forward_body`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::SystemTime;

use ferripost_core::i18n::StringKey;
use gpui::{Context, Entity, FocusHandle, Window, actions, div, prelude::*, rgb};

use super::ComposerEnv;
use super::attachments::{AttachmentSlots, OutgoingAttachment};
use super::dictation_strip::DictationStrip;
use super::encryption_toggle::EncryptionToggle;
use super::ferris_bar::{FerrisBar, FerrisNoteStore, FerrisVariant, reply_note_slot};
use super::outgoing::{OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html};
use super::recipient_input::RecipientInput;
use super::reply_logic::{
    ForwardMessage, ReplyMessage, ReplyRecipients, ReplyScope, compute_reply_recipients,
    forward_body, forward_subject,
};
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_state::{
    CancelResult, ComposerPhase, PendingSend, SendQueueState, mentions_attachment,
};
use super::signature_view::SignatureConfig;

/// The card's mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyMode {
    Reply,
    ReplyAll,
    Forward,
}

impl ReplyMode {
    fn scope(self) -> ReplyScope {
        match self {
            Self::Reply | Self::Forward => ReplyScope::Sender,
            Self::ReplyAll => ReplyScope::All,
        }
    }
}

/// Events the card emits to its parent.
#[derive(Clone, Debug, PartialEq)]
pub enum ReplyCardEvent {
    /// ⌘D or the Dictate button: start/stop dictating.
    DictateRequested,
    Send(Box<OutgoingDraft>),
    Discard,
    /// ⌘⇧A toggled Reply vs Reply-All.
    ScopeChanged(ReplyMode),
}

impl gpui::EventEmitter<ReplyCardEvent> for ReplyComposerCard {}

actions!(
    ferripost,
    [ToggleReplyScope, ReplySend, ReplyDiscard, ToggleSubjectEdit]
);

/// The inline reply composer card.
pub struct ReplyComposerCard {
    env: ComposerEnv,
    focus: FocusHandle,
    mode: ReplyMode,
    thread_key: String,
    messages: Vec<ReplyMessage>,
    own_emails: Vec<String>,
    recipients: Option<ReplyRecipients>,
    subject: String,
    subject_edited: bool,
    editing_subject: bool,
    to: Entity<RecipientInput>,
    cc: Entity<RecipientInput>,
    bcc: Entity<RecipientInput>,
    /// The `+` drawer revealing the extra Cc/Bcc fields.
    show_extras: bool,
    /// Removed recipient chips, restorable via `↺` (shared with the inputs).
    removed_chips: Rc<RefCell<Vec<String>>>,
    encryption: Entity<EncryptionToggle>,
    ferris_notes: Entity<FerrisNoteStore>,
    ferris_bar: Entity<FerrisBar>,
    dictation: Entity<DictationStrip>,
    editor: Entity<RichEditorView>,
    attachments: AttachmentSlots,
    signature: Option<SignatureConfig>,
    phase: ComposerPhase,
    send_queue: SendQueueState,
    confirm_send: bool,
    last_send_blocked: Option<SendBlocker>,
}

impl ReplyComposerCard {
    pub fn new(
        env: ComposerEnv,
        thread_key: &str,
        messages: Vec<ReplyMessage>,
        own_emails: Vec<String>,
        mode: ReplyMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let slot = reply_note_slot(thread_key);
        let ferris_notes = FerrisNoteStore::shared(cx);
        let editor = cx.new(|cx| RichEditorView::new(env, cx));
        let ferris_bar = cx.new(|cx| {
            FerrisBar::new(
                env,
                ferris_notes.clone(),
                &slot,
                FerrisVariant::Reply,
                editor.clone(),
                cx,
            )
        });
        let dictation = cx.new(|cx| DictationStrip::new(env, cx));
        let removed_chips: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let track = |removed: &Rc<RefCell<Vec<String>>>| {
            let removed = removed.clone();
            move |address: &str| removed.borrow_mut().push(address.to_owned())
        };
        let to = cx.new(|cx| {
            RecipientInput::new(env, env.label("An", "To"), cx)
                .on_chip_removed(track(&removed_chips))
        });
        let cc =
            cx.new(|cx| RecipientInput::new(env, "CC", cx).on_chip_removed(track(&removed_chips)));
        let bcc =
            cx.new(|cx| RecipientInput::new(env, "BCC", cx).on_chip_removed(track(&removed_chips)));
        let encryption =
            cx.new(|cx| EncryptionToggle::new(env, EncryptionToggle::organizational_default(), cx));
        let recipients = compute_reply_recipients(&messages, &own_emails, mode.scope());
        let subject = recipients
            .as_ref()
            .map(|r| r.subject.clone())
            .unwrap_or_default();
        // ⌘⇧A toggles Reply vs Reply-All, ⌘↵ sends (port of the reply
        // composer shortcuts).
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-shift-a", ToggleReplyScope, None),
            gpui::KeyBinding::new("cmd-enter", ReplySend, None),
        ]);
        let mut card = Self {
            env,
            focus: cx.focus_handle(),
            mode,
            thread_key: thread_key.to_owned(),
            messages,
            own_emails,
            recipients,
            subject,
            subject_edited: false,
            editing_subject: false,
            to,
            cc,
            bcc,
            show_extras: false,
            removed_chips,
            encryption,
            ferris_notes,
            ferris_bar,
            dictation,
            editor,
            attachments: AttachmentSlots::new(),
            signature: None,
            phase: ComposerPhase::Idle,
            send_queue: SendQueueState::new(),
            confirm_send: false,
            last_send_blocked: None,
        };
        card.refill_recipients(cx);
        card
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn mode(&self) -> ReplyMode {
        self.mode
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn phase(&self) -> ComposerPhase {
        self.phase
    }

    pub fn last_send_blocked(&self) -> Option<SendBlocker> {
        self.last_send_blocked
    }

    pub fn editor(&self) -> Entity<RichEditorView> {
        self.editor.clone()
    }

    pub fn ferris_bar(&self) -> Entity<FerrisBar> {
        self.ferris_bar.clone()
    }

    pub fn dictation(&self) -> Entity<DictationStrip> {
        self.dictation.clone()
    }

    pub fn recipient_input(&self, cc: bool) -> Entity<RecipientInput> {
        if cc { self.cc.clone() } else { self.to.clone() }
    }

    pub fn bcc_input(&self) -> Entity<RecipientInput> {
        self.bcc.clone()
    }

    pub fn encryption(&self) -> Entity<EncryptionToggle> {
        self.encryption.clone()
    }

    /// Whether the `+` extras drawer (Cc/Bcc) is open.
    pub fn show_extras(&self) -> bool {
        self.show_extras
    }

    /// Toggles the `+` drawer revealing the extra Cc/Bcc fields.
    pub fn toggle_extras(&mut self, cx: &mut Context<Self>) {
        self.show_extras = !self.show_extras;
        cx.notify();
    }

    /// How many removed chips can be restored via `↺`.
    pub fn removed_count(&self) -> usize {
        self.removed_chips.borrow().len()
    }

    /// Restores the most recently removed recipient chip to the To field.
    pub fn restore_last_removed(&mut self, cx: &mut Context<Self>) -> bool {
        let address = self.removed_chips.borrow_mut().pop();
        let Some(address) = address else {
            return false;
        };
        self.to.update(cx, |input, cx| {
            input.add_chip(&address, cx);
        });
        cx.notify();
        true
    }

    pub fn send_queue(&self) -> &SendQueueState {
        &self.send_queue
    }

    pub fn attachments(&self) -> &[OutgoingAttachment] {
        self.attachments.get(&reply_note_slot(&self.thread_key))
    }

    pub fn set_signature(&mut self, signature: Option<SignatureConfig>, cx: &mut Context<Self>) {
        self.signature = signature;
        cx.notify();
    }

    /// Fills the recipient chips from the computed reply set.
    fn refill_recipients(&mut self, cx: &mut Context<Self>) {
        let recipients = self.recipients.clone();
        self.to.update(cx, |input, cx| {
            input.clear_chips(cx);
            if let Some(recipients) = &recipients {
                for address in &recipients.to {
                    input.add_chip(address, cx);
                }
            }
        });
        self.cc.update(cx, |input, cx| {
            input.clear_chips(cx);
            if let Some(recipients) = &recipients {
                for address in &recipients.cc {
                    input.add_chip(address, cx);
                }
            }
        });
    }

    /// ⌘⇧A toggles Reply vs Reply-All (M80): the recipient set is recomputed.
    pub fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        self.mode = match self.mode {
            ReplyMode::ReplyAll => ReplyMode::Reply,
            _ => ReplyMode::ReplyAll,
        };
        self.recompute(cx);
        cx.emit(ReplyCardEvent::ScopeChanged(self.mode));
    }

    pub fn set_mode(&mut self, mode: ReplyMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.recompute(cx);
            cx.emit(ReplyCardEvent::ScopeChanged(mode));
        }
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        self.recipients =
            compute_reply_recipients(&self.messages, &self.own_emails, self.mode.scope());
        if !self.subject_edited {
            self.subject = self
                .recipients
                .as_ref()
                .map(|r| r.subject.clone())
                .unwrap_or_default();
        }
        self.refill_recipients(cx);
        cx.notify();
    }

    /// The editable subject toggle (audit A3): `None` semantics = the default
    /// "Re: …" subject; editing overrides it, resetting restores it.
    pub fn toggle_subject_editing(&mut self, cx: &mut Context<Self>) {
        self.editing_subject = !self.editing_subject;
        cx.notify();
    }

    pub fn edit_subject(&mut self, subject: &str, cx: &mut Context<Self>) {
        self.subject = subject.to_owned();
        self.subject_edited = true;
        cx.notify();
    }

    pub fn reset_subject(&mut self, cx: &mut Context<Self>) {
        self.subject_edited = false;
        self.subject = self
            .recipients
            .as_ref()
            .map(|r| r.subject.clone())
            .unwrap_or_default();
        cx.notify();
    }

    /// Forward mode: prefills the folded subject and the quoted body.
    pub fn set_forward(&mut self, message: &ForwardMessage, cx: &mut Context<Self>) {
        self.mode = ReplyMode::Forward;
        self.subject = forward_subject(message.subject.as_deref());
        self.subject_edited = true;
        let body = forward_body(message, self.env.language);
        self.editor.update(cx, |editor, cx| {
            editor.set_document(RichDocument::from_plain_text(&body), cx);
        });
        cx.notify();
    }

    pub fn add_attachments(
        &mut self,
        offered: Vec<OutgoingAttachment>,
        cx: &mut Context<Self>,
    ) -> Option<super::attachments::AddRejection> {
        let slot = reply_note_slot(&self.thread_key);
        let rejected = self.attachments.add(&slot, offered);
        cx.notify();
        rejected
    }

    pub fn begin_send(&mut self, pending: PendingSend, now: SystemTime, cx: &mut Context<Self>) {
        self.send_queue.begin(pending, now);
        self.phase = ComposerPhase::Sending;
        cx.notify();
    }

    /// Undo inside the window: cancels the deferred thread archiving and
    /// restores the draft back into this reply card.
    pub fn undo_send(&mut self, now: SystemTime, cx: &mut Context<Self>) -> CancelResult {
        let Some(outbox_id) = self.send_queue.pending().map(|pending| pending.outbox_id) else {
            return CancelResult::Unknown;
        };
        let result = self.send_queue.cancel(outbox_id, now);
        if let CancelResult::Undone(draft) = &result {
            let draft = draft.clone();
            self.subject = draft.subject.clone();
            self.editor.update(cx, |editor, cx| {
                editor.set_document(RichDocument::from_plain_text(&draft.text_body), cx);
            });
            self.phase = ComposerPhase::Ready;
        }
        cx.notify();
        result
    }

    /// The send guards + draft construction (same rules as the compose
    /// sheet). On success emits [`ReplyCardEvent::Send`].
    pub fn send(&mut self, cx: &mut Context<Self>) {
        // The encryption toggle owns the plan: never downgrade a required or
        // explicitly encrypted reply while the recipient plan is missing.
        if self.encryption.read(cx).blocks_send() {
            self.block(SendBlocker::EncryptionBlocked, cx);
            return;
        }
        let to = self.to.read(cx).all_addresses();
        let cc = self.cc.read(cx).all_addresses();
        let bcc = self.bcc.read(cx).all_addresses();
        if to.is_empty() && cc.is_empty() && bcc.is_empty() {
            self.block(SendBlocker::NoRecipient, cx);
            return;
        }
        let text = self.editor.read(cx).document().to_plain_text().to_owned();
        if !self.confirm_send && mentions_attachment(&text) && self.attachments().is_empty() {
            self.confirm_send = true;
            self.block(SendBlocker::AttachmentMentioned, cx);
            return;
        }
        if !self.confirm_send && self.ferris_bar.read(cx).is_note_unused(cx) {
            self.confirm_send = true;
            self.block(SendBlocker::UnusedFerrisNote, cx);
            return;
        }
        let html_raw = self.editor.read(cx).document().to_safe_html();
        let (text_body, html_raw) = build_bodies(&text, &html_raw, self.signature.as_ref());
        let html_body = match sanitize_outgoing_html(&html_raw) {
            Ok(html) => html,
            Err(_) => {
                self.block(SendBlocker::SendFailed, cx);
                return;
            }
        };
        let (planned_security, encrypt) = {
            let toggle = self.encryption.read(cx);
            (toggle.planned_security(), toggle.encrypt())
        };
        let draft = OutgoingDraft {
            account_id: None,
            from_addr: String::new(),
            to,
            cc,
            bcc,
            subject: self.subject.clone(),
            text_body,
            html_body,
            attachments: self.attachments().to_vec(),
            planned_security,
            encrypt,
            thread_key: Some(self.thread_key.clone()),
            reply_to_message_id: self.recipients.as_ref().map(|r| r.reply_to_message_id),
        };
        self.confirm_send = false;
        self.last_send_blocked = None;
        self.phase = ComposerPhase::Sending;
        cx.emit(ReplyCardEvent::Send(Box::new(draft)));
        cx.notify();
    }

    pub fn discard(&mut self, cx: &mut Context<Self>) {
        let slot = reply_note_slot(&self.thread_key);
        self.ferris_notes.update(cx, |store, _| store.clear(&slot));
        self.attachments.clear(&slot);
        self.phase = ComposerPhase::Idle;
        self.confirm_send = false;
        self.last_send_blocked = None;
        cx.emit(ReplyCardEvent::Discard);
        cx.notify();
    }

    pub(crate) fn block(&mut self, blocker: SendBlocker, cx: &mut Context<Self>) {
        self.last_send_blocked = Some(blocker);
        cx.notify();
    }

    fn mode_label(&self) -> &'static str {
        match self.mode {
            ReplyMode::Reply => self.env.label("Antwort", "Reply"),
            ReplyMode::ReplyAll => self.env.t(StringKey::ReplyAllToggle),
            ReplyMode::Forward => self.env.label("Weiterleiten", "Forward"),
        }
    }
}

impl gpui::Render for ReplyComposerCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let mode_label = self.mode_label();
        let blocked = self.last_send_blocked;
        let show_cc = self.mode == ReplyMode::ReplyAll;
        let show_extras = self.show_extras;
        let removed = self.removed_count();
        let editing_subject = self.editing_subject;
        div()
            .debug_selector(|| "reply-card".into())
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ToggleReplyScope, _, cx| {
                this.toggle_scope(cx);
            }))
            .on_action(cx.listener(|this, _: &ReplySend, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &ReplyDiscard, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &ToggleSubjectEdit, _, cx| {
                this.toggle_subject_editing(cx);
            }))
            .child(
                div()
                    .debug_selector(|| "reply-head".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_sm()
                            .child(mode_label.to_owned()),
                    )
                    .child(
                        div()
                            .debug_selector(|| "reply-scope-toggle".into())
                            .id("reply-scope-toggle")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.accent))
                            .hover(|el| el.bg(rgb(p.accent_subtle)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.toggle_scope(cx);
                            }))
                            .child(self.env.t(StringKey::ReplyAllToggle)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "reply-subject-toggle".into())
                            .id("reply-subject-toggle")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.accent)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.toggle_subject_editing(cx);
                            }))
                            .child(self.env.t(StringKey::ReplySubjectLabel)),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "reply-subject".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgb(if editing_subject { p.text } else { p.text2 }))
                    .child(if self.subject.is_empty() {
                        self.env.label("Betreff", "Subject").to_owned()
                    } else {
                        self.subject.clone()
                    }),
            )
            .child(self.to.clone())
            .when(show_cc || show_extras, |el| el.child(self.cc.clone()))
            .when(show_extras, |el| el.child(self.bcc.clone()))
            // `+` drawer toggle and `↺` restore for removed chips.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "reply-extras-toggle".into())
                            .id("reply-extras-toggle")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.accent)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.toggle_extras(cx);
                            }))
                            .child("+ Cc/Bcc"),
                    )
                    .when(removed > 0, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "reply-restore-removed".into())
                                .id("reply-restore-removed")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .text_color(rgb(p.accent))
                                .hover(|el| el.bg(rgb(p.accent_subtle)))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.restore_last_removed(cx);
                                }))
                                .child(format!("↺ {removed}")),
                        )
                    }),
            )
            .child(self.encryption.clone())
            .child(self.ferris_bar.clone())
            .child(self.dictation.clone())
            .child(self.editor.clone())
            .when_some(blocked, |el, blocker| {
                let text = match blocker {
                    SendBlocker::NoRecipient => self.env.t(StringKey::ToastNoRecipient).to_owned(),
                    SendBlocker::AttachmentMentioned => {
                        self.env.t(StringKey::ComposeForgotAttachment).to_owned()
                    }
                    SendBlocker::UnusedFerrisNote => self
                        .env
                        .label(
                            "Ferris hat eine unbenutzte Notiz.",
                            "Ferris has an unused note.",
                        )
                        .to_owned(),
                    _ => self.env.t(StringKey::ComposerGenerationError).to_owned(),
                };
                el.child(
                    div()
                        .debug_selector(|| "send-warning".into())
                        .text_sm()
                        .text_color(rgb(p.danger))
                        .child(text),
                )
            })
            .child(
                div()
                    .debug_selector(|| "reply-footer".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "reply-send".into())
                            .id("reply-send")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_color(rgb(p.on_accent))
                            .hover(|el| el.bg(rgb(p.accent_hover)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.send(cx);
                            }))
                            .child(format!("{} ⌘↵", self.env.t(StringKey::ComposerSendReply))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "reply-dictate".into())
                            .id("reply-dictate")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.text2))
                            .hover(|el| el.bg(rgb(p.pane)))
                            .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                                cx.emit(ReplyCardEvent::DictateRequested);
                            }))
                            .child(format!("🎤 {} ⌘D", self.env.t(StringKey::BarDictate))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "reply-discard".into())
                            .id("reply-discard")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.danger)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.discard(cx);
                            }))
                            .child(self.env.t(StringKey::ComposerDiscard)),
                    ),
            )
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

    fn messages() -> Vec<ReplyMessage> {
        vec![
            ReplyMessage {
                id: 1,
                from_addr: Some("lena@ferripost.example".to_owned()),
                to: vec!["ferris@ferripost.example".to_owned()],
                cc: vec!["jonas@ferripost.example".to_owned()],
                reply_to: Vec::new(),
                subject: Some("Plan".to_owned()),
            },
            ReplyMessage {
                id: 2,
                from_addr: Some("ferris@ferripost.example".to_owned()),
                to: vec!["lena@ferripost.example".to_owned()],
                cc: Vec::new(),
                reply_to: Vec::new(),
                subject: Some("Re: Plan".to_owned()),
            },
        ]
    }

    fn own() -> Vec<String> {
        vec!["ferris@ferripost.example".to_owned()]
    }

    #[gpui::test]
    fn reply_card_renders_scopes_and_sends_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let card = ReplyComposerCard::new(
                    env,
                    "thread-1",
                    messages(),
                    own(),
                    ReplyMode::Reply,
                    cx,
                );
                window.focus(&card.focus_handle());
                card
            });
            let events = Rc::new(RefCell::new(Vec::new()));
            let captured = events.clone();
            let _subscription = view.update(cx, |_, cx| {
                cx.subscribe_self(move |_, event: &ReplyCardEvent, _| {
                    captured.borrow_mut().push(event.clone());
                })
            });
            cx.run_until_parked();
            for selector in [
                "reply-card",
                "reply-subject",
                "reply-scope-toggle",
                "reply-subject-toggle",
                "ferris-bar",
                "editor-body",
                "reply-send",
                "reply-discard",
                "recipient-input",
            ] {
                assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
            }
            view.read_with(cx, |card, cx| {
                assert_eq!(card.subject(), "Re: Plan");
                assert_eq!(card.mode(), ReplyMode::Reply);
                // Reply (not all): only the last foreign sender is chipped.
                assert_eq!(card.recipient_input(false).read(cx).chips().len(), 1);
                assert!(card.recipient_input(true).read(cx).chips().is_empty());
            });

            // ⌘⇧A toggles Reply-All: the CC row fills with the other recipients.
            cx.dispatch_action(ToggleReplyScope);
            cx.run_until_parked();
            view.read_with(cx, |card, cx| {
                assert_eq!(card.mode(), ReplyMode::ReplyAll);
                assert_eq!(card.recipient_input(true).read(cx).chips().len(), 1);
                assert_eq!(
                    card.recipient_input(true).read(cx).chips()[0]
                        .address
                        .as_str(),
                    "jonas@ferripost.example"
                );
            });
            {
                let captured = events.borrow();
                assert_eq!(
                    captured.as_slice(),
                    [ReplyCardEvent::ScopeChanged(ReplyMode::ReplyAll)]
                );
            }

            // The editable subject toggle overrides the default subject.
            view.update(cx, |card, cx| {
                card.toggle_subject_editing(cx);
                card.edit_subject("Re: Neuer Betreff", cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |card, _| {
                assert_eq!(card.subject(), "Re: Neuer Betreff");
            });

            // Send with the computed recipients.
            view.update(cx, |card, cx| {
                card.editor().update(cx, |editor, cx| {
                    editor.insert_text("Hallo Lena", cx);
                });
                card.send(cx);
            });
            cx.run_until_parked();
            {
                let captured = events.borrow();
                let send = captured
                    .iter()
                    .find_map(|event| match event {
                        ReplyCardEvent::Send(draft) => Some(draft),
                        _ => None,
                    })
                    .expect("send event");
                assert_eq!(send.to, ["lena@ferripost.example"]);
                assert_eq!(send.cc, ["jonas@ferripost.example"]);
                assert_eq!(send.subject, "Re: Neuer Betreff");
                assert_eq!(send.thread_key.as_deref(), Some("thread-1"));
                assert_eq!(send.reply_to_message_id, Some(2));
                assert!(send.html_body.contains("Hallo Lena"));
            }
        }
    }

    #[gpui::test]
    fn forward_mode_prefills_subject_and_quote(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::De);
        let (view, cx) = cx.add_window_view(|_, cx| {
            ReplyComposerCard::new(env, "thread-1", messages(), own(), ReplyMode::Reply, cx)
        });
        cx.run_until_parked();
        view.update(cx, |card, cx| {
            card.set_forward(
                &ForwardMessage {
                    subject: Some("Re: Plan".to_owned()),
                    from_name: Some("Lena".to_owned()),
                    from_addr: Some("lena@ferripost.example".to_owned()),
                    to: vec![(None, "ferris@ferripost.example".to_owned())],
                    cc: vec![],
                    date_label: Some("5. Jan. 2026, 10:00".to_owned()),
                    body_text: Some("Ursprünglicher Text".to_owned()),
                    body_html: None,
                },
                cx,
            );
        });
        cx.run_until_parked();
        view.read_with(cx, |card, cx| {
            assert_eq!(card.mode(), ReplyMode::Forward);
            assert_eq!(card.subject(), "Fwd: Plan");
            let text = card.editor().read(cx).document().to_plain_text();
            assert!(text.contains("---------- Weitergeleitete Nachricht ----------"));
            assert!(text.contains("Ursprünglicher Text"));
        });
    }
}
