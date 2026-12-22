//! Sends the mail in the outbox.
//!
//! The worker sleeps until the next mail is due and wakes early when one is
//! queued, taken back or sent now. It claims one mail at a time. How a mail
//! is delivered and what follows from the result is up to a [`Courier`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use ferripost_core::AppError;
pub use ferripost_core::{MAX_SEND_ATTEMPTS, retry_delay_ms};
use ferripost_db::DbHandle;
use ferripost_db::repos::outbox::{self as outbox_repo, OutboxRecord};
use rusqlite::{Connection, OptionalExtension};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub use crate::smtp::{DeliveryPhase, SendErrorKind, SendFailure, SendFailureKind, SendResult};

/// Default undo window in seconds.
pub const DEFAULT_UNDO_SECONDS: u64 = 30;
/// Maximum undo window in seconds.
pub const MAX_UNDO_SECONDS: u64 = 120;

/// The time a mail can be taken back, from the setting `compose.undoSeconds`.
pub fn undo_window(setting: Option<&str>) -> Duration {
    let seconds = setting.and_then(|value| value.parse::<u64>().ok());
    Duration::from_secs(
        seconds
            .unwrap_or(DEFAULT_UNDO_SECONDS)
            .min(MAX_UNDO_SECONDS),
    )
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

impl OutboxAttachment {
    /// The content. `None` when the stored text is damaged.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        base64::engine::general_purpose::STANDARD
            .decode(&self.bytes_b64)
            .ok()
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
    /// The text as the user left it, without signature. It goes back to the
    /// composer when the mail is taken back or could not be sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftCopy>,
    #[serde(rename = "icalEvent", default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarMessage>,
}

/// What the user typed. On an answer it goes back to the thread, otherwise to
/// a new mail.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftCopy {
    /// The answered thread. `None` for a new mail.
    pub thread_key: Option<String>,
    pub text: String,
    pub html: String,
    /// A reminder about a mail without an answer. Its thread stays where it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_up: bool,
}

/// The calendar part of an invitation mail (RFC 6047).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CalendarMessage {
    pub method: String,
    pub content: String,
}

/// What became of a mail. Told once, when it is out or has finally failed,
/// never for an attempt that is retried.
#[derive(Debug, Clone)]
pub enum SendOutcome {
    Sent(SendResult),
    /// The server may have taken it. It is never sent again on its own.
    Unknown(String),
    Failed(String),
}

/// The future returned by [`Courier::send`].
pub type SendFuture = Pin<Box<dyn Future<Output = Result<SendResult, SendFailure>> + Send>>;

/// Delivers the mail of the outbox and keeps the books on what came of it.
pub trait Courier: Send + Sync {
    fn send(&self, row: &OutboxRecord, payload: &OutboxPayload) -> SendFuture;
    /// Runs in the transaction that stores the outcome. An error here is
    /// logged and undone, but never turns a sent mail into a failed one.
    fn book(
        &self,
        _tx: &Connection,
        _row: &OutboxRecord,
        _payload: &OutboxPayload,
        _outcome: &SendOutcome,
    ) -> rusqlite::Result<()> {
        Ok(())
    }
    /// Told when mails wait that missed their time. They go out only after
    /// [`outbox_repo::resume_overdue`].
    fn overdue(&self) {}
    /// Told after the outcome is stored.
    fn finished(&self, _outbox_id: i64, _payload: &OutboxPayload, _outcome: &SendOutcome) {}
}

/// Event-driven outbox worker.
pub struct EventDrivenOutboxWorker {
    notify: Arc<Notify>,
    cancel: CancellationToken,
}

impl Default for EventDrivenOutboxWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl EventDrivenOutboxWorker {
    pub fn new() -> Self {
        Self {
            notify: Arc::new(Notify::new()),
            cancel: CancellationToken::new(),
        }
    }

    pub fn notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Queues a mail in an open transaction. It goes out after `undo`, or at
    /// once with `Duration::ZERO`. Returns `(outbox_id, send_at)`. The caller
    /// must call [`Self::wake`] after the commit.
    pub fn enqueue(
        &self,
        tx: &Connection,
        account_id: i64,
        payload: &OutboxPayload,
        undo: Duration,
    ) -> Result<(i64, i64), AppError> {
        let email: Option<String> = tx
            .query_row(
                "SELECT email FROM accounts WHERE id = ?1",
                [account_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| AppError::Unavailable)?;
        // The domain only makes the Message-ID unique.
        let domain = email
            .as_deref()
            .and_then(|email| email.rsplit_once('@'))
            .map_or("ferripost.invalid", |(_, domain)| domain);
        let undo = i64::try_from(undo.as_millis()).map_err(|_| AppError::InvalidInput)?;
        let send_at = now_ms() + undo;
        let message_id = format!("<{}@{domain}>", uuid::Uuid::new_v4());
        let payload_json = serde_json::to_string(payload).map_err(|_| AppError::InvalidInput)?;
        let id = outbox_repo::enqueue_outbox(tx, account_id, &payload_json, send_at, &message_id)
            .map_err(|_| AppError::Unavailable)?;
        Ok((id, send_at))
    }

    /// Makes the worker look at the queue again.
    pub fn wake(&self) {
        self.notify.notify_one();
    }

    /// Takes a mail back that still waits. `None` when it is too late.
    pub fn cancel(
        &self,
        db: &Connection,
        outbox_id: i64,
    ) -> Result<Option<(i64, OutboxPayload)>, AppError> {
        let canceled =
            outbox_repo::cancel_outbox_atomic(db, outbox_id).map_err(|_| AppError::Unavailable)?;
        let Some((account_id, payload)) = canceled else {
            return Ok(None);
        };
        let payload = serde_json::from_str(&payload).map_err(|_| AppError::InvalidInput)?;
        Ok(Some((account_id, payload)))
    }

    /// Runs until cancelled. Mail that was on its way when the app stopped is
    /// settled first and never sent twice. Mail that missed its time stays until
    /// the user has seen it.
    pub async fn run(&self, db: Arc<DbHandle>, courier: Arc<dyn Courier>) -> Result<(), AppError> {
        self.settle_interrupted(&db, &courier).await?;
        while !self.cancel.is_cancelled() {
            let (next_due, overdue) = db
                .read_with(|conn| {
                    let now = now_ms();
                    let next = outbox_repo::next_due_timestamp(conn, now)?;
                    Ok((next, !outbox_repo::overdue_outbox(conn, now)?.is_empty()))
                })
                .await
                .map_err(|_: ferripost_db::DbError| AppError::Unavailable)?;
            if overdue {
                courier.overdue();
            }
            let wait = next_due.map(|due| due.saturating_sub(now_ms()).max(0).unsigned_abs());
            if wait == Some(0) {
                self.send_due(&db, &courier).await?;
                continue;
            }
            tokio::select! {
                () = self.cancel.cancelled() => return Ok(()),
                () = self.notify.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(wait.unwrap_or(0))), if wait.is_some() => {}
            }
        }
        Ok(())
    }

    /// Sends everything that is due now, one mail after the other.
    async fn send_due(
        &self,
        db: &Arc<DbHandle>,
        courier: &Arc<dyn Courier>,
    ) -> Result<(), AppError> {
        while !self.cancel.is_cancelled() {
            let claimed = db
                .write_with(|tx| {
                    outbox_repo::claim_due_outbox(tx, now_ms(), 1)
                        .map(|mut rows| rows.pop())
                        .map_err(|_| AppError::Unavailable)
                })
                .await?;
            let Some(row) = claimed else {
                return Ok(());
            };
            self.deliver(db, courier, row).await?;
        }
        Ok(())
    }

    async fn deliver(
        &self,
        db: &Arc<DbHandle>,
        courier: &Arc<dyn Courier>,
        row: OutboxRecord,
    ) -> Result<(), AppError> {
        let id = row.id;
        let Ok(payload) = serde_json::from_str::<OutboxPayload>(&row.payload_json) else {
            return db
                .write_with(move |tx| {
                    outbox_repo::fail_outbox(tx, id, "malformed payload")
                        .map(|_| ())
                        .map_err(|_| AppError::Unavailable)
                })
                .await;
        };
        let outcome = match courier.send(&row, &payload).await {
            Ok(result) => SendOutcome::Sent(result),
            Err(failure) => {
                let message: String = failure.message.chars().take(400).collect();
                match failure.kind {
                    SendFailureKind::Retry if row.attempts < MAX_SEND_ATTEMPTS => {
                        let delay = retry_delay_ms(row.attempts);
                        return db
                            .write_with(move |tx| {
                                outbox_repo::retry_outbox(tx, id, now_ms(), delay, &message)
                                    .map(|_| ())
                                    .map_err(|_| AppError::Unavailable)
                            })
                            .await;
                    }
                    SendFailureKind::Unknown => SendOutcome::Unknown(message),
                    _ => SendOutcome::Failed(message),
                }
            }
        };
        settle(db, courier, row, payload, outcome).await
    }

    /// A mail that was being sent when the app stopped is either in the Sent
    /// folder or its outcome is unknown.
    async fn settle_interrupted(
        &self,
        db: &Arc<DbHandle>,
        courier: &Arc<dyn Courier>,
    ) -> Result<(), AppError> {
        let open = db
            .read_with(outbox_repo::interrupted_outbox)
            .await
            .map_err(|_| AppError::Unavailable)?;
        for (row, in_sent) in open {
            let Ok(payload) = serde_json::from_str(&row.payload_json) else {
                let id = row.id;
                db.write_with(move |tx| outbox_repo::mark_outbox_unknown(tx, id, "unreadable"))
                    .await
                    .map_err(|_| AppError::Unavailable)?;
                continue;
            };
            let outcome = if in_sent {
                SendOutcome::Sent(SendResult::default())
            } else {
                SendOutcome::Unknown("interrupted while sending".to_owned())
            };
            settle(db, courier, row, payload, outcome).await?;
        }
        Ok(())
    }
}

/// Queues the copy of a sent mail for the Sent folder. Only plain IMAP servers
/// need it, the others keep a copy themselves.
pub fn file_sent_copy(tx: &Connection, account_id: i64, raw: &[u8]) -> ferripost_db::Result<()> {
    let provider: String = tx.query_row(
        "SELECT provider FROM accounts WHERE id = ?1",
        [account_id],
        |row| row.get(0),
    )?;
    if provider == "imap" {
        let op = serde_json::json!({
            "targetSpecialUse": "\\Sent",
            "rawBase64": base64::engine::general_purpose::STANDARD.encode(raw),
            "flags": ["\\Seen"],
        });
        outbox_repo::enqueue_op(tx, account_id, outbox_repo::OpKind::Append, &op.to_string())?;
    }
    Ok(())
}

/// Stores what became of a mail together with everything that follows from it.
/// Nothing happens when that is already settled.
async fn settle(
    db: &Arc<DbHandle>,
    courier: &Arc<dyn Courier>,
    row: OutboxRecord,
    payload: OutboxPayload,
    outcome: SendOutcome,
) -> Result<(), AppError> {
    let courier = Arc::clone(courier);
    let id = row.id;
    let settled = db
        .write_with({
            let courier = Arc::clone(&courier);
            move |tx| {
                let changed = match &outcome {
                    SendOutcome::Sent(_) => outbox_repo::mark_outbox_sent(tx, id),
                    SendOutcome::Unknown(why) => outbox_repo::mark_outbox_unknown(tx, id, why),
                    SendOutcome::Failed(why) => outbox_repo::fail_outbox(tx, id, why),
                }
                .map_err(|_| AppError::Unavailable)?;
                if !changed {
                    return Ok(None);
                }
                book(tx, courier.as_ref(), &row, &payload, &outcome)
                    .map_err(|_| AppError::Unavailable)?;
                Ok::<_, AppError>(Some((payload, outcome)))
            }
        })
        .await?;
    if let Some((payload, outcome)) = settled {
        courier.finished(id, &payload, &outcome);
    }
    Ok(())
}

fn book(
    tx: &Connection,
    courier: &dyn Courier,
    row: &OutboxRecord,
    payload: &OutboxPayload,
    outcome: &SendOutcome,
) -> rusqlite::Result<()> {
    tx.execute_batch("SAVEPOINT book")?;
    if let Err(error) = courier.book(tx, row, payload, outcome) {
        eprintln!("ferripost: result of mail {} not booked: {error}", row.id);
        tx.execute_batch("ROLLBACK TO book")?;
    }
    tx.execute_batch("RELEASE book")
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
