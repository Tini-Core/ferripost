//! What the new-mail sheet and the reply card have in common: the text with
//! its tools, files, encryption and signature, the stored draft, and the only
//! way from the Send key to a finished mail.
//!
//! A view adds who the mail goes to ([`Composer::envelope`]) and its own head.
//! Everything that decides whether a mail may go out belongs here, so that it
//! holds for every mail.

use std::cell::Cell;
use std::rc::Rc;

use ferripost_core::UnusualRecipient;
use ferripost_core::i18n::StringKey;
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle,
    IntoElement as _, ParentElement as _, SharedString, Styled as _, Subscription, Window, div,
    prelude::*, px, rgb,
};

use super::attachments::{AddRejection, OfferedFiles, OutgoingAttachment, fit_attachments};
use super::dictation_strip::{DictationState, DictationStrip};
use super::encryption_toggle::EncryptionToggle;
use super::ferris_bar::{FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant};
use super::outgoing::{
    OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html, warning_text,
};
use super::recipient_input::RecipientInput;
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_guard::{MailCheck, SendGuard};
use super::send_state::{ComposerPhase, RestoredDraft};
use super::signature_view::{Signature, SignatureView};
use super::templates::{NameLookup, Templates as _};
use super::{ComposerEnv, parts};
use crate::ui_kit::ListenerAction as _;

/// What a composer asks of the window around it.
#[derive(Clone, Debug)]
pub enum ComposerEvent {
    PickAttachments,
    /// Files were dropped or pasted.
    AttachFiles(OfferedFiles),
    /// The checks passed: this mail goes to the outbox.
    Send(Box<OutgoingDraft>),
    /// The checks passed: ask when this mail goes out.
    AskSendTime,
    Discard,
    Ferris(FerrisBarEvent),
    /// ⌘D or the Dictate button: start or stop dictating.
    DictateRequested,
    /// The Templates button: choose a text to insert.
    PickTemplate,
}

/// Who a mail comes from and goes to, and what it answers.
#[derive(Clone, Default)]
pub struct Envelope {
    /// `None` when the thread decides.
    pub account_id: Option<i64>,
    pub from_addr: String,
    /// The address the mail was written as, when `from_addr` took its place
    /// without the user choosing it.
    pub written_as: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    /// An address field holds text that is no address.
    pub half_typed: bool,
    pub thread_key: Option<String>,
    pub reply_to_message_id: Option<i64>,
}

/// Looks for recipients the mail is probably not meant for. The second list
/// holds everybody in the conversation that is answered or forwarded.
pub(crate) type RecipientCheck = Rc<dyn Fn(&Envelope, Vec<String>) -> Vec<UnusualRecipient>>;

/// The shared state of a composer.
pub struct MailCore {
    pub(super) env: ComposerEnv,
    pub(super) subject: String,
    pub(super) editor: Entity<RichEditorView>,
    pub(super) dictation: Entity<DictationStrip>,
    pub(super) phase: ComposerPhase,
    placeholder: StringKey,
    /// Where the note for Ferris about this mail is kept.
    note_slot: String,
    ferris_notes: Entity<FerrisNoteStore>,
    ferris_bar: Entity<FerrisBar>,
    encryption: Entity<EncryptionToggle>,
    attachments: Vec<OutgoingAttachment>,
    attachment_rejection: Option<AddRejection>,
    signature: Option<SignatureView>,
    guard: SendGuard,
    /// Needs the mails of the user, which the window has.
    recipient_check: Option<RecipientCheck>,
    /// Needs the mails and address books of the user.
    pub(super) name_of: Option<NameLookup>,
    pub(super) last_send_blocked: Option<SendBlocker>,
    /// The reason was not on the screen yet. A second press must not answer a
    /// question that nobody could see.
    show_notice: Rc<Cell<bool>>,
    /// The open question belongs to a mail that is to go out later.
    asked_for_later: bool,
    _ferris_events: Subscription,
}

impl MailCore {
    pub(super) fn new<C: Composer>(
        env: ComposerEnv,
        note_slot: String,
        variant: FerrisVariant,
        placeholder: StringKey,
        cx: &mut Context<C>,
    ) -> Self {
        let ferris_notes = FerrisNoteStore::shared(cx);
        let editor = cx.new(|cx| {
            let mut editor = RichEditorView::new(env, cx);
            editor.set_placeholder(env.t(placeholder));
            editor
        });
        let ferris_bar = cx.new(|cx| {
            FerrisBar::new(
                env,
                ferris_notes.clone(),
                &note_slot,
                variant,
                editor.clone(),
                cx,
            )
        });
        let ferris_events = cx.subscribe(&ferris_bar, |_, _, event: &FerrisBarEvent, cx| {
            cx.emit(ComposerEvent::Ferris(event.clone()));
        });
        Self {
            env,
            subject: String::new(),
            editor,
            dictation: cx.new(|cx| DictationStrip::new(env, cx)),
            phase: ComposerPhase::Idle,
            placeholder,
            note_slot,
            ferris_notes,
            ferris_bar,
            encryption: cx.new(|cx| {
                EncryptionToggle::new(env, EncryptionToggle::organizational_default(), cx)
            }),
            attachments: Vec::new(),
            attachment_rejection: None,
            signature: None,
            guard: SendGuard::default(),
            recipient_check: None,
            name_of: None,
            last_send_blocked: None,
            show_notice: Rc::default(),
            asked_for_later: false,
            _ferris_events: ferris_events,
        }
    }

    pub(super) fn apply_env(&mut self, env: ComposerEnv, cx: &mut App) {
        self.env = env;
        let placeholder = env.t(self.placeholder);
        self.editor.update(cx, |editor, cx| {
            editor.set_placeholder(placeholder);
            editor.env = env;
            cx.notify();
        });
        self.ferris_bar.update(cx, |bar, cx| {
            bar.env = env;
            cx.notify();
        });
        self.dictation.update(cx, |strip, cx| {
            strip.env = env;
            cx.notify();
        });
        self.encryption.update(cx, |toggle, cx| {
            toggle.env = env;
            cx.notify();
        });
    }

    /// Whether there is text or a file.
    pub(super) fn has_content(&self, cx: &App) -> bool {
        let text = self.editor.read(cx).document().to_plain_text();
        !(text.trim().is_empty() && self.attachments.is_empty())
    }

    /// Puts text, encryption choice and files of a stored draft back.
    /// Subject and recipients belong to the view.
    pub(super) fn restore(&mut self, draft: &RestoredDraft, cx: &mut App) {
        self.restore_text(draft, cx);
        let _ = self
            .encryption
            .update(cx, |toggle, cx| toggle.set_encrypt(draft.encrypt, cx));
        self.attachments = draft.attachments.clone();
        self.ask_again();
    }

    pub(super) fn restore_text(&self, draft: &RestoredDraft, cx: &mut App) {
        let text = RichDocument::from_draft(&draft.text_body, &draft.html_body);
        self.editor
            .update(cx, |editor, cx| editor.set_document(text, cx));
    }

    /// Empties everything for the next mail.
    pub(super) fn clear(&mut self, cx: &mut App) {
        self.subject.clear();
        self.editor.update(cx, |editor, cx| {
            editor.set_document(RichDocument::new(), cx);
        });
        self.encryption.update(cx, |toggle, cx| {
            toggle.set_plan(None, cx);
            let _ = toggle.set_encrypt(None, cx);
        });
        self.forget_note(cx);
        self.attachments.clear();
        self.attachment_rejection = None;
        self.phase = ComposerPhase::Idle;
        self.ask_again();
    }

    fn forget_note(&self, cx: &mut App) {
        self.ferris_notes
            .update(cx, |store, _| store.clear(&self.note_slot));
    }

    /// Forgets the answers to earlier questions about this mail.
    fn ask_again(&mut self) {
        self.guard.reset();
        self.last_send_blocked = None;
        self.asked_for_later = false;
    }

    /// Checks the mail and builds it, or says why it stays here.
    fn prepare(
        &mut self,
        envelope: Envelope,
        conversation: Vec<String>,
        cx: &App,
    ) -> Result<OutgoingDraft, SendBlocker> {
        let recipient_check = self.recipient_check.as_ref();
        let unusual = recipient_check.map_or_else(Vec::new, |find| find(&envelope, conversation));
        let document = self.editor.read(cx).document();
        let typed_text = document.to_plain_text().to_owned();
        let gaps = self.gap_labels(envelope.reply_to_message_id.is_none(), cx);
        let check = MailCheck {
            addressed: !(envelope.to.is_empty()
                && envelope.cc.is_empty()
                && envelope.bcc.is_empty()),
            half_typed: envelope.half_typed,
            busy: self.dictation.read(cx).state() != DictationState::Idle
                || self.ferris_bar.read(cx).is_busy(),
            encryption_blocks: self.encryption.read(cx).blocks_send(),
            subject: &self.subject,
            text: &typed_text,
            has_files: !self.attachments.is_empty(),
            note_unused: self.ferris_bar.read(cx).is_note_unused(cx),
            unusual: &unusual,
            other_sender: envelope
                .written_as
                .as_ref()
                .map(|_| envelope.from_addr.as_str()),
            gaps: &gaps,
        };
        let now = cx.background_executor().now();
        if let Some(blocker) = self.guard.check(&check, now) {
            return Err(blocker);
        }
        let typed_html = document.to_safe_html();
        let (text_body, html) = build_bodies(
            &typed_text,
            &typed_html,
            self.signature.as_ref().map(SignatureView::signature),
        );
        // Without a clean HTML version the mail does not go out.
        let html_body = sanitize_outgoing_html(&html).map_err(|_| SendBlocker::SendFailed)?;
        let encryption = self.encryption.read(cx);
        Ok(OutgoingDraft {
            account_id: envelope.account_id,
            from_addr: envelope.from_addr,
            to: envelope.to,
            cc: envelope.cc,
            bcc: envelope.bcc,
            subject: self.subject.clone(),
            text_body,
            html_body,
            typed_text,
            typed_html,
            attachments: self.attachments.clone(),
            planned_security: encryption.planned_security(),
            encrypt: encryption.encrypt(),
            thread_key: envelope.thread_key,
            reply_to_message_id: envelope.reply_to_message_id,
            send_at: None,
        })
    }
}

/// How the action row differs between the composers.
pub(super) struct Actions {
    /// Prefix of the element ids, such as `reply`.
    pub(super) prefix: &'static str,
    pub(super) send_label: SharedString,
    pub(super) addressed: bool,
    /// A hint next to the tools, such as "No subject".
    pub(super) note: Option<StringKey>,
    /// The label of the quiet button at the end.
    pub(super) leave: Option<StringKey>,
    pub(super) width: f32,
}

/// A view in which a mail is written.
pub trait Composer: EventEmitter<ComposerEvent> + Sized + 'static {
    fn core(&self) -> &MailCore;
    fn core_mut(&mut self) -> &mut MailCore;
    fn envelope(&self, cx: &App) -> Envelope;
    /// Everybody in the conversation that is answered or forwarded.
    fn conversation(&self, cx: &App) -> Vec<String>;
    fn address_fields(&self) -> Vec<Entity<RecipientInput>>;
    fn focus_handle(&self) -> FocusHandle;

    /// The subject, where the user writes it. A reply keeps the one of the
    /// conversation.
    fn subject_field(&self) -> Option<FocusHandle> {
        None
    }

    fn subject(&self) -> &str {
        &self.core().subject
    }

    fn phase(&self) -> ComposerPhase {
        self.core().phase
    }

    fn set_phase(&mut self, phase: ComposerPhase, cx: &mut Context<Self>) {
        self.core_mut().phase = phase;
        cx.notify();
    }

    fn last_send_blocked(&self) -> Option<SendBlocker> {
        self.core().last_send_blocked.clone()
    }

    fn check_recipients_with(&mut self, check: RecipientCheck) {
        self.core_mut().recipient_check = Some(check);
    }

    /// Corrects the address the question is about, or takes these people out.
    /// Nothing is sent by that.
    fn fix_recipients(&mut self, found: &UnusualRecipient, cx: &mut Context<Self>) {
        let new = match found {
            UnusualRecipient::LooksLike { known, .. } => Some(known.as_str()),
            _ => None,
        };
        for field in self.address_fields() {
            field.update(cx, |field, cx| {
                for address in found.addresses() {
                    field.replace_address(address, new, cx);
                }
            });
        }
        self.core_mut().last_send_blocked = None;
        cx.notify();
    }

    fn editor(&self) -> Entity<RichEditorView> {
        self.core().editor.clone()
    }

    fn ferris_bar(&self) -> Entity<FerrisBar> {
        self.core().ferris_bar.clone()
    }

    fn dictation(&self) -> Entity<DictationStrip> {
        self.core().dictation.clone()
    }

    fn encryption(&self) -> Entity<EncryptionToggle> {
        self.core().encryption.clone()
    }

    fn set_signature(&mut self, signature: Option<Signature>, cx: &mut Context<Self>) {
        let env = self.core().env;
        self.core_mut().signature = signature
            .filter(|signature| !signature.is_empty())
            .map(|signature| SignatureView::new(env, signature, cx));
        cx.notify();
    }

    /// Everyone the mail goes to.
    fn recipient_addresses(&self, cx: &App) -> Vec<String> {
        let envelope = self.envelope(cx);
        [envelope.to, envelope.cc, envelope.bcc].concat()
    }

    fn attachments(&self) -> &[OutgoingAttachment] {
        &self.core().attachments
    }

    /// Adds files up to the limits and returns why some did not fit. The
    /// view says so too.
    fn add_attachments(
        &mut self,
        offered: Vec<OutgoingAttachment>,
        cx: &mut Context<Self>,
    ) -> Option<AddRejection> {
        let core = self.core_mut();
        let fit = fit_attachments(&core.attachments, offered);
        core.attachments.extend(fit.accepted);
        core.attachment_rejection = fit.rejected;
        cx.notify();
        fit.rejected
    }

    fn remove_attachment(&mut self, key: &str, cx: &mut Context<Self>) {
        let core = self.core_mut();
        core.attachments.retain(|file| file.key != key);
        core.attachment_rejection = None;
        cx.notify();
    }

    /// What is in the composer now, as a draft.
    fn snapshot(&self, cx: &App) -> RestoredDraft {
        let core = self.core();
        let envelope = self.envelope(cx);
        let document = core.editor.read(cx).document();
        RestoredDraft {
            account_id: envelope.account_id,
            // The next start has to ask again.
            from: envelope
                .written_as
                .or(Some(envelope.from_addr).filter(|from| !from.is_empty())),
            to: envelope.to,
            cc: envelope.cc,
            bcc: envelope.bcc,
            subject: core.subject.clone(),
            text_body: document.to_plain_text().to_owned(),
            html_body: document.to_safe_html(),
            encrypt: core.encryption.read(cx).encrypt(),
            attachments: core.attachments.clone(),
        }
    }

    /// Sends the mail now. While a question about sending it later is open,
    /// this is the answer to that.
    fn send(&mut self, cx: &mut Context<Self>) {
        if self.core().asked_for_later {
            self.send_later(cx);
        } else {
            self.hand_over(None, cx);
        }
    }

    /// Checks the mail before the user chooses a time, so that no question
    /// comes after that.
    fn send_later(&mut self, cx: &mut Context<Self>) {
        if self.phase() == ComposerPhase::Sending {
            return;
        }
        let (envelope, conversation) = (self.envelope(cx), self.conversation(cx));
        let core = self.core_mut();
        core.asked_for_later = false;
        match core.prepare(envelope, conversation, cx) {
            Ok(_) => {
                core.last_send_blocked = None;
                cx.emit(ComposerEvent::AskSendTime);
                cx.notify();
            }
            Err(blocker) => {
                core.asked_for_later = blocker.is_question();
                self.block(blocker, cx);
            }
        }
    }

    /// The user chose the time.
    fn send_at(&mut self, at: i64, cx: &mut Context<Self>) {
        self.hand_over(Some(at), cx);
    }

    /// Checks the mail and hands it over as [`ComposerEvent::Send`], or shows
    /// why it stays here.
    fn hand_over(&mut self, send_at: Option<i64>, cx: &mut Context<Self>) {
        if self.phase() == ComposerPhase::Sending {
            return;
        }
        let (envelope, conversation) = (self.envelope(cx), self.conversation(cx));
        let core = self.core_mut();
        match core.prepare(envelope, conversation, cx) {
            Ok(mut draft) => {
                draft.send_at = send_at;
                core.ask_again();
                core.phase = ComposerPhase::Sending;
                cx.emit(ComposerEvent::Send(Box::new(draft)));
                cx.notify();
            }
            Err(blocker) => {
                core.asked_for_later = send_at.is_some() && blocker.is_question();
                self.block(blocker, cx);
            }
        }
    }

    /// Shows why the mail did not go out and lets the user go on writing.
    fn block(&mut self, blocker: SendBlocker, cx: &mut Context<Self>) {
        let core = self.core_mut();
        if core.phase == ComposerPhase::Sending {
            core.phase = ComposerPhase::Ready;
        }
        core.last_send_blocked = Some(blocker);
        core.show_notice.set(true);
        cx.notify();
    }

    /// The window stores the text once more before it empties or closes the
    /// composer, so that it can be brought back.
    fn discard(&mut self, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::Discard);
    }

    /// Ends the note for Ferris that belongs to this mail.
    fn forget_note(&self, cx: &mut Context<Self>) {
        self.core().forget_note(cx);
    }
}

/// An empty frame that takes dropped and pasted files.
pub(super) fn frame<C: Composer>(cx: &mut Context<C>) -> Div {
    let composer = cx.entity().downgrade();
    parts::takes_files(div(), move |offered, _, cx| {
        let _ = composer.update(cx, |_, cx| cx.emit(ComposerEvent::AttachFiles(offered)));
    })
}

/// Everything below the address fields: encryption, Ferris, the text,
/// warnings, signature, files and the action row.
pub(super) fn body<C: Composer>(
    composer: &C,
    actions: Actions,
    window: &Window,
    cx: &mut Context<C>,
) -> Div {
    let core = composer.core();
    let env = core.env;
    let p = env.palette();
    let focused = core.editor.read(cx).focus_handle().is_focused(window);
    let has_recipients = !composer.recipient_addresses(cx).is_empty();
    div()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(rgb(if focused { p.accent } else { p.border }))
        .when(has_recipients, |el| el.child(core.encryption.clone()))
        .child(core.ferris_bar.clone())
        .child(core.editor.clone())
        .child(core.dictation.clone())
        .children(rejection_notice(core, cx))
        .children(send_notice(core, cx))
        .when_some(core.signature.as_ref(), |el, signature| {
            el.child(parts::signature_block(env, signature))
        })
        .when(!core.attachments.is_empty(), |el| {
            let composer = cx.entity();
            el.child(parts::attachment_list(
                env,
                &core.attachments,
                move |key, _, cx| {
                    composer.update(cx, |composer, cx| composer.remove_attachment(key, cx));
                },
            ))
        })
        .child(
            div()
                .relative()
                .child(action_row(core, actions, cx))
                .child(parts::drop_area(env)),
        )
}

fn rejection_notice<C: Composer>(core: &MailCore, cx: &mut Context<C>) -> Option<AnyElement> {
    let env = core.env;
    let blocker = match core.attachment_rejection? {
        AddRejection::TooMany => SendBlocker::AttachmentTooMany,
        AddRejection::TooLarge => SendBlocker::AttachmentTooLarge,
    };
    let row = parts::notice_row(env, true)
        .debug_selector(|| "attachment-warning".into())
        .child(
            div()
                .flex_1()
                .min_w(px(220.))
                .child(warning_text(&env, &blocker)),
        )
        .child(parts::notice_action(
            env,
            "attachment-warning-dismiss",
            env.t(StringKey::ComposerDismiss),
            cx.listener_action(|composer: &mut C, _| {
                composer.core_mut().attachment_rejection = None;
            }),
        ));
    Some(row.into_any_element())
}

/// Why the mail did not go out, with a way on.
fn send_notice<C: Composer>(core: &MailCore, cx: &mut Context<C>) -> Option<AnyElement> {
    let env = core.env;
    let blocker = core.last_send_blocked.clone()?;
    let text = warning_text(&env, &blocker);
    let is_question = blocker.is_question();
    // In one block, so that they stay side by side below a long text.
    let mut ways = div().flex().flex_wrap().gap_x(px(12.)).gap_y(px(4.));
    if let SendBlocker::UnusualRecipient(found) = blocker {
        let label = match found {
            UnusualRecipient::LooksLike { .. } => StringKey::ComposeFixAddress,
            _ => StringKey::ComposeTakeOut,
        };
        ways = ways.child(parts::notice_action(
            env,
            "fix-recipients",
            env.t(label),
            cx.listener_action(move |composer: &mut C, cx| composer.fix_recipients(&found, cx)),
        ));
    }
    if let SendBlocker::OpenPlaceholders(_) = core.last_send_blocked.as_ref()? {
        let composer = cx.entity().downgrade();
        ways = ways.child(parts::notice_action(
            env,
            "fill-gaps",
            env.t(StringKey::ComposeFillGaps),
            move |window, cx| {
                let _ = composer.update(cx, |composer, cx| {
                    if let Some(subject) = composer.fill_gaps(cx) {
                        window.focus(&subject, cx);
                    }
                });
            },
        ));
    }
    if is_question {
        ways = ways.child(parts::notice_action(
            env,
            "send-anyway",
            env.t(StringKey::ComposeSendAnyway),
            cx.listener_action(|composer: &mut C, cx| {
                composer.core_mut().guard.confirm();
                composer.send(cx);
            }),
        ));
    }
    let ways = ways.child(parts::notice_action(
        env,
        "send-warning-dismiss",
        env.t(StringKey::ComposerDismiss),
        cx.listener_action(|composer: &mut C, _| composer.core_mut().ask_again()),
    ));
    let row = parts::notice_row(env, true)
        .debug_selector(|| "send-warning".into())
        .relative()
        .child(crate::ui_kit::show_once(&core.show_notice))
        .child(div().flex_1().min_w(px(220.)).child(text))
        .child(ways);
    Some(row.into_any_element())
}

fn action_row<C: Composer>(core: &MailCore, actions: Actions, cx: &mut Context<C>) -> Div {
    let env = core.env;
    let sending = core.phase == ComposerPhase::Sending;
    let dictation = core.dictation.read(cx).state();
    let composer = cx.entity();
    parts::ActionRow {
        env,
        prefix: actions.prefix,
        send_label: if sending {
            env.t(StringKey::ComposerSending).into()
        } else {
            actions.send_label
        },
        can_send: actions.addressed && core.has_content(cx),
        listening: dictation == DictationState::Listening,
        busy: sending
            || dictation == DictationState::Transcribing
            || core.ferris_bar.read(cx).is_busy(),
        later: true,
        template: true,
        attach: true,
        format_open: core.editor.read(cx).is_format_bar_visible(),
        note: actions
            .note
            .or(core.ferris_bar.read(cx).unused_hint(cx))
            .map(|note| env.t(note)),
        leave: actions.leave.map(|label| env.t(label)),
        width: actions.width,
    }
    .render(move |action, _, cx| {
        composer.update(cx, |composer, cx| match action {
            parts::ComposerAction::Send => composer.send(cx),
            parts::ComposerAction::SendLater => composer.send_later(cx),
            parts::ComposerAction::Dictate => cx.emit(ComposerEvent::DictateRequested),
            parts::ComposerAction::Template => cx.emit(ComposerEvent::PickTemplate),
            parts::ComposerAction::Attach => cx.emit(ComposerEvent::PickAttachments),
            parts::ComposerAction::Format => composer
                .editor()
                .update(cx, |editor, cx| editor.toggle_format_bar(cx)),
            parts::ComposerAction::Leave => composer.discard(cx),
        });
    })
}
