//! Reader / Composer / Work wiring helpers:
//! - Inline `ReplyComposerCard` activation, autosave, close & send in `EmailSheet`
//! - Forward attachment byte resolution (`attachments.local_path` fast path +
//!   async IMAP `fetch_raw` + `RichMimeParser::extract_attachment`)

use ferripost_core::AppError;
use ferripost_core::i18n::StringKey;
use ferripost_db::repos;
use gpui::{AppContext, Context};

use crate::composer::attachments::{
    AttachmentSource, MAX_OUTGOING_ATTACHMENT_BYTES, OutgoingAttachment,
};
use crate::composer::{
    ComposerEnv, FerrisBarEvent, ReplyCardEvent, ReplyComposerCard, ReplyMessage, ReplyMode,
    RichDocument, SendBlocker,
};
use crate::shell::Shell;

use super::draft_store;
use super::ferris_writes::Desk;
use super::sending::SendDesk;
use super::services::LiveAppServices;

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
        match open.filter(|_| self.inline_reply_thread.as_ref() == Some(&thread_key)) {
            Some(card) => card.update(cx, |card, cx| card.set_mode(mode, cx)),
            None => self.open_inline_reply_for_thread(&thread_key, mode, cx),
        }
        if let Some(card) = self.email_sheet.read(cx).reply_card() {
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
        self.reopen_reply.take_if(|thread| thread == thread_key);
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
        let Some(last) = rows.last() else {
            return;
        };
        let account_id = last.account_id;
        let messages: Vec<ReplyMessage> = rows
            .iter()
            .filter(|row| row.account_id == account_id)
            .map(|row| ReplyMessage {
                id: row.id,
                from_addr: row.from_addr.clone(),
                to: row.to.iter().map(|r| r.address.clone()).collect(),
                cc: row.cc.iter().map(|r| r.address.clone()).collect(),
                reply_to: row.reply_to.iter().map(|r| r.address.clone()).collect(),
                subject: row.subject.clone(),
            })
            .collect();
        let own_emails: Vec<String> = self.accounts.iter().map(|a| a.email.clone()).collect();
        let state = self.state.read(cx);
        let env = ComposerEnv::new(state.theme, state.mode, state.language);
        let sig = self.load_signature_for_account(account_id);

        let tk = thread_key.to_owned();
        let card = cx.new(|cx| {
            let mut card = ReplyComposerCard::new(env, &tk, messages, own_emails, mode, cx);
            card.set_signature(sig, cx);
            if let Some(stored) = &stored {
                let draft = &stored.draft;
                card.editor().update(cx, |editor, cx| {
                    let text = RichDocument::from_draft(&draft.text_body, &draft.html_body);
                    editor.set_document(text, cx);
                });
                if stored.addressed {
                    card.restore(draft, cx);
                }
            }
            card
        });

        let tk_sub = thread_key.to_owned();
        let sub = cx.subscribe(
            &card,
            move |shell, card_ent, event: &ReplyCardEvent, cx| match event {
                ReplyCardEvent::Send(draft) => {
                    let mut filled = (**draft).clone();
                    if filled.account_id.is_none() {
                        filled.account_id = shell.inline_reply_account;
                    }
                    shell.send_draft(SendDesk::Card(card_ent), filled, cx);
                }
                ReplyCardEvent::Discard => shell.discard_draft(&tk_sub, cx),
                ReplyCardEvent::DictateRequested => shell.dictate_mail(cx),
                ReplyCardEvent::PickAttachments => {
                    match shell.pick_attachments(card_ent.read(cx).attachments()) {
                        Ok(offered) => {
                            card_ent.update(cx, |card, cx| card.add_attachments(offered, cx));
                        }
                        Err(AppError::Cancelled) => {}
                        Err(_) => shell.toast_key(StringKey::ComposeAttachFailed, cx),
                    }
                }
                ReplyCardEvent::AttachFiles(files) => {
                    let existing = card_ent.read(cx).attachments().to_vec();
                    let files = shell.read_files(&existing, files.clone(), cx);
                    card_ent.update(cx, |card, cx| card.add_attachments(files, cx));
                }
                ReplyCardEvent::ScopeChanged(_) => {}
            },
        );

        self.inline_reply_thread = Some(thread_key.to_owned());
        self.inline_reply_account = Some(account_id);
        self.inline_reply_stored = stored.is_some();
        let bar = card.read(cx).ferris_bar();
        let ferris = cx.subscribe(&bar, |shell, _, event: &FerrisBarEvent, cx| {
            shell.handle_ferris_bar(Desk::Reply, event, cx);
        });
        let editor = card.read(cx).editor();
        let autosave = cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx));
        let fields_autosave = cx.observe(&card, |shell, _, cx| shell.schedule_draft_save(cx));
        let (fields, toggle) = {
            let card = card.read(cx);
            (card.recipient_fields(), card.encryption())
        };
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(Some(card), cx));
        let mut subscriptions = vec![sub, ferris, autosave, fields_autosave];
        subscriptions.extend(
            fields
                .iter()
                .map(|field| cx.observe(field, |shell, _, cx| shell.schedule_draft_save(cx))),
        );
        subscriptions.extend(self.watch_recipients(Desk::Reply, fields, toggle, cx));
        self.inline_reply_subscription = Some(subscriptions);
        cx.notify();
    }

    /// Stores the open reply. Returns `false` when it could not be stored, so
    /// that nothing takes its place.
    pub(crate) fn save_inline_reply_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(thread_key) = self.inline_reply_thread.clone() else {
            return true;
        };
        let Some(card) = self.email_sheet.read(cx).reply_card() else {
            return true;
        };
        let mut draft = card.read(cx).snapshot(cx);
        draft.account_id = self.inline_reply_account;
        // The computed recipients alone are no draft.
        let empty = draft.text_body.trim().is_empty() && draft.attachments.is_empty();
        if empty && !self.inline_reply_stored {
            // An empty card never deletes a draft that it did not show.
            return true;
        }
        self.inline_reply_stored = !empty;
        self.store_draft(&thread_key, (!empty).then_some(&draft), cx)
    }

    /// Closes the inline reply card (optionally saving the draft first).
    pub(crate) fn close_inline_reply(&mut self, save_first: bool, cx: &mut Context<Self>) {
        if save_first && !self.save_inline_reply_draft(cx) {
            return;
        }
        self.inline_reply_thread = None;
        self.inline_reply_account = None;
        self.inline_reply_stored = false;
        self.inline_reply_subscription = None;
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(None, cx));
        self.refresh_rail(cx);
        cx.notify();
    }
}
