//! Reader / Composer / Work wiring helpers:
//! - Full new-message `ComposeDraft` JSON persistence
//! - Inline `ReplyComposerCard` activation, autosave, close & send in `EmailSheet`
//! - Forward attachment byte resolution (`attachments.local_path` fast path +
//!   async IMAP `fetch_raw` + `RichMimeParser::extract_attachment`)
//! - `WaitingSheetEvent::Ferris` compose assist (`DraftEngine::draft_nudge` streaming,
//!   undo snapshot, `cache_nudge_draft`, live `pgp_ai_policy`)

use std::sync::Arc;
use std::time::SystemTime;

use ferripost_ai::drafts::{DraftEngine, DraftInput, ThreadMessage};
use ferripost_ai::providers::registry::{AiProfileLike, is_loopback_url, profile_secret_key};
use ferripost_ai::providers::{ApiStyle, message_protection_class};
use ferripost_ai::triage::ChatComplete;
use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{AppError, ProtectedMailClass, TargetLocality};
use ferripost_db::{DbError, repos};
use ferripost_mail::imap::{ImapSession, WireImapSession};
use ferripost_mail::mime::RichMimeParser;
use gpui::{AppContext, Context};
use rusqlite::OptionalExtension;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::composer::attachments::{
    AttachmentSource, MAX_OUTGOING_ATTACHMENT_BYTES, OutgoingAttachment,
};
use crate::composer::{
    ComposerEnv, FerrisBarEvent, OutgoingDraft, ReplyCardEvent, ReplyComposerCard, ReplyMessage,
    ReplyMode, RestoredDraft, RichDocument, SendBlocker,
};
use crate::shell::{Shell, ShellView};

use super::background::network::resolve_imap_config;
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

struct ForwardAttachmentMeta {
    account_id: i64,
    folder_path: String,
    uid: u32,
    part_id: String,
    filename: Option<String>,
    local_path: Option<String>,
}

fn load_forward_meta(
    db: &ferripost_db::DbHandle,
    attachment_id: i64,
) -> Option<ForwardAttachmentMeta> {
    db.read(|conn| {
        conn.query_row(
            "SELECT m.account_id, f.path, m.uid, a.part_id, a.filename, a.local_path
             FROM attachments a
             JOIN messages m ON m.id = a.message_id
             JOIN folders f ON f.id = m.folder_id
             WHERE a.id = ?1",
            [attachment_id],
            |r| {
                Ok(ForwardAttachmentMeta {
                    account_id: r.get(0)?,
                    folder_path: r.get(1)?,
                    uid: r.get::<_, i64>(2)?.max(0) as u32,
                    part_id: r.get(3)?,
                    filename: r.get(4)?,
                    local_path: r.get(5)?,
                })
            },
        )
        .optional()
    })
    .ok()
    .flatten()
}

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
                let meta = load_forward_meta(services.db(), *attachment_id)
                    .ok_or(SendBlocker::SendFailed)?;
                let local_bytes = meta
                    .local_path
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .and_then(|p| std::fs::read(p).ok());
                let bytes = if let Some(b) = local_bytes {
                    b
                } else {
                    let account = services
                        .db()
                        .read_err(|conn| repos::get_account(conn, meta.account_id))
                        .ok()
                        .flatten()
                        .ok_or(SendBlocker::SendFailed)?;
                    let imap_cfg = resolve_imap_config(services, &account, None)
                        .map_err(|_| SendBlocker::SendFailed)?;
                    let session = WireImapSession::new(imap_cfg);
                    let wire = session
                        .fetch_raw(&meta.folder_path, meta.uid, &CancellationToken::new())
                        .await
                        .map_err(|_| SendBlocker::SendFailed)?;
                    RichMimeParser::new()
                        .extract_attachment(&wire, &meta.part_id, meta.filename.as_deref())
                        .ok_or(SendBlocker::SendFailed)?
                };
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
        self.open_inline_reply_for_thread(&thread_key, mode, cx);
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
                    ed.set_document(RichDocument::from_plain_text(&saved.text), cx);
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
                ReplyCardEvent::ScopeChanged(_) => {}
            },
        );

        self.inline_reply_thread = Some(thread_key.to_owned());
        self.inline_reply_account = Some(account_id);
        self.inline_reply_subscription = Some(sub);
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_reply_card(Some(card), cx));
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

    // -----------------------------------------------------------------------
    // WaitingSheetEvent::Ferris compose assist (streaming DraftEngine::draft_nudge)
    // -----------------------------------------------------------------------

    pub(crate) fn handle_waiting_ferris_event(
        &mut self,
        event: FerrisBarEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            FerrisBarEvent::DictateRequested => self.toggle_waiting_dictation(cx),
            FerrisBarEvent::ToMail => {
                self.set_view(ShellView::Ferris, cx);
            }
            FerrisBarEvent::Undo { .. } => {
                let current_id = self
                    .waiting_sheet
                    .read(cx)
                    .current_item()
                    .map(|i| i.message_id);
                if let (Some(mid), Some((snap_id, prev))) =
                    (current_id, self.waiting_ferris_undo.take())
                    && mid == snap_id
                {
                    let editor = self.waiting_sheet.read(cx).editor();
                    editor.update(cx, |ed, cx| {
                        ed.set_document(RichDocument::from_plain_text(&prev), cx);
                    });
                    self.waiting_sheet.update(cx, |sheet, cx| {
                        let bar = sheet.ferris_bar();
                        bar.update(cx, |b, cx| b.set_written(false, cx));
                        sheet.sync_ferris_has_text(cx);
                    });
                    let _ = self.services.db().write(move |tx| {
                        repos::cache_nudge_draft(tx, mid, &prev).map_err(DbError::into_rusqlite)
                    });
                }
            }
            FerrisBarEvent::Ask { note, .. } => {
                self.run_waiting_ferris_nudge(note, cx);
            }
            FerrisBarEvent::TryAgain { .. } => {
                let note = self.waiting_sheet.read(cx).ferris_bar().read(cx).note(cx);
                self.run_waiting_ferris_nudge(note, cx);
            }
        }
    }

    fn run_waiting_ferris_nudge(&mut self, instruction: String, cx: &mut Context<Self>) {
        let Some(item) = self.waiting_sheet.read(cx).current_item().cloned() else {
            return;
        };
        let message_id = item.message_id;
        let prev_text = self.waiting_sheet.read(cx).draft_text(cx);
        self.waiting_ferris_undo = Some((message_id, prev_text.clone()));

        let settings = self.settings.read(cx);
        let local_only = settings.state.local_only;
        let registry = settings.registry.clone();
        let vault = self.services.vault().clone();
        let draft_prof_id = settings.task_models.draft_profile.clone();
        let draft_model = settings.task_models.draft_model.clone();

        let resolved = registry.as_ref().and_then(|reg| {
            let profiles = reg.list_profiles().ok()?;
            let mut candidates: Vec<_> = profiles
                .iter()
                .filter(|p| p.id == draft_prof_id)
                .cloned()
                .collect();
            for p in profiles {
                if !candidates.iter().any(|c| c.id == p.id) {
                    candidates.push(p);
                }
            }
            for profile in candidates {
                if local_only && !(profile.is_local && is_loopback_url(&profile.base_url)) {
                    continue;
                }
                if !profile.is_local {
                    let secret_key = profile_secret_key(&AiProfileLike::from(&profile));
                    if vault.get(&secret_key).ok().flatten().is_none() {
                        continue;
                    }
                }
                let model = if profile.id == draft_prof_id && !draft_model.is_empty() {
                    draft_model.clone()
                } else {
                    profile.name.clone()
                };
                let client: Result<Arc<dyn ChatComplete>, _> = match profile.api_style {
                    ApiStyle::Chat => reg
                        .chat_client(&profile.id, &model)
                        .map(|c| Arc::new(c) as Arc<dyn ChatComplete>),
                    ApiStyle::Responses => reg
                        .responses_client(&profile.id, &model)
                        .map(|c| Arc::new(c) as Arc<dyn ChatComplete>),
                };
                if let Ok(client) = client {
                    let locality = if profile.is_local {
                        TargetLocality::Local
                    } else {
                        TargetLocality::Remote
                    };
                    return Some((client, model, locality, reg.ai_policy_gate()));
                }
            }
            None
        });

        let Some((client, model, locality, policy_gate)) = resolved else {
            let now_ms = chrono::Local::now().timestamp_millis();
            let msg = t(self.state.read(cx).language, StringKey::SetFerrisBlocked).to_owned();
            self.push_info_toast(msg, now_ms, cx);
            return;
        };

        let Some(runtime) = self.services.tokio() else {
            return;
        };

        // Load protection class from message_security so pgp_ai_policy is enforced.
        let protection = self
            .services
            .db()
            .read(|conn| {
                let row: Option<(i64, Option<String>)> = conn
                    .query_row(
                        "SELECT encrypted, signature FROM message_security WHERE message_id = ?1",
                        [message_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(match row {
                    Some((enc, sig)) => message_protection_class(enc != 0, sig.as_deref()),
                    None => ProtectedMailClass::Plain,
                })
            })
            .unwrap_or(ProtectedMailClass::Unknown);
        let source_body = item
            .source
            .as_ref()
            .and_then(|s| s.body_text.clone())
            .unwrap_or_default();
        let input = DraftInput {
            thread: vec![ThreadMessage {
                from_name: item.source.as_ref().and_then(|s| s.from_name.clone()),
                from_addr: item.source.as_ref().and_then(|s| s.from_addr.clone()),
                date: item.source.as_ref().and_then(|s| s.date),
                body: source_body,
                own: true,
                protection,
            }],
            instructions: if instruction.trim().is_empty() && !prev_text.trim().is_empty() {
                format!("Polish and improve this draft:\n{prev_text}")
            } else {
                instruction
            },
            ..DraftInput::default()
        };

        let ferris_bar = self.waiting_sheet.read(cx).ferris_bar();
        ferris_bar.update(cx, |b, cx| b.set_busy(true, cx));

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let cancel = CancellationToken::new();
        let cancel_guard = cancel.clone().drop_guard();
        let work = runtime.spawn(async move {
            let engine = DraftEngine::new(client, &model)
                .with_ai_policy(policy_gate)
                .with_target_locality(locality);
            let mut on_delta = |chunk: &str| {
                let _ = tx.send(chunk.to_owned());
            };
            engine.draft_nudge(&input, &mut on_delta, &cancel).await
        });

        let db = self.services.db().clone();
        self.waiting_ferris_task = Some(cx.spawn(async move |shell, cx| {
            let _guard = cancel_guard;
            let mut streamed = String::new();
            while let Some(chunk) = rx.recv().await {
                streamed.push_str(&chunk);
                let live = streamed.clone();
                let _ = shell.update(cx, |shell, cx| {
                    let editor = shell.waiting_sheet.read(cx).editor();
                    editor.update(cx, |ed, cx| {
                        ed.set_document(RichDocument::from_plain_text(&live), cx);
                    });
                });
            }
            let outcome = work.await;
            let _ = shell.update(cx, |shell, cx| {
                let bar = shell.waiting_sheet.read(cx).ferris_bar();
                match outcome {
                    Ok(Ok(final_text)) => {
                        let cleaned = final_text.trim().to_owned();
                        let editor = shell.waiting_sheet.read(cx).editor();
                        editor.update(cx, |ed, cx| {
                            ed.set_document(RichDocument::from_plain_text(&cleaned), cx);
                        });
                        bar.update(cx, |b, cx| {
                            b.set_busy(false, cx);
                            b.set_written(true, cx);
                        });
                        shell
                            .waiting_sheet
                            .update(cx, |s, cx| s.sync_ferris_has_text(cx));
                        let _ = db.write(move |tx| {
                            repos::cache_nudge_draft(tx, message_id, &cleaned)
                                .map_err(DbError::into_rusqlite)
                        });
                    }
                    _ => {
                        // Restore pre-Ferris snapshot on failure or policy block.
                        let editor = shell.waiting_sheet.read(cx).editor();
                        editor.update(cx, |ed, cx| {
                            ed.set_document(RichDocument::from_plain_text(&prev_text), cx);
                        });
                        bar.update(cx, |b, cx| b.set_busy(false, cx));
                        shell
                            .waiting_sheet
                            .update(cx, |s, cx| s.sync_ferris_has_text(cx));
                        shell.read_failed(cx);
                    }
                }
                shell.waiting_ferris_task = None;
            });
        }));
    }
}
