//! The inline reply/reply-all/forward card.
//!
//! Embedded at the bottom of the message sheet: recipient row computed by
//! [`compute_reply_recipients`], ⌘⇧A toggling Reply vs Reply-All, an editable
//! subject toggle, [`FerrisBar`] (slot `reply:<threadKey>`), [`DictationStrip`],
//! [`RichEditorView`], attachments and Send/Discard with the same guards as
//! the compose sheet. Forward mode prefills subject and quoted body via
//! [`forward_subject`]/[`forward_body`].

use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::ListenerAction as _;
use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::i18n::{StringKey, fmt};
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::attachments::{AttachmentSlots, OfferedFiles, OutgoingAttachment};
use super::dictation_strip::{DictationState, DictationStrip};
use super::encryption_toggle::EncryptionToggle;
use super::ferris_bar::{FerrisBar, FerrisNoteStore, FerrisVariant, reply_note_slot};
use super::outgoing::{
    OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html, warning_text,
};
use super::recipient_input::RecipientInput;
use super::reply_logic::{
    ForwardMessage, ReplyMessage, ReplyRecipients, ReplyScope, compute_reply_recipients,
    forward_body, forward_subject,
};
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_guard::{MailCheck, SendGuard};
use super::send_state::{ComposerPhase, RestoredDraft};
use super::signature_view::SignatureConfig;
use super::{ComposerEnv, parts};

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
    PickAttachments,
    /// Files were dropped or pasted.
    AttachFiles(OfferedFiles),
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
    /// Addresses added by hand in the `+` drawer.
    extra_to: Entity<RecipientInput>,
    extra_cc: Entity<RecipientInput>,
    bcc: Entity<RecipientInput>,
    /// How many people "Reply all" adds to the sender.
    others: usize,
    subject_focus: FocusHandle,
    /// Width of the card after the last layout.
    width: f32,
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
    guard: SendGuard,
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
        let editor = cx.new(|cx| {
            let mut editor = RichEditorView::new(env, cx);
            editor.set_placeholder(env.t(StringKey::ComposerReplyPlaceholder));
            editor
        });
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
            RecipientInput::new(env, cx)
                .fixed()
                .on_chip_removed(track(&removed_chips))
        });
        let cc = cx.new(|cx| {
            RecipientInput::new(env, cx)
                .fixed()
                .on_chip_removed(track(&removed_chips))
        });
        let extra_to = cx.new(|cx| RecipientInput::new(env, cx));
        let extra_cc = cx.new(|cx| RecipientInput::new(env, cx));
        let bcc = cx.new(|cx| RecipientInput::new(env, cx));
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
            extra_to,
            extra_cc,
            bcc,
            others: 0,
            subject_focus: cx.focus_handle(),
            width: 600.,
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
            guard: SendGuard::default(),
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

    /// All address fields, for contact suggestions.
    pub(crate) fn recipient_fields(&self) -> Vec<Entity<RecipientInput>> {
        [
            &self.to,
            &self.cc,
            &self.extra_to,
            &self.extra_cc,
            &self.bcc,
        ]
        .map(Clone::clone)
        .to_vec()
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
        let count = |recipients: &Option<ReplyRecipients>| {
            recipients.as_ref().map_or(0, |r| r.to.len() + r.cc.len())
        };
        let all = compute_reply_recipients(&self.messages, &self.own_emails, ReplyScope::All);
        let sender = compute_reply_recipients(&self.messages, &self.own_emails, ReplyScope::Sender);
        self.others = count(&all).saturating_sub(count(&sender));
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

    /// Leaves the subject field. An empty subject brings the default back.
    fn finish_subject(&mut self, cx: &mut Context<Self>) {
        self.editing_subject = false;
        if self.subject.trim().is_empty() {
            self.reset_subject(cx);
        }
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

    fn remove_attachment(&mut self, key: &str, cx: &mut Context<Self>) {
        let slot = reply_note_slot(&self.thread_key);
        self.attachments.remove(&slot, key);
        cx.notify();
    }

    /// What is in the card now.
    pub(crate) fn snapshot(&self, cx: &App) -> RestoredDraft {
        let document = self.editor.read(cx).document();
        let (to, cc) = self.to_and_cc(cx);
        RestoredDraft {
            account_id: None,
            to,
            cc,
            bcc: self.bcc.read(cx).all_addresses(),
            subject: self.subject.clone(),
            text_body: document.to_plain_text().to_owned(),
            html_body: document.to_safe_html(),
            encrypt: self.encryption.read(cx).encrypt(),
            attachments: self.attachments().to_vec(),
        }
    }

    /// The computed recipients with those added by hand.
    fn to_and_cc(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        let merged = |computed: &Entity<RecipientInput>, extra: &Entity<RecipientInput>| {
            let mut all = computed.read(cx).all_addresses();
            for address in extra.read(cx).all_addresses() {
                if !all.iter().any(|known| known.eq_ignore_ascii_case(&address)) {
                    all.push(address);
                }
            }
            all
        };
        (
            merged(&self.to, &self.extra_to),
            merged(&self.cc, &self.extra_cc),
        )
    }

    /// Puts recipients, subject and files of a stored reply back.
    pub(crate) fn restore(&mut self, draft: &RestoredDraft, cx: &mut Context<Self>) {
        if draft.subject != self.subject {
            self.edit_subject(&draft.subject, cx);
        }
        for (field, addresses) in [
            (&self.to, &draft.to),
            (&self.cc, &draft.cc),
            (&self.bcc, &draft.bcc),
        ] {
            field.update(cx, |field, cx| {
                field.clear_chips(cx);
                for address in addresses {
                    field.add_chip(address, cx);
                }
            });
        }
        let _ = self
            .encryption
            .update(cx, |toggle, cx| toggle.set_encrypt(draft.encrypt, cx));
        self.add_attachments(draft.attachments.clone(), cx);
    }

    /// Checks the reply and hands it over as [`ReplyCardEvent::Send`], or
    /// shows why it stays here.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        if self.phase == ComposerPhase::Sending {
            return;
        }
        let (to, cc) = self.to_and_cc(cx);
        let bcc = self.bcc.read(cx).all_addresses();
        let text = self.editor.read(cx).document().to_plain_text().to_owned();
        let check = MailCheck {
            addressed: !(to.is_empty() && cc.is_empty() && bcc.is_empty()),
            half_typed: self
                .recipient_fields()
                .iter()
                .any(|field| field.read(cx).is_half_typed()),
            busy: self.dictation.read(cx).state() != DictationState::Idle
                || self.ferris_bar.read(cx).is_busy(),
            encryption_blocks: self.encryption.read(cx).blocks_send(),
            subject: &self.subject,
            text: &text,
            has_files: !self.attachments().is_empty(),
            note_unused: self.ferris_bar.read(cx).is_note_unused(cx),
        };
        let now = cx.background_executor().now();
        if let Some(blocker) = self.guard.check(&check, now) {
            self.block(blocker, cx);
            return;
        }
        let typed_html = self.editor.read(cx).document().to_safe_html();
        let (text_body, html_raw) = build_bodies(&text, &typed_html, self.signature.as_ref());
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
            typed_text: text,
            typed_html,
            attachments: self.attachments().to_vec(),
            planned_security,
            encrypt,
            thread_key: Some(self.thread_key.clone()),
            reply_to_message_id: self.recipients.as_ref().map(|r| r.reply_to_message_id),
        };
        self.guard.reset();
        self.last_send_blocked = None;
        self.phase = ComposerPhase::Sending;
        cx.emit(ReplyCardEvent::Send(Box::new(draft)));
        cx.notify();
    }

    /// The shell stores the text once more before it closes the card, so that
    /// it can be brought back.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        cx.emit(ReplyCardEvent::Discard);
    }

    pub(crate) fn set_idle(&mut self, cx: &mut Context<Self>) {
        self.phase = ComposerPhase::Idle;
        cx.notify();
    }

    /// Ends the note for Ferris that belongs to this reply.
    pub(crate) fn forget_note(&self, cx: &mut Context<Self>) {
        let slot = reply_note_slot(&self.thread_key);
        self.ferris_notes.update(cx, |store, _| store.clear(&slot));
    }

    pub(crate) fn block(&mut self, blocker: SendBlocker, cx: &mut Context<Self>) {
        if self.phase == ComposerPhase::Sending {
            self.phase = ComposerPhase::Ready;
        }
        self.last_send_blocked = Some(blocker);
        cx.notify();
    }
}

impl gpui::Render for ReplyComposerCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env;
        let p = env.palette();
        let editor_height = (f32::from(window.viewport_size().height) * 0.24).clamp(140., 420.);
        self.editor
            .update(cx, |editor, _| editor.set_min_height(editor_height));
        let focused = self.editor.read(cx).focus_handle().is_focused(window);
        let has_recipients = !self.recipient_addresses(cx).is_empty();
        let card = cx.entity().downgrade();
        let files = cx.entity().downgrade();
        parts::takes_files(div(), move |offered, _, cx| {
            let _ = files.update(cx, |_, cx| cx.emit(ReplyCardEvent::AttachFiles(offered)));
        })
        .debug_selector(|| "reply-card".into())
        .track_focus(&self.focus)
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .mt(px(14.))
        .text_color(rgb(p.text))
        .on_action(cx.listener(|this, _: &ToggleReplyScope, _, cx| {
            this.toggle_scope(cx);
        }))
        .on_action(cx.listener(|this, _: &ReplySend, _, cx| this.send(cx)))
        .on_action(cx.listener(|this, _: &ReplyDiscard, _, cx| this.discard(cx)))
        .on_action(cx.listener(|this, _: &ToggleSubjectEdit, _, cx| {
            this.toggle_subject_editing(cx);
        }))
        .child(crate::ui_kit::measure_width(move |width, cx| {
            let _ = card.update(cx, |card, cx| {
                if (card.width - width).abs() > 0.5 {
                    card.width = width;
                    cx.notify();
                }
            });
        }))
        .child(self.render_recipients(cx))
        .child(
            div()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(rgb(if focused { p.accent } else { p.border }))
                .when(has_recipients, |el| el.child(self.encryption.clone()))
                .child(self.ferris_bar.clone())
                .child(self.editor.clone())
                .child(self.dictation.clone())
                .children(self.render_notice(cx))
                .when_some(self.signature.as_ref(), |el, signature| {
                    el.child(parts::signature_block(env, signature))
                })
                .when(!self.attachments().is_empty(), |el| {
                    let card = cx.entity();
                    el.child(parts::attachment_list(
                        env,
                        self.attachments(),
                        move |key, _, cx| {
                            card.update(cx, |card, cx| card.remove_attachment(key, cx));
                        },
                    ))
                })
                .child(
                    div()
                        .relative()
                        .child(self.render_actions(cx))
                        .child(parts::drop_area(env)),
                ),
        )
    }
}

impl ReplyComposerCard {
    /// Everyone the reply goes to, without duplicates.
    pub(crate) fn recipient_addresses(&self, cx: &App) -> Vec<String> {
        [
            &self.to,
            &self.extra_to,
            &self.cc,
            &self.extra_cc,
            &self.bcc,
        ]
        .iter()
        .flat_map(|input| input.read(cx).all_addresses())
        .collect()
    }

    fn render_recipients(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env;
        let look = env.look();
        let p = look.palette;
        let label = |text: &'static str| {
            div()
                .flex_none()
                .fs_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(text)
        };
        let small_button = |id: &'static str, tip: StringKey, active: bool, open: bool| {
            div()
                .debug_selector(move || id.into())
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(24.))
                .h(px(22.))
                .px(px(6.))
                .rounded(look.small())
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if active { p.accent } else { p.border }))
                .bg(rgb(if active {
                    p.accent
                } else if open {
                    p.hover
                } else {
                    p.app
                }))
                .text_color(rgb(if active { p.on_accent } else { p.text }))
                .hover(|el| if active { el } else { el.bg(rgb(p.hover)) })
                .fs_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .tooltip(tooltip_for(env.t(tip).to_owned(), None, env.language))
        };
        let extras = [&self.extra_to, &self.extra_cc, &self.bcc]
            .iter()
            .map(|input| input.read(cx).chips().len())
            .sum::<usize>();
        let extra_row = |text: &'static str, input: &Entity<RecipientInput>| {
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .py(px(4.))
                .child(label(text).w(px(34.)).mt(px(3.)))
                .child(div().flex_1().min_w_0().child(input.clone()))
        };
        div()
            .debug_selector(|| "reply-head".into())
            .flex_none()
            .mx(px(2.))
            .mb(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(label(env.t(StringKey::ReplyScopeLabel)))
                    .child(div().flex_1().min_w_0().child(self.to.clone()))
                    .when(self.removed_count() > 0, |el| {
                        el.child(
                            small_button(
                                "reply-restore-removed",
                                StringKey::ReplyRestoreRecipients,
                                false,
                                false,
                            )
                            .on_click(cx.listener(
                                |this, _: &gpui::ClickEvent, _, cx| {
                                    while this.restore_last_removed(cx) {}
                                },
                            ))
                            .child("↺"),
                        )
                    })
                    .when(self.others > 0 && self.mode != ReplyMode::Forward, |el| {
                        el.child(self.render_scope_toggle(cx))
                    })
                    .child(
                        small_button(
                            "reply-extras-toggle",
                            StringKey::ReplyExtraAria,
                            extras > 0,
                            self.show_extras,
                        )
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                            this.toggle_extras(cx);
                            if this.show_extras {
                                window.focus(&this.extra_to.read(cx).focus_handle());
                            }
                        }))
                        .child(if extras > 0 {
                            format!("+{extras}")
                        } else {
                            "+".to_owned()
                        }),
                    ),
            )
            .when(!self.cc.read(cx).chips().is_empty(), |el| {
                el.child(
                    div()
                        .mt(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(label("CC").text_color(rgb(p.accent)))
                        .child(div().flex_1().min_w_0().child(self.cc.clone())),
                )
            })
            .child(self.render_subject(cx))
            .when(self.show_extras, |el| {
                el.child(
                    div()
                        .mt(px(6.))
                        .child(extra_row(env.t(StringKey::ReplyExtraTo), &self.extra_to))
                        .child(extra_row(env.t(StringKey::ComposeCc), &self.extra_cc))
                        .child(extra_row(env.t(StringKey::ComposeBcc), &self.bcc)),
                )
            })
    }

    /// The switch between the sender only and everyone.
    fn render_scope_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let all = self.mode == ReplyMode::ReplyAll;
        div()
            .debug_selector(|| "reply-scope-toggle".into())
            .id("reply-scope-toggle")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(24.))
            .cursor_pointer()
            .fs_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(if all { p.text } else { p.text2 }))
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.toggle_scope(cx);
            }))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(self.env.t(StringKey::ReplyAllToggle))
                    .child(
                        div()
                            .text_color(rgb(if all { p.accent } else { p.text3 }))
                            .child(format!("+{}", self.others)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(26.))
                    .h(px(14.))
                    .p(px(1.))
                    .flex()
                    .items_center()
                    .rounded(look.control())
                    .border(px(1.5))
                    .border_color(rgb(if all { p.accent } else { p.border_strong }))
                    .bg(rgb(if all { p.accent } else { p.content }))
                    .when(all, |el| el.justify_end())
                    .child(div().size(px(8.)).rounded(look.control()).bg(rgb(if all {
                        p.app
                    } else {
                        p.text
                    }))),
            )
            .when(self.width >= 440., |el| {
                el.child(look.kbd("⌘⇧A").border_color(rgb(p.border)))
            })
    }

    /// The subject line: a text that turns into a field when clicked.
    fn render_subject(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let editing = self.editing_subject;
        div()
            .debug_selector(|| "reply-subject".into())
            .mt(px(5.))
            .flex()
            .items_center()
            .gap(px(10.))
            .fs_sm()
            .child(
                div()
                    .flex_none()
                    .fs_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ReplySubjectLabel)),
            )
            .child(
                div()
                    .debug_selector(|| "reply-subject-toggle".into())
                    .id("reply-subject-toggle")
                    .flex_1()
                    .min_w_0()
                    .cursor_text()
                    .text_color(rgb(if editing || self.subject_edited {
                        p.text
                    } else {
                        p.text2
                    }))
                    .map(|el| {
                        if editing {
                            el.border_b_1()
                                .border_color(rgb(p.accent))
                                .on_key_down(cx.listener(
                                    |this, event: &gpui::KeyDownEvent, window, cx| {
                                        let key = event.keystroke.key.as_str();
                                        if matches!(key, "enter" | "escape") {
                                            this.finish_subject(cx);
                                            window.focus(&this.editor.read(cx).focus_handle());
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
                                .child(TextField::bound(
                                    &self.subject_focus,
                                    &self.subject,
                                    p,
                                    cx,
                                    |card, text, cx| card.edit_subject(text, cx),
                                ))
                        } else {
                            el.min_w_0()
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                    this.toggle_subject_editing(cx);
                                    window.focus(&this.subject_focus);
                                }))
                                .tooltip(tooltip_for(
                                    self.env.t(StringKey::ReplySubjectEdit).to_owned(),
                                    None,
                                    self.env.language,
                                ))
                                .child(one_line(self.subject.clone()))
                        }
                    }),
            )
    }

    fn render_notice(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let env = self.env;
        let blocker = self.last_send_blocked?;
        Some(
            parts::notice_row(env, true)
                .debug_selector(|| "send-warning".into())
                .child(div().flex_1().child(warning_text(&env, blocker)))
                .when(blocker.is_question(), |el| {
                    el.child(parts::notice_action(
                        env,
                        "send-anyway",
                        env.t(StringKey::ComposeSendAnyway),
                        cx.listener_action(|card, cx| {
                            card.guard.confirm();
                            card.send(cx);
                        }),
                    ))
                })
                .child(parts::notice_action(
                    env,
                    "send-warning-dismiss",
                    env.t(StringKey::ComposerDismiss),
                    cx.listener_action(|card, _| {
                        card.last_send_blocked = None;
                        card.guard.reset();
                    }),
                ))
                .into_any_element(),
        )
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env;
        let recipients = self.recipient_addresses(cx).len();
        let has_text = !self
            .editor
            .read(cx)
            .document()
            .to_plain_text()
            .trim()
            .is_empty();
        let sending = self.phase == ComposerPhase::Sending;
        let dictation = self.dictation.read(cx).state();
        let send_label = if sending {
            env.t(StringKey::ComposerSending).into()
        } else if self.mode == ReplyMode::ReplyAll && recipients > 1 {
            let count = recipients.to_string();
            fmt(env.language, StringKey::SendToN, &[("n", count.as_str())]).into()
        } else {
            env.t(StringKey::ComposerSendReply).into()
        };
        let card = cx.entity();
        parts::ActionRow {
            env,
            prefix: "reply",
            send_label,
            can_send: recipients > 0 && (has_text || !self.attachments().is_empty()),
            listening: dictation == DictationState::Listening,
            busy: sending
                || dictation == DictationState::Transcribing
                || self.ferris_bar.read(cx).is_busy(),
            attach: true,
            format_open: self.editor.read(cx).is_format_bar_visible(),
            note: None,
            leave: Some(env.t(if has_text || !self.attachments().is_empty() {
                StringKey::ComposerDiscard
            } else {
                StringKey::ComposerClose
            })),
            width: self.width,
        }
        .render(move |action, _, cx| {
            card.update(cx, |card, cx| match action {
                parts::ComposerAction::Send => card.send(cx),
                parts::ComposerAction::Dictate => cx.emit(ReplyCardEvent::DictateRequested),
                parts::ComposerAction::Attach => cx.emit(ReplyCardEvent::PickAttachments),
                parts::ComposerAction::Format => card
                    .editor
                    .update(cx, |editor, cx| editor.toggle_format_bar(cx)),
                parts::ComposerAction::Leave => card.discard(cx),
            });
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
