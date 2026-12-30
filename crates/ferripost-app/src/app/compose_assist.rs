//! Reader / Composer / Work wiring helpers:
//! - Inline `ReplyComposerCard` activation, autosave, close & send in `EmailSheet`
//! - Forward attachment byte resolution (`attachments.local_path` fast path +
//!   async IMAP `fetch_raw` + `RichMimeParser::extract_attachment`)

use ferripost_core::i18n::StringKey;
use ferripost_db::repos;
use gpui::{AppContext, Context};

use crate::composer::attachments::{
    AttachmentSource, MAX_OUTGOING_ATTACHMENT_BYTES, OutgoingAttachment,
};
use crate::composer::templates::Templates as _;
use crate::composer::{
    Composer as _, ComposerEnv, ReplyComposerCard, ReplyMessage, ReplyMode, SendBlocker,
};
use crate::shell::Shell;

use super::draft_store;
use super::drafts::OpenReply;
use super::ferris_writes::Desk;
use super::senders::addresses;
use super::services::LiveAppServices;
use super::templates::name_lookup;
use super::unusual_recipients::recipient_check;

// ---------------------------------------------------------------------------
// Forward attachment resolution (local_path fast path + IMAP fetch_raw fallback)
// ---------------------------------------------------------------------------

/// Resolves any `AttachmentSource::Forward` entries in `attachments` into
/// `AttachmentSource::InMemory` bytes: tries `attachments.local_path` first,
/// then falls back to fetching the raw message via IMAP `fetch_raw` and
/// extracting the part with [`RichMimeParser::extract_attachment`]. Enforces
/// the 18 MiB outgoing attachment budget.
pub(crate) async fn resolve_forward_attachments_async(
    services: &LiveAppServices,
    attachments: Vec<OutgoingAttachment>,
) -> Result<Vec<OutgoingAttachment>, SendBlocker> {
    let mut resolved = Vec::with_capacity(attachments.len());
    let mut total_bytes: u64 = 0;

    for att in attachments {
        let out = match &att.source {
            AttachmentSource::Forward { attachment_id } => {
                let (name, bytes) = super::intake::load_attachment(services, *attachment_id)
                    .await
                    .map_err(|_| SendBlocker::SendFailed)?;
                // The number of an attachment can pass to another one when the
                // mail is read in again. Never send the wrong file.
                if name.is_some_and(|name| name != att.filename) {
                    return Err(SendBlocker::SendFailed);
                }
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                if total_bytes > MAX_OUTGOING_ATTACHMENT_BYTES {
                    return Err(SendBlocker::AttachmentTooLarge);
                }
                OutgoingAttachment::in_memory(att.key, att.filename, att.mime_type, bytes)
            }
            AttachmentSource::InMemory { bytes } => {
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                if total_bytes > MAX_OUTGOING_ATTACHMENT_BYTES {
                    return Err(SendBlocker::AttachmentTooLarge);
                }
                att
            }
        };
        resolved.push(out);
    }

    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Inline ReplyComposerCard in EmailSheet
// ---------------------------------------------------------------------------

impl Shell {
    /// Opens an inline [`ReplyComposerCard`] inside the currently displayed
    /// `EmailSheet` for the selected thread, restoring any saved `drafts` row
    /// and loading the account's structured signature.
    pub(crate) fn open_inline_reply(&mut self, mode: ReplyMode, cx: &mut Context<Self>) {
        let Some(thread_key) = self.inbox_selection(cx) else {
            return;
        };
        let open = self.email_sheet.read(cx).reply_card();
        match open.filter(|_| self.drafts.reply_thread() == Some(thread_key.as_str())) {
            Some(card) => card.update(cx, |card, cx| card.set_mode(mode, cx)),
            None => self.open_inline_reply_for_thread(&thread_key, mode, cx),
        }
        if let Some(card) = self.email_sheet.read(cx).reply_card() {
            if mode == ReplyMode::ReplyAll && !card.read(cx).has_others() {
                self.toast_key(StringKey::ToastReplyAllAlone, cx);
            }
            let editor = card.read(cx).editor();
            editor.update(cx, |editor, cx| editor.request_focus(cx));
        }
    }

    pub(crate) fn open_inline_reply_for_thread(
        &mut self,
        thread_key: &str,
        mode: ReplyMode,
        cx: &mut Context<Self>,
    ) {
        if !self.save_inline_reply_draft(cx) {
            return;
        }
        self.drafts.reopen.take_if(|thread| thread == thread_key);
        let stored = self
            .services
            .db()
            .read_err(|conn| draft_store::load(conn, thread_key));
        let Ok(stored) = stored else {
            self.read_failed(cx);
            return;
        };
        let mode = match &stored {
            Some(stored) if !stored.draft.cc.is_empty() => ReplyMode::ReplyAll,
            _ => mode,
        };

        let Ok(rows) = self
            .services
            .db()
            .read_err(|conn| repos::get_thread_messages(conn, thread_key, true, false, true, &[]))
        else {
            self.read_failed(cx);
            return;
        };
        let Some(answered) = self.answered_mail(&rows, cx) else {
            return;
        };
        let account_id = answered.account_id;
        let messages: Vec<ReplyMessage> = rows
            .iter()
            .filter(|row| row.account_id == account_id)
            .map(|row| ReplyMessage {
                id: row.id,
                from_addr: row.from_addr.clone(),
                to: addresses(&row.to),
                cc: addresses(&row.cc),
                reply_to: addresses(&row.reply_to),
                subject: row.subject.clone(),
            })
            .collect();
        let own_emails: Vec<String> = self.senders().into_iter().map(|s| s.email).collect();
        let senders = self.senders_of(account_id);
        let from = self.answering_address(account_id, &rows);
        let state = self.state.read(cx);
        let env = ComposerEnv::new(state.theme, state.mode, state.language);
        let check = recipient_check(&self.services, Some(account_id));
        let names = name_lookup(&self.services);

        let tk = thread_key.to_owned();
        let card = cx.new(|cx| {
            let mut card = ReplyComposerCard::new(env, &tk, messages, own_emails, mode, cx);
            card.set_senders(senders, cx);
            card.sender_picker().update(cx, |picker, cx| {
                picker.select_sender(account_id, from.as_deref(), cx);
            });
            card.check_recipients_with(check);
            card.look_up_names_with(names);
            if let Some(stored) = &stored {
                card.restore(&stored.draft, stored.addressed, cx);
            }
            card
        });

        let key = thread_key.to_owned();
        let events = cx.subscribe(&card, move |shell, card, event, cx| {
            shell.handle_composer(card, Desk::Reply, &key, event, cx);
        });

        let editor = card.read(cx).editor();
        let autosave = cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx));
        let fields_autosave = cx.observe(&card, |shell, _, cx| shell.schedule_draft_save(cx));
        let (fields, toggle, picker) = {
            let card = card.read(cx);
            (
                card.recipient_fields(),
                card.encryption(),
                card.sender_picker(),
            )
        };
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(Some(card), cx));
        let mut subscriptions = vec![events, autosave, fields_autosave];
        subscriptions.extend(
            fields
                .iter()
                .map(|field| cx.observe(field, |shell, _, cx| shell.schedule_draft_save(cx))),
        );
        subscriptions.extend(Self::watch_recipients(Desk::Reply, fields, toggle, cx));
        subscriptions.push(Self::watch_sender(Desk::Reply, &picker, cx));
        self.drafts.reply = Some(OpenReply {
            thread: thread_key.to_owned(),
            account_id,
            stored: stored.is_some(),
            _events: subscriptions,
        });
        self.load_signature(Desk::Reply, cx);
        self.plan_encryption_soon(Desk::Reply, cx);
        cx.notify();
    }

    /// The addresses of an account changed in the settings.
    pub(crate) fn update_reply_senders(&mut self, cx: &mut Context<Self>) {
        let reply = self.drafts.reply.as_ref().map(|reply| reply.account_id);
        let card = self.email_sheet.read(cx).reply_card();
        if let Some((account_id, card)) = reply.zip(card) {
            let senders = self.senders_of(account_id);
            card.update(cx, |card, cx| card.set_senders(senders, cx));
        }
    }

    /// Stores the open reply. Returns `false` when it could not be stored, so
    /// that nothing takes its place.
    pub(crate) fn save_inline_reply_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(reply) = &mut self.drafts.reply else {
            return true;
        };
        let Some(card) = self.email_sheet.read(cx).reply_card() else {
            return true;
        };
        let mut draft = card.read(cx).snapshot(cx);
        draft.account_id = Some(reply.account_id);
        // The computed recipients alone are no draft.
        let empty = draft.text_body.trim().is_empty() && draft.attachments.is_empty();
        if empty && !reply.stored {
            // An empty card never deletes a draft that it did not show.
            return true;
        }
        reply.stored = !empty;
        let thread_key = reply.thread.clone();
        self.store_draft(&thread_key, (!empty).then_some(&draft), cx)
    }

    /// Closes the inline reply card (optionally saving the draft first).
    pub(crate) fn close_inline_reply(&mut self, save_first: bool, cx: &mut Context<Self>) {
        if save_first && !self.save_inline_reply_draft(cx) {
            return;
        }
        self.drafts.reply = None;
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(None, cx));
        self.refresh_rail(cx);
        cx.notify();
    }
}
