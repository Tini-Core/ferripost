//! Event-driven outbox worker wired to [`SmtpTransport`] (Review 3 P1-4 / P2 #3).
//!
//! Uses `tokio::time::sleep_until(next_due)` woken by a `tokio::sync::Notify`
//! on enqueue/cancel/send_now — ZERO polling.
//!
//! Wiring & hardening:
//! - [`smtp_send_callback`] is the ONE canonical bridge from any
//!   [`SmtpTransport`] (including [`crate::smtp::WireSmtpTransport`]) into the
//!   outbox worker, preserving [`SendFailure`] (`DeliveryPhase::PreData` vs
//!   `DeliveryPhase::PostData` -> `Unknown`).
//! - [`EventDrivenOutboxWorker::with_wired_sender`] wires an `Arc<DbHandle>` +
//!   `SendCallback` so [`crate::OutboxWorker::drain`] is a real working path.
//! - `recover_interrupted` runs before claiming any work; exactly ONE row is
//!   claimed at a time.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use ferripost_core::{AccountId, AppError, ServiceFuture};
use ferripost_db::DbHandle;
use ferripost_db::repos::drafts_outbox as outbox_repo;
use rusqlite::Connection;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub use crate::smtp::{DeliveryPhase, SendErrorKind, SendFailure, SendFailureKind};
use crate::smtp::{OutgoingEnvelope, SmtpConfig, SmtpTransport};

/// Maximum send attempts (incl. the first) on transient errors.
pub const MAX_SEND_ATTEMPTS: i64 = 5;
/// Base retry delay (30 s, doubling per attempt).
pub const RETRY_BASE_MS: i64 = 30_000;
/// Default undo window in seconds.
pub const DEFAULT_UNDO_SECONDS: u64 = 30;
/// Maximum undo window in seconds.
pub const MAX_UNDO_SECONDS: u64 = 120;

/// Backoff before the next attempt: 30 s, 60 s, 120 s, 240 s.
pub fn retry_delay_ms(attempts: i64) -> i64 {
    RETRY_BASE_MS.saturating_mul(1i64 << (attempts - 1).clamp(0, 20))
}

/// Clamp the undo window to 0..=120 seconds (default 30).
pub fn clamp_undo_seconds(secs: u64) -> u64 {
    secs.min(MAX_UNDO_SECONDS)
}

/// A file attachment for an outgoing message. `Debug` is manually redacted
/// to print only filename, MIME type and byte count — never the base64
/// content (P1-7).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct OutboxAttachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes_b64: String,
}

impl OutboxAttachment {
    pub fn from_bytes(filename: String, mime_type: String, bytes: &[u8]) -> Self {
        Self {
            filename,
            mime_type,
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }
}

impl std::fmt::Debug for OutboxAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let byte_count = base64::engine::general_purpose::STANDARD
            .decode(self.bytes_b64.as_bytes())
            .map(|b| b.len())
            .unwrap_or(0);
        f.debug_struct("OutboxAttachment")
            .field("filename", &self.filename)
            .field("mime_type", &self.mime_type)
            .field("byte_count", &byte_count)
            .finish()
    }
}

/// The outbox payload. New fields use
/// `#[serde(default)]` so existing JSON rows still deserialize.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OutboxPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypt: Option<bool>,
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    pub subject: String,
    #[serde(rename = "textBody")]
    pub text_body: String,
    #[serde(rename = "htmlBody", skip_serializing_if = "Option::is_none")]
    pub html_body: Option<String>,
    #[serde(rename = "replyToMessageId", skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<OutboxAttachment>,
}

/// Prepared wire delivery produced by the account/security builder for one
/// outbox row.
pub struct PreparedDelivery {
    pub config: SmtpConfig,
    pub envelope: OutgoingEnvelope,
    pub raw_wire_message: Vec<u8>,
}

/// The future returned by the send callback: `Result<(), SendFailure>`.
pub type SendFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), SendFailure>> + Send>>;

/// The send callback signature: `(account_id, outbox_id, payload, message_id)`.
pub type SendCallback =
    Arc<dyn Fn(i64, i64, &OutboxPayload, Option<&str>) -> SendFuture + Send + Sync>;

/// Reference to the SMTP transport used by the outbox send callback.
pub type SharedSmtpTransport = Arc<dyn SmtpTransport>;

/// Single canonical constructor wiring an [`SmtpTransport`] (such as
/// [`crate::smtp::WireSmtpTransport`]) into a [`SendCallback`] without erasing
/// [`SendFailure`] or [`DeliveryPhase`].
pub fn smtp_send_callback<P>(
    transport: SharedSmtpTransport,
    cancel: CancellationToken,
    prepare: P,
) -> SendCallback
where
    P: Fn(i64, i64, &OutboxPayload, Option<&str>) -> Result<PreparedDelivery, SendFailure>
        + Send
        + Sync
        + 'static,
{
    let prepare = Arc::new(prepare);
    Arc::new(move |account_id, outbox_id, payload, message_id| {
        let transport = Arc::clone(&transport);
        let cancel = cancel.clone();
        let prepared = prepare(account_id, outbox_id, payload, message_id);
        Box::pin(async move {
            let delivery = prepared?;
            transport
                .send_mail(
                    &delivery.config,
                    &delivery.envelope,
                    &delivery.raw_wire_message,
                    &cancel,
                )
                .await
                .map(|_| ())
        })
    })
}

/// Event-driven outbox worker.
pub struct EventDrivenOutboxWorker {
    notify: Arc<Notify>,
    cancel: CancellationToken,
    undo_seconds: u64,
    wired: Option<(Arc<DbHandle>, SendCallback)>,
}

impl std::fmt::Debug for EventDrivenOutboxWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventDrivenOutboxWorker")
            .field("undo_seconds", &self.undo_seconds)
            .field("wired", &self.wired.is_some())
            .finish_non_exhaustive()
    }
}

impl EventDrivenOutboxWorker {
    pub fn new(undo_seconds: u64) -> Self {
        Self {
            notify: Arc::new(Notify::new()),
            cancel: CancellationToken::new(),
            undo_seconds: clamp_undo_seconds(undo_seconds),
            wired: None,
        }
    }

    /// Constructs a wired outbox worker bound to a shared [`DbHandle`] and a
    /// [`SendCallback`] (typically produced by [`smtp_send_callback`]).
    pub fn with_wired_sender(undo_seconds: u64, db: Arc<DbHandle>, send: SendCallback) -> Self {
        Self {
            notify: Arc::new(Notify::new()),
            cancel: CancellationToken::new(),
            undo_seconds: clamp_undo_seconds(undo_seconds),
            wired: Some((db, send)),
        }
    }

    pub fn notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Enqueue a mail. Pre-generates a stable `<uuid@domain>` Message-ID.
    pub fn enqueue(
        &self,
        db: &Connection,
        account_id: i64,
        payload: &OutboxPayload,
        domain: &str,
        immediate: bool,
    ) -> Result<(i64, i64), AppError> {
        let now_ms = now_ms();
        let send_at = if immediate {
            now_ms
        } else {
            now_ms + (self.undo_seconds as i64 * 1000)
        };
        let message_id = format!("<{}@{}>", uuid::Uuid::new_v4(), domain);
        let payload_json = serde_json::to_string(payload).map_err(|_| AppError::InvalidInput)?;
        let id = outbox_repo::enqueue_outbox(db, account_id, &payload_json, send_at, &message_id)
            .map_err(|_| AppError::Unavailable)?;
        self.notify.notify_one();
        Ok((id, send_at))
    }

    /// Enqueue a mail inside an open transaction, optionally deleting a
    /// draft in the SAME transaction (P1-5). Returns `(outbox_id, send_at,
    /// wake_handle)` — the caller MUST call `wake_handle.notify_one()`
    /// AFTER the transaction commits so the worker wakes immediately
    /// (notifying inside the transaction would fire on rollback too).
    pub fn enqueue_in_tx(
        &self,
        tx: &Connection,
        account_id: i64,
        payload: &OutboxPayload,
        domain: &str,
        immediate: bool,
        delete_draft_thread_key: Option<&str>,
    ) -> Result<(i64, i64, Arc<Notify>), AppError> {
        let now_ms = now_ms();
        let send_at = if immediate {
            now_ms
        } else {
            now_ms + (self.undo_seconds as i64 * 1000)
        };
        let message_id = format!("<{}@{}>", uuid::Uuid::new_v4(), domain);
        let payload_json = serde_json::to_string(payload).map_err(|_| AppError::InvalidInput)?;
        let id = outbox_repo::enqueue_outbox(tx, account_id, &payload_json, send_at, &message_id)
            .map_err(|_| AppError::Unavailable)?;
        if let Some(thread_key) = delete_draft_thread_key {
            outbox_repo::delete_draft(tx, thread_key).map_err(|_| AppError::Unavailable)?;
        }
        // Deliberately NO notify here — the transaction may still roll back.
        Ok((id, send_at, Arc::clone(&self.notify)))
    }

    /// Atomically cancel a pending send.
    pub fn cancel(
        &self,
        db: &Connection,
        outbox_id: i64,
    ) -> Result<Option<(i64, OutboxPayload)>, AppError> {
        let result =
            outbox_repo::cancel_outbox_atomic(db, outbox_id).map_err(|_| AppError::Unavailable)?;
        self.notify.notify_one();
        match result {
            Some((account_id, payload_json)) => {
                let payload: OutboxPayload =
                    serde_json::from_str(&payload_json).map_err(|_| AppError::InvalidInput)?;
                Ok(Some((account_id, payload)))
            }
            None => Ok(None),
        }
    }

    /// End the undo window early ("Send now").
    pub fn send_now(&self, db: &Connection, outbox_id: i64) -> Result<bool, AppError> {
        let changed =
            outbox_repo::send_now(db, outbox_id, now_ms()).map_err(|_| AppError::Unavailable)?;
        if changed {
            self.notify.notify_one();
        }
        Ok(changed)
    }

    /// Recover rows that were `sending` at shutdown.
    pub fn recover_interrupted(
        &self,
        db: &Connection,
    ) -> Result<Vec<(i64, outbox_repo::OutboxState)>, AppError> {
        outbox_repo::recover_interrupted_outbox(db).map_err(|_| AppError::Unavailable)
    }

    /// Run the worker loop until cancelled over an `Arc<DbHandle>`.
    pub async fn run_with_handle(
        &self,
        db: Arc<DbHandle>,
        send: SendCallback,
    ) -> Result<(), AppError> {
        db.write_with(|tx| {
            outbox_repo::recover_interrupted_outbox(tx).map_err(|_| AppError::Unavailable)
        })
        .await?;

        loop {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let next_due = db
                .read_with(|conn| {
                    outbox_repo::next_due_timestamp(conn).map_err(|_| AppError::Unavailable)
                })
                .await?;

            match next_due {
                None => {
                    tokio::select! {
                        _ = self.cancel.cancelled() => return Ok(()),
                        _ = self.notify.notified() => continue,
                    }
                }
                Some(due_ms) => {
                    let now = now_ms();
                    if due_ms > now {
                        let wait = Duration::from_millis((due_ms - now) as u64);
                        tokio::select! {
                            _ = self.cancel.cancelled() => return Ok(()),
                            _ = self.notify.notified() => continue,
                            _ = tokio::time::sleep(wait) => {}
                        }
                    }
                    let claimed = db
                        .write_with(|tx| {
                            let mut rows = outbox_repo::claim_due_outbox(tx, now_ms(), 1)
                                .map_err(|_| AppError::Unavailable)?;
                            Ok::<_, AppError>(rows.pop())
                        })
                        .await?;
                    match claimed {
                        Some(row) => self.process_row_handle(&db, &send, row).await?,
                        None => {
                            tokio::select! {
                                _ = self.cancel.cancelled() => return Ok(()),
                                _ = self.notify.notified() => continue,
                            }
                        }
                    }
                }
            }
        }
    }

    /// Drain all currently-due rows once over an `Arc<DbHandle>`.
    pub async fn drain_once_handle(
        &self,
        db: &Arc<DbHandle>,
        send: &SendCallback,
    ) -> Result<(), AppError> {
        db.write_with(|tx| {
            outbox_repo::recover_interrupted_outbox(tx).map_err(|_| AppError::Unavailable)
        })
        .await?;
        loop {
            let claimed = db
                .write_with(|tx| {
                    let mut rows = outbox_repo::claim_due_outbox(tx, now_ms(), 1)
                        .map_err(|_| AppError::Unavailable)?;
                    Ok::<_, AppError>(rows.pop())
                })
                .await?;
            let Some(row) = claimed else {
                return Ok(());
            };
            self.process_row_handle(db, send, row).await?;
        }
    }

    async fn process_row_handle(
        &self,
        db: &Arc<DbHandle>,
        send: &SendCallback,
        row: outbox_repo::OutboxRecord,
    ) -> Result<(), AppError> {
        let payload: OutboxPayload = match serde_json::from_str(&row.payload_json) {
            Ok(p) => p,
            Err(_) => {
                let id = row.id;
                db.write_with(move |tx| {
                    outbox_repo::fail_outbox(tx, id, "malformed payload")
                        .map_err(|_| AppError::Unavailable)
                })
                .await?;
                return Ok(());
            }
        };

        match send(row.account_id, row.id, &payload, row.message_id.as_deref()).await {
            Ok(()) => {
                let id = row.id;
                db.write_with(move |tx| {
                    outbox_repo::mark_outbox_sent(tx, id).map_err(|_| AppError::Unavailable)
                })
                .await?;
            }
            Err(failure) => {
                let message: String = failure.message.chars().take(400).collect();
                let id = row.id;
                let attempts = row.attempts;
                match failure.kind {
                    SendFailureKind::Retry if attempts < MAX_SEND_ATTEMPTS => {
                        let delay = retry_delay_ms(attempts);
                        db.write_with(move |tx| {
                            outbox_repo::retry_outbox(tx, id, now_ms(), delay, &message)
                                .map_err(|_| AppError::Unavailable)
                        })
                        .await?;
                        self.notify.notify_one();
                    }
                    SendFailureKind::Unknown => {
                        db.write_with(move |tx| {
                            outbox_repo::mark_outbox_unknown(tx, id, &message)
                                .map_err(|_| AppError::Unavailable)
                        })
                        .await?;
                    }
                    _ => {
                        db.write_with(move |tx| {
                            outbox_repo::fail_outbox(tx, id, &message)
                                .map_err(|_| AppError::Unavailable)
                        })
                        .await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Run the worker loop until cancelled over an `Arc<Connection>` (tests).
    pub async fn run(&self, db: Arc<Connection>, send: SendCallback) -> Result<(), AppError> {
        self.recover_interrupted(&db)?;
        loop {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let next_due =
                outbox_repo::next_due_timestamp(&db).map_err(|_| AppError::Unavailable)?;

            match next_due {
                None => {
                    tokio::select! {
                        _ = self.cancel.cancelled() => return Ok(()),
                        _ = self.notify.notified() => continue,
                    }
                }
                Some(due_ms) => {
                    let now = now_ms();
                    if due_ms > now {
                        let wait = Duration::from_millis((due_ms - now) as u64);
                        tokio::select! {
                            _ = self.cancel.cancelled() => return Ok(()),
                            _ = self.notify.notified() => continue,
                            _ = tokio::time::sleep(wait) => {}
                        }
                    }
                    let claimed = self.claim_one(&db)?;
                    match claimed {
                        Some(row) => self.process_row(&db, &send, row).await?,
                        None => {
                            tokio::select! {
                                _ = self.cancel.cancelled() => return Ok(()),
                                _ = self.notify.notified() => continue,
                            }
                        }
                    }
                }
            }
        }
    }

    fn claim_one(&self, db: &Connection) -> Result<Option<outbox_repo::OutboxRecord>, AppError> {
        let mut claimed =
            outbox_repo::claim_due_outbox(db, now_ms(), 1).map_err(|_| AppError::Unavailable)?;
        Ok(claimed.pop())
    }

    async fn process_row(
        &self,
        db: &Connection,
        send: &SendCallback,
        row: outbox_repo::OutboxRecord,
    ) -> Result<(), AppError> {
        let payload: OutboxPayload = match serde_json::from_str(&row.payload_json) {
            Ok(p) => p,
            Err(_) => {
                outbox_repo::fail_outbox(db, row.id, "malformed payload")
                    .map_err(|_| AppError::Unavailable)?;
                return Ok(());
            }
        };

        match send(row.account_id, row.id, &payload, row.message_id.as_deref()).await {
            Ok(()) => {
                outbox_repo::mark_outbox_sent(db, row.id).map_err(|_| AppError::Unavailable)?;
            }
            Err(failure) => {
                let message = failure.message.chars().take(400).collect::<String>();
                match failure.kind {
                    SendFailureKind::Retry if row.attempts < MAX_SEND_ATTEMPTS => {
                        let delay = retry_delay_ms(row.attempts);
                        outbox_repo::retry_outbox(db, row.id, now_ms(), delay, &message)
                            .map_err(|_| AppError::Unavailable)?;
                        self.notify.notify_one();
                    }
                    SendFailureKind::Unknown => {
                        outbox_repo::mark_outbox_unknown(db, row.id, &message)
                            .map_err(|_| AppError::Unavailable)?;
                    }
                    _ => {
                        outbox_repo::fail_outbox(db, row.id, &message)
                            .map_err(|_| AppError::Unavailable)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Drain once over a bare `&Connection` (tests).
    pub async fn drain_once(&self, db: &Connection, send: SendCallback) -> Result<(), AppError> {
        self.recover_interrupted(db)?;
        loop {
            let Some(row) = self.claim_one(db)? else {
                return Ok(());
            };
            self.process_row(db, &send, row).await?;
        }
    }
}

impl crate::OutboxWorker for EventDrivenOutboxWorker {
    fn drain(&self, _account: AccountId) -> ServiceFuture<'_, ()> {
        let Some((db, send)) = self.wired.as_ref() else {
            return Box::pin(std::future::ready(Err(AppError::Unavailable)));
        };
        let db = Arc::clone(db);
        let send = Arc::clone(send);
        Box::pin(async move { self.drain_once_handle(&db, &send).await })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "outbox_tests.rs"]
mod tests;
