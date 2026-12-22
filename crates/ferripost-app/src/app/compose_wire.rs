//! Compose wiring: the send button enqueues a real outbox row (with the
//! configured undo window), undo-send cancels it atomically and restores the
//! draft, and drafts autosave/restore through the `drafts` table.
//!
//! The outbox row is the single source of truth for delivery — Wave 5D's
//! `EventDrivenOutboxWorker` claims due rows and sends them; this module only
//! enqueues and cancels. The Message-ID is pre-generated (stable across
//! restarts) from OS randomness, matching `EventDrivenOutboxWorker::enqueue`.

use std::time::SystemTime;

use ferripost_core::AppError;
use ferripost_db::repos;
use ferripost_mail::outbox::OutboxPayload;
use gpui::Context;

use crate::composer::{
    CancelResult, ComposeSheet, ComposeSheetEvent, ComposerPhase, OutgoingDraft, PendingSend,
    RecipientField, ReplyScope, RestoredDraft, SendBlocker,
};
use crate::shell::{Shell, ShellView};

/// The domain part of an address (`user@example.com` → `example.com`).
pub(super) fn address_domain(address: &str) -> &str {
    address
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or("localhost")
}

/// Resolves one outgoing attachment to its raw bytes synchronously. `InMemory`
/// bytes are used directly; `File` sources are read from disk at send time;
/// `Forward` sources try `attachments.local_path` first and return `None` when
/// an async IMAP fetch is required (handled in `enqueue_send`).
fn resolve_attachment_bytes(
    attachment: &crate::composer::OutgoingAttachment,
    db: &ferripost_db::DbHandle,
) -> Option<Vec<u8>> {
    use crate::composer::attachments::AttachmentSource;
    match &attachment.source {
        AttachmentSource::InMemory { bytes } => Some(bytes.clone()),
        AttachmentSource::File { path } => std::fs::read(path).ok(),
        AttachmentSource::Forward { attachment_id } => {
            use rusqlite::OptionalExtension;
            let local_path: Option<String> = db
                .read(|conn| {
                    conn.query_row(
                        "SELECT local_path FROM attachments WHERE id = ?1",
                        [*attachment_id],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()
                })
                .ok()
                .flatten()
                .flatten();
            local_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .and_then(|p| std::fs::read(p).ok())
        }
    }
}

/// Builds the outbox payload from the compose draft. Attachments are resolved
/// to in-memory `OutboxAttachment` bytes (P1-7/P2 #16 — no temp-dir spool);
/// `in_reply_to`/`references` carry the reply threading (P1-7). Returns `None`
/// when any attachment's content cannot be resolved.
pub(super) fn outbox_payload(
    draft: &OutgoingDraft,
    db: &ferripost_db::DbHandle,
) -> Option<OutboxPayload> {
    let mut attachments = Vec::with_capacity(draft.attachments.len());
    for attachment in &draft.attachments {
        let bytes = resolve_attachment_bytes(attachment, db)?;
        attachments.push(ferripost_mail::outbox::OutboxAttachment::from_bytes(
            attachment.filename.clone(),
            attachment.mime_type.clone(),
            &bytes,
        ));
    }
    Some(OutboxPayload {
        encrypt: draft.encrypt.or_else(|| {
            matches!(
                draft.planned_security,
                crate::composer::PlannedSecurity::OpenPgpPq
                    | crate::composer::PlannedSecurity::OpenPgp
                    | crate::composer::PlannedSecurity::Smime
            )
            .then_some(true)
        }),
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        bcc: draft.bcc.clone(),
        subject: draft.subject.clone(),
        text_body: draft.text_body.clone(),
        html_body: (!draft.html_body.is_empty()).then(|| draft.html_body.clone()),
        reply_to_message_id: draft.reply_to_message_id,
        in_reply_to: None,
        references: Vec::new(),
        attachments,
    })
}

impl Shell {
    /// Subscribes to the compose sheet: Send enqueues a real outbox row,
    /// Discard returns to the inbox and deletes any saved draft (P1-17
    /// wiring). The undo-send handler is reachable from the shell's
    /// keyboard cascade and the inbox undo button.
    pub(crate) fn connect_compose(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.compose_sheet, |shell, sheet, event, cx| match event {
            ComposeSheetEvent::PickAttachments => {
                if shell.pick_compose_attachments(cx).is_err() {
                    shell.read_failed(cx);
                }
            }
            ComposeSheetEvent::Send(draft) => shell.enqueue_send(sheet, draft, cx),
            ComposeSheetEvent::Discard(key) => {
                shell.delete_saved_draft(key, cx);
                shell.set_view(ShellView::Inbox, cx);
            }
            // Ferris/dictation events are handled by the shell's AI wiring; the
            // compose wire only forwards Send/Discard/PickAttachments.
            ComposeSheetEvent::FerrisAsk { .. }
            | ComposeSheetEvent::FerrisUndo { .. }
            | ComposeSheetEvent::FerrisTryAgain { .. }
            | ComposeSheetEvent::DictateRequested => {}
        })
        .detach();
    }

    pub(crate) fn new_compose(&mut self, cx: &mut Context<Self>) {
        if self.overlay_active(cx) {
            return;
        }
        if matches!(
            self.compose_sheet.read(cx).phase(),
            ComposerPhase::Idle | ComposerPhase::Sending
        ) {
            self.start_compose(RestoredDraft::default(), None, cx);
        } else {
            // Resume the current unsent message without losing files or recipients.
            self.set_view(ShellView::Compose, cx);
        }
    }

    fn start_compose(
        &mut self,
        mut draft: RestoredDraft,
        parent: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let key = draft
            .thread_key
            .as_deref()
            .unwrap_or(crate::composer::NEW_MESSAGE_SLOT);
        let mut forward_atts: Vec<crate::composer::OutgoingAttachment> = Vec::new();
        let mut parent = parent;
        if key == crate::composer::NEW_MESSAGE_SLOT
            && draft.text_body.is_empty()
            && draft.to.is_empty()
            && draft.subject.is_empty()
        {
            if let Ok(Some(persisted)) =
                super::compose_assist::load_new_compose_draft_json(self.services.db())
            {
                draft.account_id = persisted.account_id;
                draft.to = persisted.to;
                draft.cc = persisted.cc;
                draft.bcc = persisted.bcc;
                draft.subject = persisted.subject;
                draft.text_body = persisted.body;
                draft.html_body = persisted.html;
                if parent.is_none() {
                    parent = persisted.reply_to_message_id;
                }
                forward_atts = persisted
                    .forward_attachments
                    .into_iter()
                    .map(|f| {
                        crate::composer::OutgoingAttachment::forward(
                            format!("fwd-{}", f.attachment_id),
                            f.filename,
                            f.mime_type,
                            f.size_bytes,
                            f.attachment_id,
                        )
                    })
                    .collect();
            } else if let Ok(Some(saved)) = self.load_saved_draft(key) {
                draft.text_body = saved.text;
                draft.html_body = saved.html;
            }
        } else if draft.text_body.is_empty() {
            match self.load_saved_draft(key) {
                Ok(Some(saved)) => {
                    draft.text_body = saved.text;
                    draft.html_body = saved.html;
                }
                Ok(None) => {}
                Err(_) => {
                    self.read_failed(cx);
                    return;
                }
            }
        }
        self.compose_sheet.update(cx, |sheet, cx| {
            if let Some(id) = sheet.send_queue().pending().map(|p| p.outbox_id) {
                sheet.finish_undo_window(id, cx);
            }
            sheet.start_draft(draft, parent, cx);
            if !forward_atts.is_empty() {
                sheet.add_attachments(forward_atts, cx);
            }
        });
        self.load_active_compose_signature(cx);
        self.set_view(ShellView::Compose, cx);
    }

    pub(crate) fn inbox_selection(&self, cx: &gpui::App) -> Option<String> {
        if self.view(cx) != ShellView::Inbox || self.overlay_active(cx) {
            return None;
        }
        self.inbox_list.read(cx).selected_key.clone()
    }

    pub(crate) fn compose_from_thread(
        &mut self,
        scope: Option<ReplyScope>,
        cx: &mut Context<Self>,
    ) {
        use crate::composer::{
            ForwardMessage, ReplyMessage, compute_reply_recipients, forward_body, forward_subject,
        };
        let Some(key) = self.inbox_selection(cx) else {
            return;
        };
        if !matches!(
            self.compose_sheet.read(cx).phase(),
            ComposerPhase::Idle | ComposerPhase::Sending
        ) {
            // Never replace a live draft in response to a menu shortcut.
            self.set_view(ShellView::Compose, cx);
            return;
        }
        let Ok(rows) = self
            .services
            .db()
            .read_err(|conn| repos::get_thread_messages(conn, &key, true, false, true, &[]))
        else {
            self.read_failed(cx);
            return;
        };
        let Some(last) = rows.last() else { return };
        if let Some(scope) = scope {
            let messages: Vec<_> = rows
                .iter()
                .filter(|row| row.account_id == last.account_id)
                .map(|row| ReplyMessage {
                    id: row.id,
                    from_addr: row.from_addr.clone(),
                    to: row.to.iter().map(|r| r.address.clone()).collect(),
                    cc: row.cc.iter().map(|r| r.address.clone()).collect(),
                    reply_to: row.reply_to.iter().map(|r| r.address.clone()).collect(),
                    subject: row.subject.clone(),
                })
                .collect();
            let own: Vec<_> = self.accounts.iter().map(|a| a.email.clone()).collect();
            let Some(reply) = compute_reply_recipients(&messages, &own, scope) else {
                return;
            };
            self.start_compose(
                RestoredDraft {
                    account_id: Some(last.account_id),
                    thread_key: Some(key),
                    to: reply.to,
                    cc: reply.cc,
                    subject: reply.subject,
                    ..Default::default()
                },
                Some(reply.reply_to_message_id),
                cx,
            );
        } else {
            let message = ForwardMessage {
                from_name: last.from_name.clone(),
                from_addr: last.from_addr.clone(),
                to: last
                    .to
                    .iter()
                    .map(|r| (r.name.clone(), r.address.clone()))
                    .collect(),
                cc: last
                    .cc
                    .iter()
                    .map(|r| (r.name.clone(), r.address.clone()))
                    .collect(),
                subject: last.subject.clone(),
                body_text: last.body_text.clone(),
                body_html: last.body_html.clone(),
                ..Default::default()
            };
            let draft = RestoredDraft {
                account_id: Some(last.account_id),
                subject: forward_subject(last.subject.as_deref()),
                text_body: forward_body(&message, self.state.read(cx).language),
                ..Default::default()
            };
            let forward_attachments: Vec<crate::composer::OutgoingAttachment> = self
                .services
                .db()
                .read(|conn| {
                    let mut stmt = conn.prepare(
                        "SELECT id, filename, mime_type, size FROM attachments
                         WHERE message_id = ?1 AND (content_id IS NULL OR content_id = '')
                         ORDER BY id",
                    )?;
                    let rows = stmt
                        .query_map([last.id], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, Option<String>>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, Option<i64>>(3)?,
                            ))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                })
                .unwrap_or_default()
                .into_iter()
                .map(|(id, filename, mime_type, size)| {
                    crate::composer::OutgoingAttachment::forward(
                        format!("fwd-{id}"),
                        filename.unwrap_or_else(|| format!("attachment-{id}")),
                        mime_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
                        size.unwrap_or(0).max(0) as u64,
                        id,
                    )
                })
                .collect();
            self.start_compose(draft, None, cx);
            if !forward_attachments.is_empty() {
                self.compose_sheet.update(cx, |sheet, cx| {
                    sheet.add_attachments(forward_attachments, cx)
                });
            }
        }
    }

    /// Persists the active compose draft: `NEW_MESSAGE_SLOT` stores the full
    /// `ComposeDraft` schema (accountId, to/cc/bcc, subject, body, html,
    /// forwardAttachments) in `settings["compose.draft"]` plus mirrors the
    /// body into `drafts`; per-thread drafts persist in `drafts`.
    pub(crate) fn save_compose_draft(&mut self, cx: &mut Context<Self>) {
        let sheet = self.compose_sheet.read(cx);
        if matches!(sheet.phase(), ComposerPhase::Sending | ComposerPhase::Idle) {
            return;
        }
        let key = sheet.draft_key().to_owned();
        let editor = sheet.editor();
        let document = editor.read(cx).document();
        let text = document.to_plain_text().to_owned();
        let html = document.to_safe_html();
        if key == crate::composer::NEW_MESSAGE_SLOT {
            use crate::composer::attachments::AttachmentSource;
            let account_id = sheet.from_picker().read(cx).selected_id();
            let to = sheet
                .recipient_input(RecipientField::To)
                .read(cx)
                .all_addresses();
            let cc = sheet
                .recipient_input(RecipientField::Cc)
                .read(cx)
                .all_addresses();
            let bcc = sheet
                .recipient_input(RecipientField::Bcc)
                .read(cx)
                .all_addresses();
            let subject = sheet.subject().to_owned();
            let forward_attachments: Vec<super::compose_assist::PersistedForwardAttachment> = sheet
                .attachments()
                .iter()
                .filter_map(|att| match att.source {
                    AttachmentSource::Forward { attachment_id } => {
                        Some(super::compose_assist::PersistedForwardAttachment {
                            attachment_id,
                            filename: att.filename.clone(),
                            mime_type: att.mime_type.clone(),
                            size_bytes: att.size_bytes,
                        })
                    }
                    _ => None,
                })
                .collect();
            let persisted = super::compose_assist::PersistedComposeDraft {
                account_id,
                to,
                cc,
                bcc,
                subject,
                body: text.clone(),
                html: html.clone(),
                reply_to_message_id: None,
                forward_attachments,
            };
            let _ =
                super::compose_assist::save_new_compose_draft_json(self.services.db(), &persisted);
        }
        if text.is_empty() {
            self.delete_saved_draft(&key, cx);
        } else {
            self.save_active_draft(&key, &text, &html, cx);
        }
    }

    /// Enqueues the outgoing draft in the outbox with the configured undo
    /// window, deletes any saved draft for the thread, and starts the
    /// undo-send countdown on the sheet.
    fn enqueue_send(
        &mut self,
        sheet: gpui::Entity<ComposeSheet>,
        draft: &OutgoingDraft,
        cx: &mut Context<Self>,
    ) {
        // The account must still exist — a disconnected account cannot send.
        let Some(account_id) = draft.account_id else {
            sheet.update(cx, |sheet, cx| {
                sheet.block(SendBlocker::DeliveryUnavailable, cx)
            });
            return;
        };
        if !self.accounts.iter().any(|a| a.id == account_id) {
            sheet.update(cx, |sheet, cx| {
                sheet.block(SendBlocker::DeliveryUnavailable, cx)
            });
            return;
        }
        if let Some(payload) = outbox_payload(draft, self.services.db()) {
            self.finish_enqueue_send(sheet, draft, account_id, payload, cx);
            return;
        }
        // If any Forward attachment isn't cached on disk, resolve asynchronously
        // via IMAP `fetch_raw` + `RichMimeParser::extract_attachment`.
        let has_forward = draft.attachments.iter().any(|a| {
            matches!(
                a.source,
                crate::composer::attachments::AttachmentSource::Forward { .. }
            )
        });
        let Some(rt) = has_forward.then(|| self.services.tokio()).flatten() else {
            sheet.update(cx, |sheet, cx| sheet.block(SendBlocker::SendFailed, cx));
            return;
        };
        let services = self.services.clone();
        let mut draft_owned = draft.clone();
        let attachments = draft_owned.attachments.clone();
        let work = rt.spawn(async move {
            super::compose_assist::resolve_forward_attachments_async(&services, attachments).await
        });
        cx.spawn(async move |shell, cx| {
            let resolved = work.await;
            let _ = shell.update(cx, |shell, cx| match resolved {
                Ok(Ok(atts)) => {
                    draft_owned.attachments = atts;
                    if let Some(payload) = outbox_payload(&draft_owned, shell.services.db()) {
                        shell.finish_enqueue_send(sheet, &draft_owned, account_id, payload, cx);
                    } else {
                        sheet.update(cx, |s, cx| s.block(SendBlocker::SendFailed, cx));
                    }
                }
                Ok(Err(blocker)) => {
                    sheet.update(cx, |s, cx| s.block(blocker, cx));
                }
                Err(_) => {
                    sheet.update(cx, |s, cx| s.block(SendBlocker::SendFailed, cx));
                }
            });
        })
        .detach();
    }

    fn finish_enqueue_send(
        &mut self,
        sheet: gpui::Entity<ComposeSheet>,
        draft: &OutgoingDraft,
        account_id: i64,
        mut payload: OutboxPayload,
        cx: &mut Context<Self>,
    ) {
        let draft_key = sheet.read(cx).draft_key().to_owned();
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
                    address_domain(&draft.from_addr),
                    false,
                    Some(&draft_key),
                )
                .map_err(|_| rusqlite::Error::InvalidQuery)
        });
        let Ok((outbox_id, send_at_ms, notify_outbox)) = result else {
            sheet.update(cx, |sheet, cx| sheet.block(SendBlocker::SendFailed, cx));
            self.read_failed(cx);
            return;
        };
        if draft_key == crate::composer::NEW_MESSAGE_SLOT {
            let _ = super::compose_assist::clear_new_compose_draft_json(self.services.db());
        }
        notify_outbox.notify_one();
        // The undo-send countdown on the sheet: clicking Undo cancels the
        // queued row and restores the draft into the composer.
        let send_at = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(send_at_ms as u64);
        let editor = sheet.read(cx).editor();
        let document = editor.read(cx).document();
        let restored = RestoredDraft {
            thread_key: draft.thread_key.clone(),
            account_id: Some(account_id),
            to: draft.to.clone(),
            cc: draft.cc.clone(),
            bcc: draft.bcc.clone(),
            subject: draft.subject.clone(),
            text_body: document.to_plain_text().to_owned(),
            html_body: document.to_safe_html(),
            attachment_keys: Vec::new(),
        };
        let pending = PendingSend {
            outbox_id,
            send_at,
            account_id,
            from_addr: draft.from_addr.clone(),
            subject: draft.subject.clone(),
            to: draft.to.clone(),
            archive: None,
            draft: restored,
        };
        sheet.update(cx, |sheet, cx| {
            sheet.begin_send(pending, SystemTime::now(), cx)
        });
        let delay = send_at
            .duration_since(SystemTime::now())
            .unwrap_or_default();
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(delay).await;
            let _ = shell.update(cx, |shell, cx| {
                shell
                    .compose_sheet
                    .update(cx, |sheet, cx| sheet.finish_undo_window(outbox_id, cx));
                cx.notify();
            });
        })
        .detach();
        self.set_view(ShellView::Inbox, cx);
        cx.notify();
    }

    /// Cancels the pending send inside the undo window: the outbox row is
    /// atomically marked canceled and the draft restored into the composer.
    ///
    /// Returns whether there was a send to stop.
    /// Called from the undo toast button (wired in Wave 5D) and exercised by
    /// the wiring tests.
    pub(crate) fn undo_send(&mut self, cx: &mut Context<Self>) -> bool {
        let now = SystemTime::now();
        let queue = self.compose_sheet.read(cx).send_queue();
        let Some(pending) = queue.pending().filter(|p| now < p.send_at) else {
            return false;
        };
        let id = pending.outbox_id;
        let canceled = self.services.db().write(|tx| {
            repos::cancel_outbox_atomic(tx, id).map_err(ferripost_db::DbError::into_rusqlite)
        });
        if !matches!(canceled, Ok(Some(_))) {
            // Never reopen a send that the worker has already claimed.
            self.read_failed(cx);
            return true;
        }
        if let CancelResult::Undone(_) = self
            .compose_sheet
            .update(cx, |sheet, cx| sheet.undo_send(now, cx))
        {
            self.set_view(ShellView::Compose, cx);
        }
        cx.notify();
        true
    }

    /// Saves the active draft for a thread (autosave).
    pub(crate) fn save_active_draft(
        &mut self,
        thread_key: &str,
        text: &str,
        html: &str,
        cx: &mut Context<Self>,
    ) {
        let key = thread_key.to_owned();
        let text = text.to_owned();
        let html = html.to_owned();
        let now_ms = chrono::Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            repos::upsert_draft(tx, &key, &text, &html, now_ms)
                .map_err(ferripost_db::DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }

    /// Loads the saved draft for a thread, if any.
    ///
    /// Called when opening a thread with a saved draft (wired in Wave 5D)
    /// and exercised by the wiring tests.
    pub(crate) fn load_saved_draft(
        &self,
        thread_key: &str,
    ) -> Result<Option<repos::DraftRecord>, AppError> {
        self.services
            .db()
            .read(|conn| {
                repos::get_draft(conn, thread_key).map_err(ferripost_db::DbError::into_rusqlite)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Deletes the saved draft for a thread.
    ///
    /// Called when a draft is discarded (wired in Wave 5D) and exercised by
    /// the wiring tests.
    pub(crate) fn delete_saved_draft(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        if thread_key == crate::composer::NEW_MESSAGE_SLOT {
            let _ = super::compose_assist::clear_new_compose_draft_json(self.services.db());
        }
        let key = thread_key.to_owned();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            repos::delete_draft(tx, &key).map_err(ferripost_db::DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }

    /// Applies the FROM autopilot: the account last used with the first
    /// recipient (contact history) becomes the sender, unless the user
    /// already picked one manually. Returns true when the visible account
    /// changed (the caller shows the autopilot note for
    /// `composer::FROM_AUTOPILOT_NOTE_MS`).
    ///
    /// Called when the first recipient is committed (the shell's
    /// recipient-input change handler owns that trigger).
    #[allow(dead_code)]
    pub(crate) fn apply_from_autopilot(&mut self, cx: &mut Context<Self>) -> bool {
        let sheet = self.compose_sheet.read(cx);
        let to = sheet.recipient_input(RecipientField::To);
        let first = to
            .read(cx)
            .all_addresses()
            .first()
            .cloned()
            .unwrap_or_default();
        if first.is_empty() {
            return false;
        }
        let preferred = self
            .services
            .db()
            .read_err(|conn| repos::preferred_account_for_contact(conn, &first))
            .ok()
            .flatten();
        let picker = sheet.from_picker();
        picker.update(cx, |picker, cx| picker.apply_autopilot(preferred, cx))
    }

    /// Refreshes the autocomplete suggestions of a recipient field from the
    /// contact history (`repos::suggest_contacts`). Own addresses never
    /// appear; results are ranked sent-first, then weight, then recency.
    ///
    /// Called by the shell's recipient-input change handler (wired in the
    /// shell layer, which owns the focus/keyboard cascade).
    #[allow(dead_code)]
    pub(crate) fn update_recipient_suggestions(
        &mut self,
        field: RecipientField,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        if query.trim().is_empty() {
            return;
        }
        let suggestions: Vec<ferripost_db::repos::ContactSuggestion> = self
            .services
            .db()
            .read_err(|conn| repos::suggest_contacts(conn, query, 8))
            .unwrap_or_default();
        let addresses: Vec<String> = suggestions
            .into_iter()
            .map(|s| match s.name {
                Some(name) if !name.trim().is_empty() => format!("{} <{}>", name.trim(), s.addr),
                _ => s.addr,
            })
            .collect();
        let input = self.compose_sheet.read(cx).recipient_input(field);
        input.update(cx, |input, cx| input.set_suggestions(addresses, cx));
    }

    /// Picks attachments through the bounded platform picker into the
    /// compose sheet. P2 #16: bytes stay IN MEMORY (`AttachmentSource::InMemory`)
    /// — the old world-readable `temp_dir()/ferripost-attach-<pid>` spooling is
    /// gone. Returns how many were added.
    pub(crate) fn pick_compose_attachments(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<usize, AppError> {
        use crate::composer::attachments::{OutgoingAttachment, total_bytes};
        static PICK_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let existing = self.compose_sheet.read(cx).attachments();
        let cap = usize::try_from(total_bytes(existing)).map_err(|_| AppError::InvalidInput)?;
        let picked = self
            .services
            .file_picker()
            .pick_attachments(existing.len(), cap)?;
        let stamp = PICK_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let offered: Vec<OutgoingAttachment> = picked
            .into_iter()
            .enumerate()
            .map(|(index, attachment)| {
                OutgoingAttachment::in_memory(
                    format!("picked-{stamp}-{index}"),
                    attachment.filename,
                    attachment.mime_type,
                    attachment.bytes,
                )
            })
            .collect();
        let added = offered.len();
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.add_attachments(offered, cx));
        Ok(added)
    }

    /// Loads the active account's structured signature (`settings["sig.<id>"]`,
    /// falling back to `accounts.signature`) into `ComposeSheet`.
    pub(crate) fn load_active_compose_signature(&mut self, cx: &mut Context<Self>) {
        let account_id = self
            .compose_sheet
            .read(cx)
            .from_picker()
            .read(cx)
            .selected_id()
            .or_else(|| self.accounts.first().map(|a| a.id));
        let Some(account_id) = account_id else {
            return;
        };
        let sig = self.load_signature_for_account(account_id);
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.set_signature(sig, cx));
    }

    /// Reads `settings["sig.<account_id>"]` (falling back to `accounts.signature`)
    /// and converts it into a [`crate::composer::SignatureConfig`].
    pub(crate) fn load_signature_for_account(
        &self,
        account_id: i64,
    ) -> Option<crate::composer::SignatureConfig> {
        let key = format!("sig.{account_id}");
        let raw_json = self
            .services
            .db()
            .read_err(|conn| repos::get_setting(conn, &key))
            .ok()
            .flatten();
        let fallback = self
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .and_then(|a| a.signature.clone());
        let cfg = raw_json
            .as_deref()
            .and_then(ferripost_core::parse_signature_config)
            .or_else(|| {
                fallback
                    .as_deref()
                    .and_then(ferripost_core::parse_signature_config)
            })?;
        Some(signature_config_to_composer(&cfg))
    }
}

pub(crate) fn signature_config_to_composer(
    cfg: &ferripost_core::SignatureConfig,
) -> crate::composer::SignatureConfig {
    use crate::composer::{
        SignatureBlock, SignatureConfig, SignatureImage, SignatureImagePos, SignatureImageShape,
    };
    use crate::theme::parse_hex_color;
    let blocks = cfg
        .blocks
        .iter()
        .map(|k| SignatureBlock::from_key(k))
        .collect();
    let image = if cfg.img {
        cfg.img_data
            .as_deref()
            .and_then(ferripost_core::decode_data_uri)
            .map(|(mime, bytes)| SignatureImage {
                shape: match cfg.img_shape {
                    ferripost_core::SignatureImageShape::Circle => SignatureImageShape::Circle,
                    ferripost_core::SignatureImageShape::Rect => SignatureImageShape::Rect,
                    ferripost_core::SignatureImageShape::Rounded => SignatureImageShape::Rounded,
                },
                pos: match cfg.img_pos {
                    ferripost_core::SignatureImagePos::Top => SignatureImagePos::Top,
                    ferripost_core::SignatureImagePos::Bottom => SignatureImagePos::Bottom,
                    ferripost_core::SignatureImagePos::Left => SignatureImagePos::Left,
                },
                width: if cfg.img_width > 0 { cfg.img_width } else { 64 },
                height: if cfg.img_height > 0 {
                    cfg.img_height
                } else {
                    64
                },
                padding: cfg.img_padding,
                border: cfg.img_border,
                background: cfg.img_background.as_deref().and_then(parse_hex_color),
                mime_type: mime,
                bytes,
            })
    } else {
        None
    };
    SignatureConfig {
        blocks,
        values: cfg.values.clone(),
        image,
    }
}
