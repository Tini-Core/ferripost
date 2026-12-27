//! Outbox and op-queue repositories.

use ferripost_core::now_ms;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use ferripost_core::LATEST_START_MS;
pub use ferripost_core::OutboxState;

use crate::{DbError, Result};

// ---------------------------------------------------------------------------
// Outbox (migrations 007 + 024)
// ---------------------------------------------------------------------------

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
    /// The user chose `send_at`. Otherwise it ends the time to take the mail back.
    pub planned: bool,
}

fn row_to_outbox(row: &rusqlite::Row<'_>) -> rusqlite::Result<OutboxRecord> {
    let state_raw: String = row.get("state")?;
    Ok(OutboxRecord {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        payload_json: row.get("payload_json")?,
        send_at: row.get("send_at")?,
        state: OutboxState::parse(&state_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                format!("unknown outbox state {state_raw:?}").into(),
            )
        })?,
        last_error: row.get("last_error")?,
        created_at: row.get("created_at")?,
        message_id: row.get("message_id")?,
        attempts: row.get("attempts")?,
        planned: row.get("planned")?,
    })
}

const OUTBOX_COLS: &str = "id, account_id, payload_json, send_at, state, last_error, created_at, \
     message_id, attempts, planned";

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

/// Gives a mail that still waits, and was not tried yet, another time.
/// `planned` says that the user chose it. `false` when it is too late.
pub fn reschedule_outbox(db: &Connection, id: i64, send_at: i64, planned: bool) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET send_at = ?1, planned = ?2
         WHERE id = ?3 AND state = 'pending' AND attempts = 0",
        params![send_at, planned, id],
    )?;
    Ok(changed > 0)
}

/// Mails that wait and were not queued in this run of the app are due only
/// once the user has seen them: [`resume_overdue`] gives them a new time. A
/// time that the user chose and that is still to come stays.
pub fn hold_waiting_outbox(db: &Connection, now: i64) -> Result<usize> {
    Ok(db.execute(
        "UPDATE outbox SET send_at = 0, planned = 0
         WHERE state = 'pending' AND NOT (planned = 1 AND send_at > ?1)",
        [now],
    )?)
}

/// Mails that wait for a time the user chose, the next one first.
pub fn planned_outbox(db: &Connection) -> Result<Vec<OutboxRecord>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox
             WHERE state = 'pending' AND planned = 1 ORDER BY send_at, id"
        ))?
        .query_map([], row_to_outbox)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The mails of an account that did not start to go out.
pub fn waiting_outbox(db: &Connection, account_id: i64) -> Result<Vec<OutboxRecord>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox
             WHERE state = 'pending' AND account_id = ?1 ORDER BY id"
        ))?
        .query_map([account_id], row_to_outbox)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Mails that missed their time, oldest first.
pub fn overdue_outbox(db: &Connection, now: i64) -> Result<Vec<OutboxRecord>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox
             WHERE state = 'pending' AND send_at <= ?1 ORDER BY id"
        ))?
        .query_map([now.saturating_sub(LATEST_START_MS)], row_to_outbox)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Gives a mail that missed its time a new one. `false` when it no longer
/// waits for that.
pub fn resume_overdue(db: &Connection, id: i64, now: i64, send_at: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET send_at = ?1, planned = 0
         WHERE id = ?2 AND state = 'pending' AND send_at <= ?3",
        params![send_at, id, now.saturating_sub(LATEST_START_MS)],
    )?;
    Ok(changed > 0)
}

/// Claim up to `limit` due outbox rows atomically: transition
/// `pending → sending` and increment `attempts`. Returns the claimed rows.
/// A row that missed its time by [`LATEST_START_MS`] is not claimed.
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
                   WHERE state = 'pending' AND send_at <= ?1 AND send_at > ?2
                   ORDER BY send_at ASC, id ASC LIMIT 1
                 )
                 AND state = 'pending' AND send_at <= ?1 AND send_at > ?2
                 RETURNING id, account_id, payload_json, send_at, state, last_error,
                           created_at, message_id, attempts, planned",
                params![now, now.saturating_sub(LATEST_START_MS)],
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

/// Mark an outbox row as sent. Like all changes to a claimed row it has no
/// effect, and returns `false`, when the row is in no state for it.
pub fn mark_outbox_sent(db: &Connection, id: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET state = 'sent' WHERE id = ?1 AND state IN ('sending', 'unknown')",
        params![id],
    )?;
    Ok(changed > 0)
}

/// Mark an outbox row for retry with exponential backoff: back to
/// `pending` with `send_at = now + delay_ms`.
pub fn retry_outbox(
    db: &Connection,
    id: i64,
    now: i64,
    delay_ms: i64,
    error: &str,
) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET state = 'pending', send_at = ?1, planned = 0, last_error = ?2
         WHERE id = ?3 AND state = 'sending'",
        params![now + delay_ms, error, id],
    )?;
    Ok(changed > 0)
}

/// Puts a mail back that never left this computer, because its server is out
/// of reach. That attempt does not count.
pub fn wait_for_connection(
    db: &Connection,
    id: i64,
    now: i64,
    delay_ms: i64,
    error: &str,
) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET state = 'pending', send_at = ?1, planned = 0, last_error = ?2,
                attempts = max(attempts - 1, 0)
         WHERE id = ?3 AND state = 'sending'",
        params![now + delay_ms, error, id],
    )?;
    Ok(changed > 0)
}

/// The account whose mail is the next to be claimed.
pub fn next_due_account(db: &Connection, now: i64) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT account_id FROM outbox
             WHERE state = 'pending' AND send_at <= ?1 AND send_at > ?2
             ORDER BY send_at ASC, id ASC LIMIT 1",
            [now, now.saturating_sub(LATEST_START_MS)],
            |row| row.get(0),
        )
        .optional()?)
}

/// Moves the due mails of an account whose server is out of reach. They wait
/// all the time, so the user can take them back. Returns their ids.
pub fn postpone_due(db: &Connection, account_id: i64, now: i64, delay_ms: i64) -> Result<Vec<i64>> {
    let ids = db
        .prepare(
            "UPDATE outbox SET send_at = ?1, planned = 0
             WHERE account_id = ?2 AND state = 'pending' AND send_at <= ?3 AND send_at > ?4
             RETURNING id",
        )?
        .query_map(
            [
                now + delay_ms,
                account_id,
                now,
                now.saturating_sub(LATEST_START_MS),
            ],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Mark an outbox row as permanently failed.
pub fn fail_outbox(db: &Connection, id: i64, error: &str) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET state = 'error', last_error = ?1 WHERE id = ?2 AND state = 'sending'",
        params![error, id],
    )?;
    Ok(changed > 0)
}

/// Mark an outbox row as `unknown` (send interrupted, outcome uncertain —
/// never blindly resend).
pub fn mark_outbox_unknown(db: &Connection, id: i64, error: &str) -> Result<bool> {
    let changed = db.execute(
        "UPDATE outbox SET state = 'unknown', last_error = ?1 WHERE id = ?2 AND state = 'sending'",
        params![error, id],
    )?;
    Ok(changed > 0)
}

/// The user makes a draft of a mail of unknown fate. Returns its account and
/// payload, once.
pub fn take_unknown_outbox(db: &Connection, id: i64) -> Result<Option<(i64, String)>> {
    Ok(db
        .query_row(
            "UPDATE outbox SET state = 'error' WHERE id = ?1 AND state = 'unknown'
             RETURNING account_id, payload_json",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Mails of unknown fate, newest first.
pub fn unknown_outbox(db: &Connection) -> Result<Vec<OutboxRecord>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE state = 'unknown' ORDER BY id DESC"
        ))?
        .query_map([], row_to_outbox)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The next `send_at` timestamp among waiting rows, for event-driven wake
/// instead of 1s polling. Returns `None` when nothing goes out on its own.
pub fn next_due_timestamp(db: &Connection, now: i64) -> Result<Option<i64>> {
    Ok(db.query_row(
        "SELECT min(send_at) FROM outbox WHERE state = 'pending' AND send_at > ?1",
        [now.saturating_sub(LATEST_START_MS)],
        |r| r.get(0),
    )?)
}

/// The rows whose fate must be settled, each with whether its Message-ID is in
/// the local Sent folder: those that were `sending` at shutdown, and `unknown`
/// ones whose copy has shown up.
pub fn interrupted_outbox(db: &Connection) -> Result<Vec<(OutboxRecord, bool)>> {
    let rows = db
        .prepare(&format!(
            "SELECT {OUTBOX_COLS} FROM outbox WHERE state IN ('sending', 'unknown')"
        ))?
        .query_map([], row_to_outbox)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut open = Vec::new();
    for row in rows {
        let in_sent = match &row.message_id {
            Some(id) => is_in_sent_folder(db, row.account_id, id)?,
            None => false,
        };
        if in_sent || row.state == OutboxState::Sending {
            open.push((row, in_sent));
        }
    }
    Ok(open)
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
/// A copy of a sent mail exists nowhere else, so it is tried until it is
/// stored, in the end every six hours.
const APPEND_RETRY_MAX_MS: i64 = 6 * 3_600_000;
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
    let row: Option<(i64, String, String, bool)> = db
        .query_row(
            "UPDATE op_queue SET
               attempts = attempts + 1,
               last_error = ?2,
               status = CASE WHEN attempts + 1 >= ?3 AND kind != 'append'
                             THEN 'dead' ELSE status END
             WHERE id = ?1
             RETURNING attempts, status, payload_json, kind = 'append'",
            params![id, truncated, MAX_OP_ATTEMPTS],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get(3)?,
                ))
            },
        )
        .optional()?;
    let Some((attempts, status, payload_json, append)) = row else {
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
        .min(if append {
            APPEND_RETRY_MAX_MS
        } else {
            OP_RETRY_MAX_MS
        });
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
/// two weeks. The copy of a sent mail is never forgotten: one that found no
/// Sent folder is filed as soon as there is one.
pub fn bury_undeliverable_ops(db: &Connection, account_id: i64, now_ms: i64) -> Result<()> {
    db.execute(
        "DELETE FROM op_queue WHERE status = 'dead' AND kind != 'append' AND created_at < ?1",
        params![now_ms - DEAD_OP_RETENTION_MS],
    )?;
    db.execute(
        "UPDATE op_queue SET status = 'pending', attempts = 0
         WHERE account_id = ?1 AND status = 'dead' AND kind = 'append'
           AND last_error LIKE 'no-target%'
           AND EXISTS (SELECT 1 FROM folders
                       WHERE account_id = ?1 AND special_use = '\\Sent')",
        [account_id],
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
