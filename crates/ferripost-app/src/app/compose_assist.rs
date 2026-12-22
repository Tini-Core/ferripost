//! Reader / Composer / Work wiring helpers:
//! - Full new-message `ComposeDraft` JSON persistence
//! - Inline `ReplyComposerCard` activation, autosave, close & send in `EmailSheet`
//! - Forward attachment byte resolution (`attachments.local_path` fast path +
//!   async IMAP `fetch_raw` + `RichMimeParser::extract_attachment`)

use std::time::SystemTime;

use ferripost_core::AppError;
use ferripost_core::i18n::StringKey;
use ferripost_db::{DbError, repos};
use gpui::{AppContext, Context};

use crate::composer::attachments::{
    AttachmentSource, MAX_OUTGOING_ATTACHMENT_BYTES, OutgoingAttachment,
};
use crate::composer::{
    ComposerEnv, FerrisBarEvent, OutgoingDraft, ReplyCardEvent, ReplyComposerCard, ReplyMessage,
    ReplyMode, RestoredDraft, RichDocument, SendBlocker,
};
use crate::shell::Shell;

use super::ferris_writes::Desk;
use super::services::LiveAppServices;

/// Matches the allowlist in ferripost-core.
pub(crate) const COMPOSE_DRAFT_SETTING_KEY: &str = "compose.draft";
/// Max text/html body characters stored in `compose.draft`.
const MAX_COMPOSE_DRAFT_BODY_CHARS: usize = 40_000;

/// Serializable new-message draft persisted in `settings["compose.draft"]`

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PersistedComposeDraft {
    pub account_id: Option<i64>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub html: String,
    pub reply_to_message_id: Option<i64>,
    pub forward_attachments: Vec<PersistedForwardAttachment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PersistedForwardAttachment {
    pub attachment_id: i64,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

impl PersistedComposeDraft {
    pub(crate) fn is_meaningfully_empty(&self) -> bool {
        self.to.is_empty()
            && self.cc.is_empty()
            && self.bcc.is_empty()
            && self.subject.trim().is_empty()
            && self.body.trim().is_empty()
            && self.forward_attachments.is_empty()
    }

    fn to_json_value(&self) -> serde_json::Value {
        let fwds: Vec<serde_json::Value> = self
            .forward_attachments
            .iter()
            .map(|f| {
                serde_json::json!({
                    "attachmentId": f.attachment_id,
                    "filename": f.filename,
                    "mimeType": f.mime_type,
                    "sizeBytes": f.size_bytes,
                })
            })
            .collect();
        serde_json::json!({
            "accountId": self.account_id,
            "to": self.to,
            "cc": self.cc,
            "bcc": self.bcc,
            "subject": self.subject,
            "body": self.body,
            "html": self.html,
            "replyToMessageId": self.reply_to_message_id,
            "forwardAttachments": fwds,
        })
    }

    fn from_json_value(v: &serde_json::Value) -> Option<Self> {
        let obj = v.as_object()?;
        let str_list = |key: &str| -> Vec<String> {
            obj.get(key)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let forward_attachments = obj
            .get("forwardAttachments")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let o = item.as_object()?;
                        Some(PersistedForwardAttachment {
                            attachment_id: o.get("attachmentId")?.as_i64()?,
                            filename: o.get("filename")?.as_str()?.to_owned(),
                            mime_type: o
                                .get("mimeType")
                                .and_then(|v| v.as_str())
                                .unwrap_or("application/octet-stream")
                                .to_owned(),
                            size_bytes: o.get("sizeBytes").and_then(|v| v.as_u64()).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            account_id: obj.get("accountId").and_then(|v| v.as_i64()),
            to: str_list("to"),
            cc: str_list("cc"),
            bcc: str_list("bcc"),
            subject: obj
                .get("subject")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned(),
            body: obj
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned(),
            html: obj
                .get("html")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned(),
            reply_to_message_id: obj.get("replyToMessageId").and_then(|v| v.as_i64()),
            forward_attachments,
        })
    }
}

pub(crate) fn save_new_compose_draft_json(
    db: &ferripost_db::DbHandle,
    draft: &PersistedComposeDraft,
) -> Result<(), AppError> {
    if draft.is_meaningfully_empty() {
        return clear_new_compose_draft_json(db);
    }
    let mut capped = draft.clone();
    capped.body = capped
        .body
        .chars()
        .take(MAX_COMPOSE_DRAFT_BODY_CHARS)
        .collect();
    capped.html = capped
        .html
        .chars()
        .take(MAX_COMPOSE_DRAFT_BODY_CHARS)
        .collect();
    let json =
        serde_json::to_string(&capped.to_json_value()).map_err(|_| AppError::InvalidInput)?;
    ferripost_core::check_set(COMPOSE_DRAFT_SETTING_KEY, &json)
        .map_err(|_| AppError::InvalidInput)?;
    db.write(|tx| {
        repos::set_setting(tx, COMPOSE_DRAFT_SETTING_KEY, &json).map_err(DbError::into_rusqlite)
    })
    .map_err(|_| AppError::Unavailable)
}

pub(crate) fn load_new_compose_draft_json(
    db: &ferripost_db::DbHandle,
) -> Result<Option<PersistedComposeDraft>, AppError> {
    let raw = db
        .read_err(|conn| repos::get_setting(conn, COMPOSE_DRAFT_SETTING_KEY))
        .map_err(|_| AppError::Unavailable)?;
    let Some(raw) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    Ok(serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| PersistedComposeDraft::from_json_value(&v)))
}

pub(crate) fn clear_new_compose_draft_json(db: &ferripost_db::DbHandle) -> Result<(), AppError> {
    db.write(|tx| {
        tx.execute(
            "DELETE FROM settings WHERE key = ?1",
            [COMPOSE_DRAFT_SETTING_KEY],
        )?;
        Ok(())
    })
    .map_err(|_| AppError::Unavailable)
}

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
                let (_, bytes) = super::intake::load_attachment(services, *attachment_id)
                    .await
                    .map_err(|_| SendBlocker::SendFailed)?;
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
            AttachmentSource::File { path } => {
                let bytes = std::fs::read(path).map_err(|_| SendBlocker::SendFailed)?;
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                if total_bytes > MAX_OUTGOING_ATTACHMENT_BYTES {
                    return Err(SendBlocker::AttachmentTooLarge);
                }
                OutgoingAttachment::in_memory(att.key, att.filename, att.mime_type, bytes)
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
        self.save_inline_reply_draft(cx);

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
        let saved = self.load_saved_draft(thread_key).ok().flatten();
        let sig = self.load_signature_for_account(account_id);

        let tk = thread_key.to_owned();
        let card = cx.new(|cx| {
            let mut card = ReplyComposerCard::new(env, &tk, messages, own_emails, mode, cx);
            card.set_signature(sig, cx);
            if let Some(saved) = saved
                && !saved.text.is_empty()
            {
                let editor = card.editor();
                editor.update(cx, |ed, cx| {
                    ed.set_document(RichDocument::from_draft(&saved.text, &saved.html), cx);
                });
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
                    if filled.from_addr.is_empty()
                        && let Some(aid) = filled.account_id
                        && let Some(acc) = shell.accounts.iter().find(|a| a.id == aid)
                    {
                        filled.from_addr = acc.email.clone();
                    }
                    shell.enqueue_inline_reply_send(card_ent, filled, cx);
                }
                ReplyCardEvent::Discard => {
                    shell.delete_saved_draft(&tk_sub, cx);
                    shell.close_inline_reply(false, cx);
                }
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
                ReplyCardEvent::ScopeChanged(_) => {}
            },
        );

        self.inline_reply_thread = Some(thread_key.to_owned());
        self.inline_reply_account = Some(account_id);
        let bar = card.read(cx).ferris_bar();
        let ferris = cx.subscribe(&bar, |shell, _, event: &FerrisBarEvent, cx| {
            shell.handle_ferris_bar(Desk::Reply, event, cx);
        });
        let editor = card.read(cx).editor();
        let autosave = cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx));
        let (fields, toggle) = {
            let card = card.read(cx);
            (card.recipient_fields(), card.encryption())
        };
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(Some(card), cx));
        let mut subscriptions = vec![sub, ferris, autosave];
        subscriptions.extend(self.watch_recipients(Desk::Reply, fields, toggle, cx));
        self.inline_reply_subscription = Some(subscriptions);
        cx.notify();
    }

    /// Autosaves the active inline reply card (if any) into `drafts`.
    pub(crate) fn save_inline_reply_draft(&mut self, cx: &mut Context<Self>) {
        let Some(thread_key) = self.inline_reply_thread.clone() else {
            return;
        };
        let Some(card) = self.email_sheet.read(cx).reply_card() else {
            return;
        };
        let editor = card.read(cx).editor();
        let doc = editor.read(cx).document();
        let text = doc.to_plain_text().to_owned();
        let html = doc.to_safe_html();
        if text.trim().is_empty() {
            self.delete_saved_draft(&thread_key, cx);
        } else {
            self.save_active_draft(&thread_key, &text, &html, cx);
        }
    }

    /// Closes the inline reply card (optionally saving the draft first).
    pub(crate) fn close_inline_reply(&mut self, save_first: bool, cx: &mut Context<Self>) {
        if save_first {
            self.save_inline_reply_draft(cx);
        }
        self.inline_reply_thread = None;
        self.inline_reply_account = None;
        self.inline_reply_subscription = None;
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(None, cx));
        self.refresh_rail(cx);
        cx.notify();
    }

    fn enqueue_inline_reply_send(
        &mut self,
        card: gpui::Entity<ReplyComposerCard>,
        draft: OutgoingDraft,
        cx: &mut Context<Self>,
    ) {
        let Some(account_id) = draft.account_id else {
            card.update(cx, |c, cx| c.block(SendBlocker::DeliveryUnavailable, cx));
            return;
        };
        if !self.accounts.iter().any(|a| a.id == account_id) {
            card.update(cx, |c, cx| c.block(SendBlocker::DeliveryUnavailable, cx));
            return;
        }
        let Some(mut payload) = super::compose_wire::outbox_payload(&draft, self.services.db())
        else {
            card.update(cx, |c, cx| c.block(SendBlocker::SendFailed, cx));
            return;
        };
        let draft_key = draft.thread_key.clone();
        let result = self.services.db().write(|tx| {
            if let Some(parent) = draft.reply_to_message_id {
                let (message_id, refs): (Option<String>, Option<String>) = tx.query_row(
                    "SELECT message_id, refs FROM messages WHERE id=?1 AND account_id=?2",
                    [parent, account_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                payload.references = refs
                    .as_deref()
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect();
                payload.references.extend(message_id.iter().cloned());
                payload.in_reply_to = message_id;
            }
            self.services
                .outbox
                .enqueue_in_tx(
                    tx,
                    account_id,
                    &payload,
                    super::compose_wire::address_domain(&draft.from_addr),
                    false,
                    draft_key.as_deref(),
                )
                .map_err(|_| rusqlite::Error::InvalidQuery)
        });
        let Ok((outbox_id, send_at_ms, notify_outbox)) = result else {
            card.update(cx, |c, cx| c.block(SendBlocker::SendFailed, cx));
            self.read_failed(cx);
            return;
        };
        notify_outbox.notify_one();
        let send_at = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(send_at_ms as u64);
        let editor = card.read(cx).editor();
        let doc = editor.read(cx).document();
        let restored = RestoredDraft {
            thread_key: draft.thread_key.clone(),
            account_id: Some(account_id),
            to: draft.to.clone(),
            cc: draft.cc.clone(),
            bcc: draft.bcc.clone(),
            subject: draft.subject.clone(),
            text_body: doc.to_plain_text().to_owned(),
            html_body: doc.to_safe_html(),
            attachment_keys: Vec::new(),
        };
        let pending = crate::composer::PendingSend {
            outbox_id,
            send_at,
            account_id,
            from_addr: draft.from_addr.clone(),
            subject: draft.subject.clone(),
            to: draft.to.clone(),
            archive: None,
            draft: restored,
        };
        card.update(cx, |c, cx| c.begin_send(pending, SystemTime::now(), cx));
        let now_ms = chrono::Local::now().timestamp_millis();
        let msg = ferripost_core::i18n::fmt(
            self.state.read(cx).language,
            StringKey::ToastSentAs,
            &[("addr", &draft.from_addr)],
        );
        self.push_info_toast(msg, now_ms, cx);
        self.close_inline_reply(false, cx);
    }
}
