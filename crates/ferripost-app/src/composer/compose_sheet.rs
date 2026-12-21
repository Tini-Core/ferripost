//! The full new-message sheet.
//!
//! Combines To/CC/BCC (⌘⇧C/⌘⇧B expandable), Subject, [`FromAccountPicker`],
//! [`FerrisBar`], [`DictationStrip`], [`RichEditorView`], the attachments bar
//! (20 files / 18 MiB cap, metadata only), [`EncryptionToggle`],
//! [`SignatureContent`] and Send ⌘↵ / Discard. The send guards port the
//! renderer: no recipient, the attachment-mention reminder ("you mentioned an
//! attachment — send anyway?"), the unused-ferris-note warning and the
//! encryption block. Outgoing HTML is the safe subset from
//! [`RichDocument::to_safe_html`], passed fail-closed through
//! `ferripost_security::MailHtmlSanitizer` (never hand-rolled sanitization).

use std::time::SystemTime;

use ferripost_core::i18n::StringKey;
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::attachments::{AddRejection, AttachmentSlots, NEW_MESSAGE_SLOT, OutgoingAttachment};
use super::dictation_strip::DictationStrip;
use super::encryption_toggle::EncryptionToggle;
use super::ferris_bar::{FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant, NEW_NOTE_SLOT};
use super::from_picker::{AccountSummary, FromAccountPicker};
use super::outgoing::{
    OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html, warning_text,
};
use super::recipient_input::RecipientInput;
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_state::{
    CancelResult, ComposerPhase, PendingSend, RestoredDraft, SendQueueState, mentions_attachment,
};
use super::signature_view::{SignatureConfig, SignatureContent};

/// Events the sheet emits to its parent.
#[derive(Clone, Debug)]
pub enum ComposeSheetEvent {
    PickAttachments,
    /// Guards passed: enqueue this draft (the mail crate assigns the outbox ID).
    Send(Box<OutgoingDraft>),
    Discard(String),
    /// Ferris bar asked for an AI draft/rewrite.
    FerrisAsk {
        slot: String,
        note: String,
    },
    /// Ferris bar's Undo was tapped.
    FerrisUndo {
        slot: String,
    },
    /// Ferris bar's Try again was tapped.
    FerrisTryAgain {
        slot: String,
    },
    /// ⌘D or the Dictate button: start/stop dictating.
    DictateRequested,
}

impl gpui::EventEmitter<ComposeSheetEvent> for ComposeSheet {}

actions!(
    ferripost,
    [ComposeSend, ComposeDiscard, ToggleCc, ToggleBcc]
);

/// The full new-message composer sheet.
pub struct ComposeSheet {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    subject_focus: FocusHandle,
    from_picker: Entity<FromAccountPicker>,
    to: Entity<RecipientInput>,
    cc: Entity<RecipientInput>,
    bcc: Entity<RecipientInput>,
    show_cc: bool,
    show_bcc: bool,
    subject: String,
    reply: Option<(String, i64)>,
    ferris_notes: Entity<FerrisNoteStore>,
    ferris_bar: Entity<FerrisBar>,
    dictation: Entity<DictationStrip>,
    editor: Entity<RichEditorView>,
    attachments: AttachmentSlots,
    attachment_rejection: Option<AddRejection>,
    encryption: Entity<EncryptionToggle>,
    signature: Option<SignatureConfig>,
    phase: ComposerPhase,
    send_queue: SendQueueState,
    /// Second send press confirms the attachment/ferris-note warnings.
    confirm_send: bool,
    last_send_blocked: Option<SendBlocker>,
    /// Keeps FerrisBar → ComposeSheet event forwarding alive.
    _ferris_subscription: Option<gpui::Subscription>,
}

impl ComposeSheet {
    pub fn new(env: ComposerEnv, accounts: Vec<AccountSummary>, cx: &mut Context<Self>) -> Self {
        // ⌘↵ sends, ⌘⇧C/⌘⇧B expand the CC/BCC rows (port of the composer
        // shortcuts). The shell may re-scope these bindings when mounting.
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-enter", ComposeSend, Some("Compose")),
            gpui::KeyBinding::new("cmd-shift-c", ToggleCc, Some("Compose")),
            gpui::KeyBinding::new("cmd-shift-b", ToggleBcc, Some("Compose")),
        ]);
        let from_picker = cx.new(|cx| FromAccountPicker::new(env, accounts, cx));
        let to = cx.new(|cx| RecipientInput::new(env, env.label("An", "To"), cx));
        let cc = cx.new(|cx| RecipientInput::new(env, "CC", cx));
        let bcc = cx.new(|cx| RecipientInput::new(env, "BCC", cx));
        let ferris_notes = cx.new(|_| FerrisNoteStore::new());
        let ferris_bar = cx.new(|cx| {
            FerrisBar::new(
                env,
                ferris_notes.clone(),
                NEW_NOTE_SLOT,
                FerrisVariant::New,
                cx,
            )
        });
        let dictation = cx.new(|cx| DictationStrip::new(env, cx));
        let editor = cx.new(|cx| RichEditorView::new(env, cx));
        let encryption =
            cx.new(|cx| EncryptionToggle::new(env, EncryptionToggle::organizational_default(), cx));
        let mut sheet = Self {
            env,
            focus: cx.focus_handle(),
            subject_focus: cx.focus_handle(),
            from_picker,
            to,
            cc,
            bcc,
            show_cc: false,
            show_bcc: false,
            subject: String::new(),
            reply: None,
            ferris_notes,
            ferris_bar,
            dictation,
            editor,
            attachments: AttachmentSlots::new(),
            attachment_rejection: None,
            encryption,
            signature: None,
            phase: ComposerPhase::Idle,
            send_queue: SendQueueState::new(),
            confirm_send: false,
            last_send_blocked: None,
            _ferris_subscription: None,
        };
        sheet.wire_ferris_bar(cx);
        sheet
    }

    /// Forwards the embedded FerrisBar's events as [`ComposeSheetEvent`]s so the
    /// shell can drive the AI draft/dictation flows.
    fn wire_ferris_bar(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        self._ferris_subscription = Some(cx.subscribe(&self.ferris_bar, move |_, _, event, cx| {
            let _ = weak.update(cx, |_, cx| match event {
                FerrisBarEvent::Ask { slot, note } => {
                    cx.emit(ComposeSheetEvent::FerrisAsk {
                        slot: slot.clone(),
                        note: note.clone(),
                    });
                }
                FerrisBarEvent::Undo { slot } => {
                    cx.emit(ComposeSheetEvent::FerrisUndo { slot: slot.clone() });
                }
                FerrisBarEvent::TryAgain { slot } => {
                    cx.emit(ComposeSheetEvent::FerrisTryAgain { slot: slot.clone() });
                }
                FerrisBarEvent::ToMail => {
                    // Focus back to the mail editor.
                }
                FerrisBarEvent::DictateRequested => {
                    cx.emit(ComposeSheetEvent::DictateRequested);
                }
            });
        }));
    }

    /// Toggles the editor's formatting toolbar (the footer `Aa` button).
    pub fn toggle_format_bar(&mut self, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.toggle_format_bar(cx));
    }

    /// Whether the editor's formatting toolbar is visible.
    pub fn is_format_bar_visible(&self, cx: &App) -> bool {
        self.editor.read(cx).is_format_bar_visible()
    }

    pub(crate) fn apply_env(&mut self, env: ComposerEnv, cx: &mut Context<Self>) {
        self.env = env;
        for input in [&self.to, &self.cc, &self.bcc] {
            input.update(cx, |v, cx| {
                v.env = env;
                cx.notify();
            });
        }
        self.from_picker.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        self.editor.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        self.ferris_bar.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        self.dictation.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        self.encryption.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        cx.notify();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn phase(&self) -> ComposerPhase {
        self.phase
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn set_subject(&mut self, subject: &str, cx: &mut Context<Self>) {
        self.subject = subject.to_owned();
        cx.notify();
    }

    pub fn set_phase(&mut self, phase: ComposerPhase, cx: &mut Context<Self>) {
        self.phase = phase;
        cx.notify();
    }

    pub fn set_signature(&mut self, signature: Option<SignatureConfig>, cx: &mut Context<Self>) {
        self.signature = signature;
        cx.notify();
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

    pub fn from_picker(&self) -> Entity<FromAccountPicker> {
        self.from_picker.clone()
    }

    pub fn encryption(&self) -> Entity<EncryptionToggle> {
        self.encryption.clone()
    }

    pub fn recipient_input(&self, field: RecipientField) -> Entity<RecipientInput> {
        match field {
            RecipientField::To => self.to.clone(),
            RecipientField::Cc => self.cc.clone(),
            RecipientField::Bcc => self.bcc.clone(),
        }
    }

    pub fn send_queue(&self) -> &SendQueueState {
        &self.send_queue
    }

    pub fn last_send_blocked(&self) -> Option<SendBlocker> {
        self.last_send_blocked
    }

    pub fn toggle_cc(&mut self, cx: &mut Context<Self>) {
        self.show_cc = !self.show_cc;
        cx.notify();
    }

    pub fn toggle_bcc(&mut self, cx: &mut Context<Self>) {
        self.show_bcc = !self.show_bcc;
        cx.notify();
    }

    pub fn attachments(&self) -> &[OutgoingAttachment] {
        self.attachments.get(NEW_MESSAGE_SLOT)
    }

    /// Adds offered files under the 20-files/18-MiB caps; returns the
    /// rejection reason when some did not fit (never silently dropped).
    pub fn add_attachments(
        &mut self,
        offered: Vec<OutgoingAttachment>,
        cx: &mut Context<Self>,
    ) -> Option<AddRejection> {
        let rejected = self.attachments.add(NEW_MESSAGE_SLOT, offered);
        self.attachment_rejection = rejected;
        cx.notify();
        rejected
    }

    pub fn remove_attachment(&mut self, key: &str, cx: &mut Context<Self>) {
        self.attachments.remove(NEW_MESSAGE_SLOT, key);
        self.attachment_rejection = None;
        cx.notify();
    }

    /// Starts the undo-send countdown for an enqueued mail (the mail crate
    /// assigned `outbox_id` and `send_at`).
    pub fn begin_send(&mut self, pending: PendingSend, now: SystemTime, cx: &mut Context<Self>) {
        self.send_queue.begin(pending, now);
        self.phase = ComposerPhase::Sending;
        cx.notify();
    }

    /// Undo inside the countdown window: cancels the deferred archive and
    /// restores the draft back into this compose view.
    pub fn undo_send(&mut self, now: SystemTime, cx: &mut Context<Self>) -> CancelResult {
        let Some(outbox_id) = self.send_queue.pending().map(|pending| pending.outbox_id) else {
            return CancelResult::Unknown;
        };
        let result = self.send_queue.cancel(outbox_id, now);
        if let CancelResult::Undone(draft) = &result {
            let draft = draft.clone();
            self.restore_draft(&draft, cx);
        }
        cx.notify();
        result
    }

    /// Puts a restored draft back into the compose view (undo / error recovery).
    pub fn restore_draft(&mut self, draft: &RestoredDraft, cx: &mut Context<Self>) {
        if let Some(account) = draft.account_id {
            self.from_picker
                .update(cx, |picker, cx| picker.select(account, cx));
        }
        self.subject = draft.subject.clone();
        self.editor.update(cx, |editor, cx| {
            editor.set_document(RichDocument::from_plain_text(&draft.text_body), cx);
        });
        self.to.update(cx, |input, cx| {
            input.clear_chips(cx);
            for address in &draft.to {
                input.add_chip(address, cx);
            }
        });
        self.cc.update(cx, |input, cx| {
            input.clear_chips(cx);
            for address in &draft.cc {
                input.add_chip(address, cx);
            }
        });
        self.bcc.update(cx, |input, cx| {
            input.clear_chips(cx);
            for address in &draft.bcc {
                input.add_chip(address, cx);
            }
        });
        self.show_cc = !draft.cc.is_empty();
        self.show_bcc = !draft.bcc.is_empty();
        self.phase = ComposerPhase::Ready;
        self.confirm_send = false;
        self.last_send_blocked = None;
        cx.notify();
    }

    /// The send guards + draft construction. On success emits
    /// [`ComposeSheetEvent::Send`]; otherwise records the blocker and shows
    /// the warning. The attachment-mention and unused-note warnings require a
    /// second send press ("send anyway"); the encryption block refuses.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        if self.phase == ComposerPhase::Sending {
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
        if self.encryption.read(cx).blocks_send() {
            self.block(SendBlocker::EncryptionBlocked, cx);
            return;
        }

        let (from_addr, account_id) = self
            .from_picker
            .read(cx)
            .selected_account()
            .map(|account| (account.email.clone(), Some(account.id)))
            .unwrap_or_default();
        let html_raw = self.editor.read(cx).document().to_safe_html();
        let (text_body, html_raw) = build_bodies(&text, &html_raw, self.signature.as_ref());
        // Fail-closed sanitization of the outgoing HTML alternative.
        let html_body = match sanitize_outgoing_html(&html_raw) {
            Ok(html) => html,
            Err(_) => {
                self.block(SendBlocker::SendFailed, cx);
                return;
            }
        };
        let draft = OutgoingDraft {
            account_id,
            from_addr,
            to,
            cc,
            bcc,
            subject: self.subject.clone(),
            text_body,
            html_body,
            attachments: self.attachments().to_vec(),
            planned_security: self.encryption.read(cx).planned_security(),
            encrypt: self.encryption.read(cx).encrypt(),
            thread_key: self.reply.as_ref().map(|(key, _)| key.clone()),
            reply_to_message_id: self.reply.as_ref().map(|(_, id)| *id),
        };
        self.confirm_send = false;
        self.last_send_blocked = None;
        self.phase = ComposerPhase::Sending;
        cx.emit(ComposeSheetEvent::Send(Box::new(draft)));
        cx.notify();
    }

    /// Discards the draft: clears the session slots and emits
    /// [`ComposeSheetEvent::Discard`].
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        let key = self.draft_key().to_owned();
        self.clear_fields(cx);
        cx.emit(ComposeSheetEvent::Discard(key));
    }

    pub(crate) fn draft_key(&self) -> &str {
        self.reply.as_ref().map_or(NEW_MESSAGE_SLOT, |(key, _)| key)
    }

    pub(crate) fn start_draft(
        &mut self,
        draft: RestoredDraft,
        parent: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.clear_fields(cx);
        self.reply = draft.thread_key.clone().zip(parent);
        self.restore_draft(&draft, cx);
    }

    pub(crate) fn finish_undo_window(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.send_queue.pending().is_some_and(|p| p.outbox_id == id) {
            self.send_queue.clear(id);
            if self.phase == ComposerPhase::Sending {
                self.clear_fields(cx);
            }
        }
    }

    fn clear_fields(&mut self, cx: &mut Context<Self>) {
        self.reply = None;
        self.show_cc = false;
        self.show_bcc = false;
        self.attachment_rejection = None;
        self.subject.clear();
        self.editor.update(cx, |editor, cx| {
            editor.set_document(RichDocument::new(), cx)
        });
        for recipients in [&self.to, &self.cc, &self.bcc] {
            recipients.update(cx, |field, cx| {
                field.clear_chips(cx);
                field.set_text("", cx);
            });
        }
        self.encryption.update(cx, |toggle, cx| {
            toggle.set_plan(None, cx);
            let _ = toggle.set_encrypt(None, cx);
        });
        self.ferris_notes
            .update(cx, |store, _| store.clear(NEW_NOTE_SLOT));
        self.attachments.clear(NEW_MESSAGE_SLOT);
        self.phase = ComposerPhase::Idle;
        self.confirm_send = false;
        self.last_send_blocked = None;
        cx.notify();
    }

    pub(crate) fn block(&mut self, blocker: SendBlocker, cx: &mut Context<Self>) {
        if self.phase == ComposerPhase::Sending {
            self.phase = ComposerPhase::Ready;
        }
        self.last_send_blocked = Some(blocker);
        cx.notify();
    }
}

/// Which recipient field to access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecipientField {
    To,
    Cc,
    Bcc,
}

impl gpui::Render for ComposeSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let attachments = self.attachments().to_vec();
        let rejection = self.attachment_rejection;
        let blocked = self.last_send_blocked;
        let show_cc = self.show_cc;
        let show_bcc = self.show_bcc;
        let signature = self.signature.clone();
        div()
            .debug_selector(|| "compose-sheet".into())
            .track_focus(&self.focus)
            .key_context("Compose")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ComposeSend, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &ComposeDiscard, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &ToggleCc, _, cx| this.toggle_cc(cx)))
            .on_action(cx.listener(|this, _: &ToggleBcc, _, cx| this.toggle_bcc(cx)))
            .child(
                div()
                    .debug_selector(|| "compose-head".into())
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.env.label("Neue Nachricht", "New message")),
                    )
                    .child(self.from_picker.clone())
                    .child(self.encryption.clone()),
            )
            .child(self.to.clone())
            .when(show_cc, |el| el.child(self.cc.clone()))
            .when(show_bcc, |el| el.child(self.bcc.clone()))
            .when(!show_cc || !show_bcc, |el| {
                el.child(
                    div()
                        .debug_selector(|| "cc-bcc-expander".into())
                        .flex()
                        .gap_2()
                        .text_sm()
                        .child(
                            div()
                                .debug_selector(|| "toggle-cc".into())
                                .id("toggle-cc")
                                .cursor_pointer()
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.toggle_cc(cx);
                                }))
                                .child("CC"),
                        )
                        .child(
                            div()
                                .debug_selector(|| "toggle-bcc".into())
                                .id("toggle-bcc")
                                .cursor_pointer()
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.toggle_bcc(cx);
                                }))
                                .child("BCC"),
                        ),
                )
            })
            .child(
                div()
                    .debug_selector(|| "compose-subject-row".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(32.))
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::ReplySubjectLabel)),
                    )
                    .child(
                        div()
                            .id("compose-subject")
                            .debug_selector(|| "compose-subject".into())
                            .track_focus(&self.subject_focus)
                            .on_click(
                                cx.listener(|this, _, window, _| window.focus(&this.subject_focus)),
                            )
                            .on_key_down(cx.listener(|this, event, _, cx| {
                                if crate::keyboard::edit_line(&mut this.subject, event) {
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            }))
                            .flex_1()
                            .text_sm()
                            .text_color(rgb(if self.subject.is_empty() {
                                p.text3
                            } else {
                                p.text
                            }))
                            .child(if self.subject.is_empty() {
                                self.env.label("Betreff", "Subject").to_owned()
                            } else {
                                self.subject.clone()
                            }),
                    ),
            )
            .child(self.ferris_bar.clone())
            .child(self.dictation.clone())
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_h(px(120.))
                    .child(self.editor.clone()),
            )
            .when(!attachments.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "compose-attachments".into())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(attachments.iter().enumerate().map(|(index, attachment)| {
                            let key = attachment.key.clone();
                            div()
                                .debug_selector(|| "compose-attachment".into())
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_sm()
                                .child(attachment.filename.clone())
                                .child(
                                    div()
                                        .text_color(rgb(p.text3))
                                        .child(format!("{} B", attachment.size_bytes)),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "attachment-remove".into())
                                        .id(("attachment-remove", index))
                                        .cursor_pointer()
                                        .text_color(rgb(p.text3))
                                        .hover(|el| el.text_color(rgb(p.danger)))
                                        .on_click(cx.listener(
                                            move |this, _: &gpui::ClickEvent, _, cx| {
                                                this.remove_attachment(&key, cx);
                                            },
                                        ))
                                        .child("×"),
                                )
                        })),
                )
            })
            .when_some(rejection, |el, rejection| {
                let blocker = match rejection {
                    AddRejection::TooMany => SendBlocker::AttachmentTooMany,
                    AddRejection::TooLarge => SendBlocker::AttachmentTooLarge,
                };
                el.child(
                    div()
                        .debug_selector(|| "attachment-warning".into())
                        .text_sm()
                        .text_color(rgb(p.warning))
                        .child(warning_text(&self.env, blocker)),
                )
            })
            .when_some(blocked, |el, blocker| {
                el.child(
                    div()
                        .debug_selector(|| "send-warning".into())
                        .text_sm()
                        .text_color(rgb(p.danger))
                        .child(warning_text(&self.env, blocker)),
                )
            })
            .when_some(signature.clone(), |el, signature| {
                el.child(SignatureContent::new(self.env, signature).render_content())
            })
            .child(
                div()
                    .debug_selector(|| "compose-footer".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "compose-send".into())
                            .id("compose-send")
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
                            .child(format!("{} ⌘↵", self.env.t(StringKey::ComposerSendMessage))),
                    )
                    .child(
                        div()
                            .id("compose-attach")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_color(rgb(p.text))
                            .hover(|el| el.bg(rgb(p.pane)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ComposeSheetEvent::PickAttachments)
                            }))
                            .child(self.env.label("Anhängen", "Attach")),
                    )
                    // Aa: toggles the editor's formatting toolbar.
                    .child(
                        div()
                            .debug_selector(|| "compose-format-toggle".into())
                            .id("compose-format-toggle")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text2))
                            .hover(|el| el.bg(rgb(p.pane)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.toggle_format_bar(cx);
                            }))
                            .child("Aa"),
                    )
                    // Dictate ⌘D: start/stop voice dictation.
                    .child(
                        div()
                            .debug_selector(|| "compose-dictate".into())
                            .id("compose-dictate")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.text2))
                            .hover(|el| el.bg(rgb(p.pane)))
                            .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| {
                                cx.emit(ComposeSheetEvent::DictateRequested);
                            }))
                            .child(format!("🎤 {} ⌘D", self.env.t(StringKey::BarDictate))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "compose-discard".into())
                            .id("compose-discard")
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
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

// Tests live in the sibling `compose_sheet_tests` module (see mod.rs) so this
// file stays well under the crate's 800-line limit.
