//! Drafts, outbox and op-queue repositories.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{DbError, Result};

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Drafts (migration 015)
// ---------------------------------------------------------------------------

/// A saved draft, keyed by `thread_key` (one draft per thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRecord {
    pub thread_key: String,
    pub display_name: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub html: String,
    pub updated_at: i64,
}

/// Save (upsert) the draft for a thread. Display name and subject are
/// copied from the thread's newest message so Ferris bar can label drafts
/// of archived threads.
pub fn upsert_draft(
    db: &Connection,
    thread_key: &str,
    text: &str,
    html: &str,
    updated_at: i64,
) -> Result<()> {
    let from_name: Option<String> = db
        .query_row(
            "SELECT from_name FROM messages
             WHERE thread_key = ?1 AND from_name IS NOT NULL
             ORDER BY date DESC LIMIT 1",
            params![thread_key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let subject: Option<String> = db
        .query_row(
            "SELECT subject FROM messages WHERE thread_key = ?1 ORDER BY date DESC LIMIT 1",
            params![thread_key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    db.execute(
        "INSERT INTO drafts (thread_key, display_name, subject, text, html, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(thread_key) DO UPDATE SET
           text = excluded.text,
           html = excluded.html,
           display_name = coalesce(excluded.display_name, drafts.display_name),
           subject = coalesce(excluded.subject, drafts.subject),
           updated_at = excluded.updated_at",
        params![thread_key, from_name, subject, text, html, updated_at],
    )?;
    Ok(())
}

/// Get the draft for a thread.
pub fn get_draft(db: &Connection, thread_key: &str) -> Result<Option<DraftRecord>> {
    let row = db
        .query_row(
            "SELECT thread_key, display_name, subject, text, html, updated_at
             FROM drafts WHERE thread_key = ?1",
            params![thread_key],
            |r| {
                Ok(DraftRecord {
                    thread_key: r.get(0)?,
                    display_name: r.get(1)?,
                    subject: r.get(2)?,
                    text: r.get(3)?,
                    html: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

/// All saved drafts, newest first.
pub fn list_drafts(db: &Connection) -> Result<Vec<DraftRecord>> {
    let mut stmt = db.prepare(
        "SELECT thread_key, display_name, subject, text, html, updated_at
         FROM drafts ORDER BY updated_at DESC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(DraftRecord {
                thread_key: r.get(0)?,
                display_name: r.get(1)?,
                subject: r.get(2)?,
                text: r.get(3)?,
                html: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Delete a thread's draft; returns `true` when one existed.
pub fn delete_draft(db: &Connection, thread_key: &str) -> Result<bool> {
    let changed = db.execute(
        "DELETE FROM drafts WHERE thread_key = ?1",
        params![thread_key],
    )?;
    Ok(changed > 0)
}

// ---------------------------------------------------------------------------
// Outbox (migrations 007 + 024)
// ---------------------------------------------------------------------------

/// Outbox state machine values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutboxState {
    Pending,
    Sending,
    Sent,
    Canceled,
    Error,
    Unknown,
}

impl OutboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Canceled => "canceled",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "sending" => Some(Self::Sending),
            "sent" => Some(Self::Sent),
            "canceled" => Some(Self::Canceled),
            "error" => Some(Self::Error),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// A row of the `outbox` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxRecord {
    pub id: i64,
    pub account_id: i64,
    pub payload_json: String,
    pub send_at: i64,
    pub state: OutboxState,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub message_id: Option<String>,
    pub attempts: i64,
}

fn row_to_outbox(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRecord> {
    let state_raw: String = row.get("state")?;
    Ok(OutboxRecord {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        payload_json: row.get("payload_json")?,
        send_at: row.get("send_at")?,
        state: OutboxState::from_str(&state_raw).unwrap_or(OutboxState::Pending),
        last_error: row.get("last_error")?,
        created_at: row.get("created_at")?,
        message_id: row.get("message_id")?,
        attempts: row.get("attempts")?,
    })
}

const OUTBOX_COLS: &str = "id, account_id, payload_json, send_at, state, last_error, created_at, \
     message_id, attempts";

/// Enqueue a mail for sending. `message_id` is pre-generated (stable across
/// restarts, sent as the Message-ID header); `send_at` encodes the undo
/// window. Returns the outbox id.
pub fn enqueue_outbox(
    db: &Connection,
    account_id: i64,
    payload_json: &str,
    send_at: i64,
    message_id: &str,
) -> Result<i64> {
    db.execute(
        "INSERT INTO outbox (account_id, payload_json, send_at, state, created_at, message_id)
         VALUES (?1, ?2, ?3, 'pending', ?4, ?5)",
        params![account_id, payload_json, send_at, now_ms(), message_id],
    )?;
    Ok(db.last_insert_rowid())
}

/// Get one outbox row.
pub fn get_outbox(db: &Connection, id: i64) -> Result<Option<OutboxRecord>> {
    let sql = format!("SELECT {OUTBOX_COLS} FROM outbox WHERE id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![id], row_to_outbox)
        .optional()?;
    Ok(row)
}

/// Atomically cancel a pending send. Returns `Some((account_id,
/// payload_json))` when the cancel succeeded (row was still `pending`),
/// `None` when the row was already claimed/sent — this is the atomic
/// compare-and-set that prevents a racing `claim_due_outbox` from sending
/// while the cancel reports success.
pub fn cancel_outbox_atomic(db: &Connection, id: i64) -> Result<Option<(i64, String)>> {
    let row = db
        .query_row(
            "UPDATE outbox SET state = 'canceled' WHERE id = ?1 AND state = 'pending'
             RETURNING account_id, payload_json",
            params![id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    Ok(row)
}

/// End the undo window early ("Send now"). Only a mail still waiting in its
/// window (pending, no attempts yet) qualifies.
pub fn send_now(db: &Connection, id: i64, now: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET send_at = ?1 WHERE id = ?2 AND state = 'pending' AND attempts = 0",
        params![now, id],
    )?;
    Ok(changed > 0)
}

/// Claim up to `limit` due outbox rows atomically: transition
/// `pending → sending` and increment `attempts`. Returns the claimed rows.
///
/// Each claim is a SINGLE due-guarded statement: the candidate subquery and
/// the `state`/`send_at` guards are evaluated atomically, so a stale
/// candidate can never bypass a newly scheduled retry (the old SELECT-then-
/// UPDATE pair could). Idempotent against a parallel claim.
pub fn claim_due_outbox(db: &Connection, now: i64, limit: usize) -> Result<Vec<OutboxRecord>> {
    let mut claimed = Vec::new();
    for _ in 0..limit {
        let row: Option<OutboxRecord> = db
            .query_row(
                "UPDATE outbox SET state = 'sending', attempts = attempts + 1
                 WHERE id = (
                   SELECT id FROM outbox
                   WHERE state = 'pending' AND send_at <= ?1
                   ORDER BY send_at ASC, id ASC LIMIT 1
                 )
                 AND state = 'pending' AND send_at <= ?1
                 RETURNING id, account_id, payload_json, send_at, state, last_error,
                           created_at, message_id, attempts",
                params![now],
                row_to_outbox,
            )
            .optional()?;
        match row {
            Some(record) => claimed.push(record),
            None => break,
        }
    }
    Ok(claimed)
}

/// Mark an outbox row as sent.
pub fn mark_outbox_sent(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "UPDATE outbox SET state = 'sent' WHERE id = ?1",
        params![id],
    )?;
    Ok(())
}

/// Mark an outbox row for retry with exponential backoff: back to
/// `pending` with `send_at = now + delay_ms`.
pub fn retry_outbox(db: &Connection, id: i64, now: i64, delay_ms: i64, error: &str) -> Result<()> {
    db.execute(
        "UPDATE outbox SET state = 'pending', send_at = ?1, last_error = ?2 WHERE id = ?3",
        params![now + delay_ms, error, id],
    )?;
    Ok(())
}

/// Mark an outbox row as permanently failed.
pub fn fail_outbox(db: &Connection, id: i64, error: &str) -> Result<()> {
    db.execute(
        "UPDATE outbox SET state = 'error', last_error = ?1 WHERE id = ?2",
        params![error, id],
    )?;
    Ok(())
}

/// Mark an outbox row as `unknown` (send interrupted, outcome uncertain —
/// never blindly resend).
pub fn mark_outbox_unknown(db: &Connection, id: i64, error: &str) -> Result<()> {
    db.execute(
        "UPDATE outbox SET state = 'unknown', last_error = ?1 WHERE id = ?2",
        params![error, id],
    )?;
    Ok(())
}

/// The next `send_at` timestamp among pending rows, for event-driven wake
/// instead of 1s polling. Returns `None` when nothing is pending.
pub fn next_due_timestamp(db: &Connection) -> Result<Option<i64>> {
    let row = db
        .query_row(
            "SELECT min(send_at) FROM outbox WHERE state = 'pending'",
            [],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?;
    Ok(row.flatten())
}

/// Settles rows that were `sending` at shutdown: `sent` when the Message-ID
/// is in the local Sent folder, otherwise `unknown`. A row that is already
/// `unknown` turns to `sent` once its copy shows up there. Returns the rows
/// that changed, each with whether the copy was found.
pub fn recover_interrupted_outbox(db: &Connection) -> Result<Vec<(OutboxRecord, bool)>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE state IN ('sending', 'unknown')"
        ))?
        .query_map([], row_to_outbox)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut settled = Vec::new();
    for row in rows {
        let in_sent = match &row.message_id {
            Some(id) => is_in_sent_folder(db, row.account_id, id)?,
            None => false,
        };
        if in_sent {
            mark_outbox_sent(db, row.id)?;
        } else if row.state == OutboxState::Sending {
            mark_outbox_unknown(db, row.id, "interrupted while sending")?;
        } else {
            continue;
        }
        settled.push((row, in_sent));
    }
    Ok(settled)
}

fn is_in_sent_folder(db: &Connection, account_id: i64, message_id: &str) -> Result<bool> {
    let bare = message_id.trim_start_matches('<').trim_end_matches('>');
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
          WHERE m.account_id = ?1 AND f.special_use = '\\Sent'
            AND m.message_id IN (?2, ?3))",
        params![account_id, bare, format!("<{bare}>")],
        |row| row.get(0),
    )?)
}

// ---------------------------------------------------------------------------
// Op queue (migrations 001 + 025)
// ---------------------------------------------------------------------------

/// Op kinds accepted by the schema CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpKind {
    #[serde(rename = "setFlags")]
    SetFlags,
    #[serde(rename = "move")]
    Move,
    #[serde(rename = "delete")]
    Delete,
    #[serde(rename = "append")]
    Append,
}

impl OpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetFlags => "setFlags",
            Self::Move => "move",
            Self::Delete => "delete",
            Self::Append => "append",
        }
    }
}

/// A row of the `op_queue` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpQueueRecord {
    pub id: i64,
    pub account_id: i64,
    pub kind: OpKind,
    pub payload_json: String,
    pub attempts: i64,
    pub created_at: i64,
    /// `pending` or `dead`.
    pub status: String,
    pub last_error: Option<String>,
}

fn row_to_op(row: &rusqlite::Row<'_>) -> rusqlite::Result<OpQueueRecord> {
    let kind_raw: String = row.get("kind")?;
    let kind = match kind_raw.as_str() {
        "setFlags" => OpKind::SetFlags,
        "move" => OpKind::Move,
        "delete" => OpKind::Delete,
        "append" => OpKind::Append,
        _ => OpKind::SetFlags,
    };
    Ok(OpQueueRecord {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        kind,
        payload_json: row.get("payload_json")?,
        attempts: row.get("attempts")?,
        created_at: row.get("created_at")?,
        status: row.get("status")?,
        last_error: row.get("last_error")?,
    })
}

const OP_COLS: &str =
    "id, account_id, kind, payload_json, attempts, created_at, status, last_error";

/// Maximum op attempts before dead-lettering.
pub const MAX_OP_ATTEMPTS: i64 = 10;
const DEAD_OP_RETENTION_MS: i64 = 14 * 24 * 3_600_000;

/// Base delay for the persisted op backoff (doubles per attempt).
pub const OP_RETRY_BASE_MS: i64 = 1_000;
/// Cap for the persisted op backoff (5 minutes).
pub const OP_RETRY_MAX_MS: i64 = 300_000;

impl OpQueueRecord {
    /// The persisted `nextAttemptAt` backoff timestamp encoded in the
    /// payload JSON (`None` when absent or unparsable — op schema has no
    /// dedicated column, so the payload carries it).
    pub fn next_attempt_at(&self) -> Option<i64> {
        let payload: serde_json::Value = serde_json::from_str(&self.payload_json).ok()?;
        payload.get("nextAttemptAt")?.as_i64()
    }

    /// The messages the op changes, as folder and UID.
    pub fn targets(&self) -> Vec<(i64, i64)> {
        let payload: serde_json::Value =
            serde_json::from_str(&self.payload_json).unwrap_or_default();
        let (Some(folder), Some(uids)) = (payload["folderId"].as_i64(), payload["uids"].as_array())
        else {
            return Vec::new();
        };
        uids.iter()
            .filter_map(|uid| Some((folder, uid.as_i64()?)))
            .collect()
    }
}

/// Enqueue an offline op. When the payload has a `folderId` and no
/// `uidValidity` stamp yet, the folder's current UIDVALIDITY is stamped in
/// (after a UIDVALIDITY change the UIDs point at different messages).
///
/// The payload is validated up front: malformed JSON must never enter the
/// queue — it would abort UIDVALIDITY resets and dispatch.
pub fn enqueue_op(
    db: &Connection,
    account_id: i64,
    kind: OpKind,
    payload_json: &str,
) -> Result<i64> {
    let mut payload: serde_json::Value = serde_json::from_str(payload_json)?;
    if !payload.is_object() {
        return Err(DbError::InvalidInput("op payload must be a JSON object"));
    }
    // Stamp the folder's current UIDVALIDITY into the payload when missing.
    stamp_uidvalidity(db, &mut payload)?;
    let stamped = serde_json::to_string(&payload)?;
    db.execute(
        "INSERT INTO op_queue (account_id, kind, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![account_id, kind.as_str(), stamped, now_ms()],
    )?;
    Ok(db.last_insert_rowid())
}

/// Stamp `uidValidity` from the folder row into the payload JSON when the
/// payload has `folderId` but no `uidValidity` yet.
fn stamp_uidvalidity(db: &Connection, payload: &mut serde_json::Value) -> Result<()> {
    let Some(obj) = payload.as_object_mut() else {
        return Ok(());
    };
    if obj.contains_key("uidValidity") {
        return Ok(());
    }
    let Some(folder_id) = obj.get("folderId").and_then(|v| v.as_i64()) else {
        return Ok(());
    };
    let uidvalidity: Option<i64> = db
        .query_row(
            "SELECT uidvalidity FROM folders WHERE id = ?1",
            params![folder_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(uv) = uidvalidity {
        obj.insert("uidValidity".to_string(), serde_json::Value::from(uv));
    }
    Ok(())
}

/// List an account's ready ops in order.
///
/// Filtering happens in Rust so malformed legacy payloads can never abort
/// the query (SQL `json_extract` would raise on them). An op is ready when:
/// * its payload parses as a JSON object,
/// * its persisted `nextAttemptAt` backoff has elapsed (`<= now_ms`),
/// * for UID-dependent kinds (`setFlags`, `move`, `delete`) with a
///   `folderId`: the stamped `uidValidity` matches the folder's CURRENT
///   UIDVALIDITY — fail closed, a stale-UID op is never dispatched.
///   `append` is UID-independent and exempt.
pub fn list_ready_ops(db: &Connection, account_id: i64, now_ms: i64) -> Result<Vec<OpQueueRecord>> {
    let sql = format!(
        "SELECT {OP_COLS} FROM op_queue
         WHERE account_id = ?1 AND status = 'pending' ORDER BY id"
    );
    let rows = {
        let mut stmt = db.prepare(&sql)?;
        stmt.query_map(params![account_id], row_to_op)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut uidvalidity_cache: std::collections::HashMap<i64, Option<i64>> =
        std::collections::HashMap::new();
    let mut ready = Vec::new();
    // Changes to one message keep their order: while one of them waits for
    // its next try, the later ones wait too.
    let mut waiting = std::collections::HashSet::new();
    for op in rows {
        let targets = op.targets();
        if targets.iter().any(|target| waiting.contains(target)) {
            continue;
        }
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&op.payload_json) else {
            continue; // malformed legacy payload: not dispatchable
        };
        let Some(obj) = payload.as_object() else {
            continue;
        };
        // Persisted backoff.
        let next_attempt_at = obj
            .get("nextAttemptAt")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if next_attempt_at > now_ms {
            waiting.extend(targets);
            continue;
        }
        // UIDVALIDITY enforcement for UID-dependent kinds.
        if op.kind != OpKind::Append
            && let Some(folder_id) = obj.get("folderId").and_then(|v| v.as_i64())
        {
            let current = match uidvalidity_cache.get(&folder_id) {
                Some(cached) => *cached,
                None => {
                    let current: Option<i64> = db
                        .query_row(
                            "SELECT uidvalidity FROM folders WHERE id = ?1",
                            params![folder_id],
                            |r| r.get(0),
                        )
                        .optional()?
                        .flatten();
                    uidvalidity_cache.insert(folder_id, current);
                    current
                }
            };
            let stamped = obj.get("uidValidity").and_then(|v| v.as_i64());
            // Fail closed: without a verifiable stamp match the op is not ready.
            match (stamped, current) {
                (Some(stamped), Some(current)) if stamped == current => {}
                _ => continue,
            }
        }
        ready.push(op);
    }
    Ok(ready)
}

/// Record a failed op attempt with persisted exponential backoff.
///
/// The attempt counter is incremented ATOMICALLY (`attempts = attempts + 1`
/// in a single `UPDATE ... RETURNING`), so the terminal attempt is recorded
/// as [`MAX_OP_ATTEMPTS`] (not MAX-1) and concurrent failures cannot
/// lost-update the counter. The next attempt time is persisted as
/// `nextAttemptAt` in the payload JSON (the op schema has no dedicated
/// column) and honored by [`list_ready_ops`]. Returns `true` when the op
/// was dead-lettered.
pub fn record_op_failure(db: &Connection, id: i64, error: &str, now_ms: i64) -> Result<bool> {
    let truncated: String = error.chars().take(500).collect();
    let row: Option<(i64, String, String)> = db
        .query_row(
            "UPDATE op_queue SET
               attempts = attempts + 1,
               last_error = ?2,
               status = CASE WHEN attempts + 1 >= ?3 THEN 'dead' ELSE status END
             WHERE id = ?1
             RETURNING attempts, status, payload_json",
            params![id, truncated, MAX_OP_ATTEMPTS],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((attempts, status, payload_json)) = row else {
        return Ok(false);
    };
    if status == "dead" {
        fetch_again_after_dead_op(db, id)?;
        return Ok(true);
    }
    // Persist the backoff into the payload JSON (only for object payloads).
    // `attempts` is the NEW counter (RETURNING); delay doubles per attempt.
    let exponent = attempts.saturating_sub(1).clamp(0, 20);
    let delay_ms = OP_RETRY_BASE_MS
        .saturating_mul(1i64 << exponent)
        .min(OP_RETRY_MAX_MS);
    if let Ok(mut payload) = serde_json::from_str::<serde_json::Value>(&payload_json)
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert(
            "nextAttemptAt".to_string(),
            serde_json::Value::from(now_ms.saturating_add(delay_ms)),
        );
        let updated = serde_json::to_string(&payload)?;
        db.execute(
            "UPDATE op_queue SET payload_json = ?2 WHERE id = ?1",
            params![id, updated],
        )?;
    }
    Ok(false)
}

/// Mark an op as done (delete it from the queue).
pub fn mark_op_done(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM op_queue WHERE id = ?1", params![id])?;
    Ok(())
}

/// Why a queued change never reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeadReason {
    /// Refused too often, or not readable.
    Attempts,
    /// The server rebuilt the folder; the UIDs mean other messages now.
    Uidvalidity,
    /// There is no Archive or Trash folder to move to.
    NoTarget,
    FolderGone,
}

impl DeadReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Attempts => "attempts",
            Self::Uidvalidity => "uidvalidity",
            Self::NoTarget => "no-target",
            Self::FolderGone => "folder-gone",
        }
    }

    /// Reads the reason back from `last_error`, where it stands in front.
    pub fn of(last_error: &str) -> Self {
        [Self::Uidvalidity, Self::NoTarget, Self::FolderGone]
            .into_iter()
            .find(|reason| last_error.starts_with(reason.as_str()))
            .unwrap_or(Self::Attempts)
    }
}

/// Dead-letter an op: mark it `dead` with a reason so it stays traceable.
pub fn dead_letter_op(db: &Connection, id: i64, reason: DeadReason, detail: &str) -> Result<()> {
    db.execute(
        "UPDATE op_queue SET status = 'dead', last_error = ?1 WHERE id = ?2",
        params![format!("{}: {detail}", reason.as_str()), id],
    )?;
    fetch_again_after_dead_op(db, id)
}

/// A move removes the local rows right away. When the server never carries it
/// out, the folder is read again from there, so the mail shows up again.
fn fetch_again_after_dead_op(db: &Connection, op_id: i64) -> Result<()> {
    db.execute(
        "UPDATE folders SET uidnext = min(uidnext, wanted.uid)
         FROM (SELECT json_extract(o.payload_json, '$.folderId') AS folder_id,
                      (SELECT min(value) FROM json_each(o.payload_json, '$.uids')) AS uid
               FROM op_queue o
               WHERE o.id = ?1 AND o.kind IN ('move', 'delete') AND json_valid(o.payload_json)) wanted
         WHERE folders.id = wanted.folder_id AND wanted.uid > 0",
        params![op_id],
    )?;
    Ok(())
}

/// List dead-lettered ops (for diagnosis / user reporting).
pub fn list_dead_ops(db: &Connection, account_id: i64) -> Result<Vec<OpQueueRecord>> {
    let sql = format!(
        "SELECT {OP_COLS} FROM op_queue
         WHERE account_id = ?1 AND status = 'dead' ORDER BY id"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(params![account_id], row_to_op)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Marks changes that can never be sent as dead, and forgets dead ones after
/// two weeks.
pub fn bury_undeliverable_ops(db: &Connection, account_id: i64, now_ms: i64) -> Result<()> {
    db.execute(
        "DELETE FROM op_queue WHERE status = 'dead' AND created_at < ?1",
        params![now_ms - DEAD_OP_RETENTION_MS],
    )?;
    let lost = db
        .prepare(
            "SELECT o.id, CASE WHEN f.id IS NULL THEN 1 ELSE 0 END
             FROM op_queue o LEFT JOIN folders f
               ON f.id = json_extract(o.payload_json, '$.folderId')
             WHERE o.account_id = ?1 AND o.status = 'pending' AND o.kind != 'append'
               AND json_valid(o.payload_json)
               AND json_extract(o.payload_json, '$.folderId') IS NOT NULL
               AND (f.id IS NULL
                    OR f.uidvalidity != json_extract(o.payload_json, '$.uidValidity'))",
        )?
        .query_map(params![account_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, bool)>>>()?;
    for (id, gone) in lost {
        let reason = if gone {
            DeadReason::FolderGone
        } else {
            DeadReason::Uidvalidity
        };
        dead_letter_op(db, id, reason, "found while sending")?;
    }
    let broken = db
        .prepare(
            "SELECT id FROM op_queue
             WHERE account_id = ?1 AND status = 'pending' AND NOT json_valid(payload_json)",
        )?
        .query_map(params![account_id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for id in broken {
        dead_letter_op(db, id, DeadReason::Attempts, "unreadable")?;
    }
    Ok(())
}

/// Run a function inside a transaction on the connection.
pub fn in_transaction<T>(
    db: &mut Connection,
    f: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let tx = db.transaction()?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}
