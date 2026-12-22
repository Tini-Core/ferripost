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

use crate::type_scale::TypeScale as _;
use std::time::SystemTime;

use ferripost_core::i18n::{StringKey, fmt};
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::attachments::{AddRejection, AttachmentSlots, NEW_MESSAGE_SLOT, OutgoingAttachment};
use super::dictation_strip::{DictationState, DictationStrip};
use super::encryption_toggle::EncryptionToggle;
use super::ferris_bar::{FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant, NEW_NOTE_SLOT};
use super::from_picker::{AccountSummary, FROM_AUTOPILOT_NOTE_MS, FromAccountPicker};
use super::outgoing::{
    OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html, warning_text,
};
use super::parts;
use super::recipient_input::RecipientInput;
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_state::{
    CancelResult, ComposerPhase, PendingSend, RestoredDraft, SendQueueState, mentions_attachment,
};
use super::signature_view::SignatureConfig;
use crate::text_edit::TextField;
use crate::ui_kit::ListenerAction as _;

/// Events the sheet emits to its parent.
#[derive(Clone, Debug)]
pub enum ComposeSheetEvent {
    PickAttachments,
    /// Guards passed: enqueue this draft (the mail crate assigns the outbox ID).
    Send(Box<OutgoingDraft>),
    Discard(String),
    Ferris(FerrisBarEvent),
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
    /// Why the sender changed by itself, for a few seconds.
    auto_note: Option<String>,
    _auto_note_task: Option<gpui::Task<()>>,
    /// Width of the sheet after the last layout.
    width: f32,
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
        let to =
            cx.new(|cx| RecipientInput::new(env, cx).placeholder(env.t(StringKey::ComposeToPh)));
        let cc = cx.new(|cx| RecipientInput::new(env, cx));
        let bcc = cx.new(|cx| RecipientInput::new(env, cx));
        let ferris_notes = FerrisNoteStore::shared(cx);
        let editor = cx.new(|cx| {
            let mut editor = RichEditorView::new(env, cx);
            editor.set_placeholder(env.t(StringKey::ComposerNewPlaceholder));
            editor
        });
        let ferris_bar = cx.new(|cx| {
            FerrisBar::new(
                env,
                ferris_notes.clone(),
                NEW_NOTE_SLOT,
                FerrisVariant::New,
                editor.clone(),
                cx,
            )
        });
        let dictation = cx.new(|cx| DictationStrip::new(env, cx));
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
            auto_note: None,
            _auto_note_task: None,
            width: 600.,
            _ferris_subscription: None,
        };
        sheet.wire_ferris_bar(cx);
        sheet
    }

    /// Forwards the embedded FerrisBar's events as [`ComposeSheetEvent::Ferris`] so the
    /// shell can drive the AI draft/dictation flows.
    fn wire_ferris_bar(&mut self, cx: &mut Context<Self>) {
        self._ferris_subscription = Some(cx.subscribe(&self.ferris_bar, |_, _, event, cx| {
            cx.emit(ComposeSheetEvent::Ferris(event.clone()));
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
            v.set_placeholder(env.t(StringKey::ComposerNewPlaceholder));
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

    /// The addresses in the To field.
    pub fn to_addresses(&self, cx: &App) -> Vec<String> {
        self.to.read(cx).all_addresses()
    }

    /// Everyone the mail goes to.
    pub(crate) fn recipient_addresses(&self, cx: &App) -> Vec<String> {
        [&self.to, &self.cc, &self.bcc]
            .iter()
            .flat_map(|input| input.read(cx).all_addresses())
            .collect()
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
            editor.set_document(
                RichDocument::from_draft(&draft.text_body, &draft.html_body),
                cx,
            );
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
        self.from_picker
            .update(cx, |picker, _| picker.forget_manual_choice());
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let env = self.env;
        let has_recipients = !self.recipient_addresses(cx).is_empty();
        let editor_height = (f32::from(window.viewport_size().height) * 0.38).clamp(280., 560.);
        self.editor
            .update(cx, |editor, _| editor.set_min_height(editor_height));
        let sheet = cx.entity().downgrade();
        let focused = self.editor.read(cx).focus_handle().is_focused(window);
        div()
            .debug_selector(|| "compose-sheet".into())
            .id("compose-sheet")
            .track_focus(&self.focus)
            .key_context("Compose")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ComposeSend, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &ComposeDiscard, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &ToggleCc, window, cx| {
                this.show_cc = true;
                window.focus(&this.cc.read(cx).focus_handle());
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleBcc, window, cx| {
                this.show_bcc = true;
                window.focus(&this.bcc.read(cx).focus_handle());
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .min_h_full()
                    .flex()
                    .flex_col()
                    .px(px(if self.width < 480. { 28. } else { 48. }))
                    .pt(px(40.))
                    .pb(px(40.))
                    .child(crate::ui_kit::measure_width(move |width, cx| {
                        let _ = sheet.update(cx, |sheet, cx| {
                            if (sheet.width - width).abs() > 0.5 {
                                sheet.width = width;
                                cx.notify();
                            }
                        });
                    }))
                    .child(self.render_head())
                    .when_some(self.auto_note.clone(), |el, note| {
                        el.child(
                            div()
                                .debug_selector(|| "from-autopilot-note".into())
                                .mt(px(10.))
                                .fs_xs()
                                .text_color(rgb(p.accent))
                                .child(note),
                        )
                    })
                    .child(self.render_fields(cx))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .border_b_1()
                            .border_color(rgb(if focused { p.accent } else { p.border }))
                            .when(has_recipients, |el| el.child(self.encryption.clone()))
                            .child(self.ferris_bar.clone())
                            .child(self.editor.clone())
                            .child(self.dictation.clone())
                            .children(self.render_notices(cx))
                            .when_some(self.signature.as_ref(), |el, signature| {
                                el.child(parts::signature_block(env, signature))
                            })
                            .when(!self.attachments().is_empty(), |el| {
                                let sheet = cx.entity();
                                el.child(parts::attachment_list(
                                    env,
                                    self.attachments(),
                                    move |key, _, cx| {
                                        sheet.update(cx, |sheet, cx| {
                                            sheet.remove_attachment(key, cx);
                                        });
                                    },
                                ))
                            })
                            .child(self.render_actions(cx)),
                    ),
            )
    }
}

impl ComposeSheet {
    fn render_head(&self) -> impl IntoElement {
        let p = self.env.palette();
        div()
            .debug_selector(|| "compose-head".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(8.))
            .child(
                div()
                    .flex_none()
                    .fs_xl()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(self.env.t(StringKey::ComposeHead)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .fs_sm()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ComposeSub)),
            )
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::ComposeFrom)),
                    )
                    .child(self.from_picker.clone()),
            )
    }

    /// To, CC, BCC and subject, each on its own ruled line.
    fn render_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let label = |key: StringKey| {
            div()
                .flex_none()
                .w(px(52.))
                .pt(px(4.))
                .fs_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(self.env.t(key))
        };
        let row = || {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .py(px(8.))
                .border_b_1()
                .border_color(rgb(p.border))
        };
        let quiet = |id: &'static str, label: &'static str| {
            div()
                .debug_selector(move || id.into())
                .id(id)
                .flex_none()
                .px(px(3.))
                .py(px(4.))
                .cursor_pointer()
                .fs_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .hover(|el| el.text_color(rgb(p.accent)))
                .child(label)
        };
        let empty = |input: &Entity<RecipientInput>| {
            let input = input.read(cx);
            input.chips().is_empty() && input.text().is_empty()
        };
        let (no_cc, no_bcc) = (empty(&self.cc), empty(&self.bcc));
        let (cc_open, bcc_open) = (self.show_cc || !no_cc, self.show_bcc || !no_bcc);
        div()
            .mt(px(16.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(
                row()
                    .child(label(StringKey::ComposeTo))
                    .child(div().flex_1().min_w_0().child(self.to.clone()))
                    .when(!cc_open, |el| {
                        el.child(quiet("toggle-cc", "+ CC").on_click(cx.listener(
                            |this, _: &gpui::ClickEvent, window, cx| {
                                this.toggle_cc(cx);
                                window.focus(&this.cc.read(cx).focus_handle());
                            },
                        )))
                    })
                    .when(!bcc_open, |el| {
                        el.child(quiet("toggle-bcc", "+ BCC").on_click(cx.listener(
                            |this, _: &gpui::ClickEvent, window, cx| {
                                this.toggle_bcc(cx);
                                window.focus(&this.bcc.read(cx).focus_handle());
                            },
                        )))
                    }),
            )
            .when(cc_open, |el| {
                el.child(
                    row()
                        .child(label(StringKey::ComposeCc))
                        .child(div().flex_1().min_w_0().child(self.cc.clone()))
                        .when(no_cc, |el| {
                            el.child(quiet("hide-cc", "×").on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.toggle_cc(cx)),
                            ))
                        }),
                )
            })
            .when(bcc_open, |el| {
                el.child(
                    row()
                        .child(label(StringKey::ComposeBcc))
                        .child(div().flex_1().min_w_0().child(self.bcc.clone()))
                        .when(no_bcc, |el| {
                            el.child(quiet("hide-bcc", "×").on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.toggle_bcc(cx)
                                }),
                            ))
                        }),
                )
            })
            .child(
                row()
                    .debug_selector(|| "compose-subject-row".into())
                    .py(px(10.))
                    .child(label(StringKey::ComposeSubject))
                    .child(
                        div()
                            .id("compose-subject")
                            .debug_selector(|| "compose-subject".into())
                            .flex_1()
                            .min_w_0()
                            .fs_base()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(
                                TextField::bound(
                                    &self.subject_focus,
                                    &self.subject,
                                    p,
                                    cx,
                                    |sheet, text, cx| {
                                        sheet.subject = text.to_owned();
                                        cx.notify();
                                    },
                                )
                                .placeholder(self.env.t(StringKey::ComposeSubjectPh)),
                            ),
                    ),
            )
    }

    /// Rejected files and send warnings, with a way out of each.
    fn render_notices(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let env = self.env;
        let rejected = self.attachment_rejection.map(|rejection| match rejection {
            AddRejection::TooMany => SendBlocker::AttachmentTooMany,
            AddRejection::TooLarge => SendBlocker::AttachmentTooLarge,
        });
        let mut rows = Vec::new();
        if let Some(blocker) = rejected {
            rows.push(
                parts::notice_row(env, true)
                    .debug_selector(|| "attachment-warning".into())
                    .child(div().flex_1().child(warning_text(&env, blocker)))
                    .child(parts::notice_action(
                        env,
                        "attachment-warning-dismiss",
                        env.t(StringKey::ComposerDismiss),
                        cx.listener_action(|sheet, _| sheet.attachment_rejection = None),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(blocker) = self.last_send_blocked {
            rows.push(
                parts::notice_row(env, true)
                    .debug_selector(|| "send-warning".into())
                    .child(div().flex_1().child(warning_text(&env, blocker)))
                    .when(self.confirm_send, |el| {
                        el.child(parts::notice_action(
                            env,
                            "send-anyway",
                            env.t(StringKey::ComposeSendAnyway),
                            cx.listener_action(|sheet, cx| sheet.send(cx)),
                        ))
                    })
                    .child(parts::notice_action(
                        env,
                        "send-warning-dismiss",
                        env.t(StringKey::ComposerDismiss),
                        cx.listener_action(|sheet, _| {
                            sheet.last_send_blocked = None;
                            sheet.confirm_send = false;
                        }),
                    ))
                    .into_any_element(),
            );
        }
        rows
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env;
        let to = self.to.read(cx);
        let addressed = !to.all_addresses().is_empty();
        let half_typed = !addressed && !to.text().trim().is_empty();
        let written = !self
            .editor
            .read(cx)
            .document()
            .to_plain_text()
            .trim()
            .is_empty();
        let sending = self.phase == ComposerPhase::Sending;
        let dictation = self.dictation.read(cx).state();
        let sheet = cx.entity();
        parts::ActionRow {
            env,
            prefix: "compose",
            send_label: env
                .t(if sending {
                    StringKey::ComposerSending
                } else {
                    StringKey::ComposerSendMessage
                })
                .into(),
            can_send: addressed && (written || !self.attachments().is_empty()),
            listening: dictation == DictationState::Listening,
            busy: sending
                || dictation == DictationState::Transcribing
                || self.ferris_bar.read(cx).is_busy(),
            attach: true,
            format_open: self.is_format_bar_visible(cx),
            note: if half_typed {
                Some(env.t(StringKey::ComposeCheckAddress))
            } else if self.subject.trim().is_empty() {
                Some(env.t(StringKey::ComposeNoSubject))
            } else {
                None
            },
            leave: (written || !self.attachments().is_empty())
                .then(|| env.t(StringKey::ComposerDiscard)),
            width: self.width - 96.,
        }
        .render(move |action, _, cx| {
            sheet.update(cx, |sheet, cx| match action {
                parts::ComposerAction::Send => sheet.send(cx),
                parts::ComposerAction::Dictate => cx.emit(ComposeSheetEvent::DictateRequested),
                parts::ComposerAction::Attach => cx.emit(ComposeSheetEvent::PickAttachments),
                parts::ComposerAction::Format => sheet.toggle_format_bar(cx),
                parts::ComposerAction::Leave => sheet.discard(cx),
            });
        })
    }

    /// Switches the sender to the account that last wrote to `address`,
    /// unless the sender was chosen by hand. Returns whether it switched.
    pub(crate) fn auto_switch_sender(
        &mut self,
        account: Option<i64>,
        address: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let switched = self
            .from_picker
            .update(cx, |picker, cx| picker.apply_autopilot(account, cx));
        if switched {
            let picker = self.from_picker.read(cx);
            let name = picker.selected_account().map(|a| a.name.clone());
            self.auto_note = Some(fmt(
                self.env.language,
                StringKey::ComposeAutoSwitched,
                &[
                    ("name", name.unwrap_or_default().as_str()),
                    ("addr", address),
                ],
            ));
            self._auto_note_task = Some(cx.spawn(async move |sheet, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(FROM_AUTOPILOT_NOTE_MS))
                    .await;
                let _ = sheet.update(cx, |sheet, cx| {
                    sheet.auto_note = None;
                    cx.notify();
                });
            }));
            cx.notify();
        }
        switched
    }
}

// Tests live in the sibling `compose_sheet_tests` module (see mod.rs) so this
// file stays well under the crate's 800-line limit.
