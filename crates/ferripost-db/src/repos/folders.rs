//! Folder repository.
//!
//! Includes the reliability upgrade `reset_folder_uidvalidity`: inside one
//! transaction it stages local user metadata DURABLY in
//! `uidvalidity_relink_staging` (keyed by `(account_id, message_id_header,
//! gm_msgid)` — never by volatile row ids), detaches surviving tasks'
//! `source_id` before row reuse, deletes the folder's messages while cleaning
//! FTS5 / vec0 / embedding-state orphans, resets the sync cursors, and
//! dead-letters stale `op_queue` entries for the folder. Unmatched staging
//! rows survive restarts until [`relink_staged_metadata`] matches them or
//! they are explicitly pruned.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::Result;

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Sync mode accepted by the schema CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    Full,
    Flags,
    Off,
}

impl SyncMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Flags => "flags",
            Self::Off => "off",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "full" => Some(Self::Full),
            "flags" => Some(Self::Flags),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// A row of the `folders` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRecord {
    pub id: i64,
    pub account_id: i64,
    pub path: String,
    pub delimiter: Option<String>,
    /// `special_use` role, e.g. `\\Inbox`, `\\Sent`, `\\Drafts`, `\\Trash`,
    /// `\\Junk`, `\\Archive`.
    pub role: Option<String>,
    pub uidvalidity: Option<i64>,
    pub uidnext: Option<i64>,
    pub highest_modseq: Option<i64>,
    pub sync_mode: SyncMode,
    pub last_synced_at: Option<i64>,
    pub envelope_backfill_since: Option<i64>,
    pub body_backfill_since: Option<i64>,
}

/// Input for [`upsert_folder`].
#[derive(Debug, Clone)]
pub struct UpsertFolder {
    pub account_id: i64,
    pub path: String,
    pub delimiter: Option<String>,
    pub role: Option<String>,
    pub sync_mode: SyncMode,
}

/// Sync cursor update for [`update_sync_cursors`]. `None` leaves the field
/// unchanged; `Some(None)` clears it to NULL.
#[derive(Debug, Clone, Default)]
pub struct SyncCursors {
    pub uidvalidity: Option<Option<i64>>,
    pub uidnext: Option<Option<i64>>,
    pub highest_modseq: Option<Option<i64>>,
    pub last_synced_at: Option<Option<i64>>,
    pub envelope_backfill_since: Option<Option<i64>>,
    pub body_backfill_since: Option<Option<i64>>,
}

fn row_to_folder(row: &rusqlite::Row<'_>) -> rusqlite::Result<FolderRecord> {
    let sync_raw: String = row.get("sync_mode")?;
    Ok(FolderRecord {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        path: row.get("path")?,
        delimiter: row.get("delimiter")?,
        role: row.get("special_use")?,
        uidvalidity: row.get("uidvalidity")?,
        uidnext: row.get("uidnext")?,
        highest_modseq: row.get("highest_modseq")?,
        sync_mode: SyncMode::from_str(&sync_raw).unwrap_or(SyncMode::Full),
        last_synced_at: row.get("last_synced_at")?,
        envelope_backfill_since: row.get("envelope_backfill_since")?,
        body_backfill_since: row.get("body_backfill_since")?,
    })
}

const FOLDER_COLS: &str = "id, account_id, path, delimiter, special_use, uidvalidity, uidnext, \
     highest_modseq, sync_mode, last_synced_at, envelope_backfill_since, body_backfill_since";

/// All folders of an account, ordered by path (case-insensitive).
pub fn list_folders(db: &Connection, account_id: i64) -> Result<Vec<FolderRecord>> {
    let sql = format!(
        "SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 ORDER BY path COLLATE NOCASE"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(params![account_id], row_to_folder)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// One folder by id.
pub fn get_folder(db: &Connection, id: i64) -> Result<Option<FolderRecord>> {
    let sql = format!("SELECT {FOLDER_COLS} FROM folders WHERE id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![id], row_to_folder)
        .optional()?;
    Ok(row)
}

/// Find a folder by `(account_id, path)`.
pub fn get_folder_by_path(
    db: &Connection,
    account_id: i64,
    path: &str,
) -> Result<Option<FolderRecord>> {
    let sql = format!("SELECT {FOLDER_COLS} FROM folders WHERE account_id = ?1 AND path = ?2");
    let row = db
        .prepare(&sql)?
        .query_row(params![account_id, path], row_to_folder)
        .optional()?;
    Ok(row)
}

/// Insert or update a folder keyed by `(account_id, path)`. Returns the id.
pub fn upsert_folder(db: &Connection, folder: &UpsertFolder) -> Result<i64> {
    db.execute(
        "INSERT INTO folders (account_id, path, special_use, sync_mode, delimiter)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(account_id, path) DO UPDATE SET
           special_use = excluded.special_use,
           sync_mode = excluded.sync_mode,
           delimiter = excluded.delimiter",
        params![
            folder.account_id,
            folder.path,
            folder.role,
            folder.sync_mode.as_str(),
            folder.delimiter,
        ],
    )?;
    let id: i64 = db.query_row(
        "SELECT id FROM folders WHERE account_id = ?1 AND path = ?2",
        params![folder.account_id, folder.path],
        |r| r.get(0),
    )?;
    Ok(id)
}

/// Update sync cursors of a folder. Only `Some` fields are written.
pub fn update_sync_cursors(db: &Connection, id: i64, cursors: &SyncCursors) -> Result<bool> {
    let mut sets: Vec<&str> = Vec::new();
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    if let Some(v) = &cursors.uidvalidity {
        sets.push("uidvalidity = ?");
        values.push(Box::new(*v));
    }
    if let Some(v) = &cursors.uidnext {
        sets.push("uidnext = ?");
        values.push(Box::new(*v));
    }
    if let Some(v) = &cursors.highest_modseq {
        sets.push("highest_modseq = ?");
        values.push(Box::new(*v));
    }
    if let Some(v) = &cursors.last_synced_at {
        sets.push("last_synced_at = ?");
        values.push(Box::new(*v));
    }
    if let Some(v) = &cursors.envelope_backfill_since {
        sets.push("envelope_backfill_since = ?");
        values.push(Box::new(*v));
    }
    if let Some(v) = &cursors.body_backfill_since {
        sets.push("body_backfill_since = ?");
        values.push(Box::new(*v));
    }

    if sets.is_empty() {
        return Ok(false);
    }
    values.push(Box::new(id));
    let id_param = values.len();
    let sql = format!(
        "UPDATE folders SET {} WHERE id = ?{}",
        sets.join(", "),
        id_param
    );
    let params_refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let changed = db.execute(&sql, params_refs.as_slice())?;
    Ok(changed > 0)
}

/// Remove FTS5 / vec0 / embedding-state rows whose message no longer exists.
/// Virtual tables do not cascade via foreign keys, so this runs explicitly
/// after message deletes.
pub fn cleanup_search_orphans(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM messages_fts WHERE rowid IN (
           SELECT ft.rowid FROM messages_fts ft
           LEFT JOIN messages m ON m.id = ft.rowid WHERE m.id IS NULL)",
        [],
    )?;
    db.execute(
        "DELETE FROM message_vecs WHERE rowid IN (
           SELECT v.rowid FROM message_vecs v
           LEFT JOIN messages m ON m.id = v.rowid WHERE m.id IS NULL)",
        [],
    )?;
    db.execute(
        "DELETE FROM message_embedding_state WHERE message_id IN (
           SELECT s.message_id FROM message_embedding_state s
           LEFT JOIN messages m ON m.id = s.message_id WHERE m.id IS NULL)",
        [],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Durable UIDVALIDITY relink staging
// ---------------------------------------------------------------------------

/// DDL for the durable relink staging table. Created lazily inside the
/// reset transaction (and ensured on read paths) so no schema migration is
/// needed; `IF NOT EXISTS` keeps it idempotent.
const STAGING_DDL: &str = "
CREATE TABLE IF NOT EXISTS uidvalidity_relink_staging (
  id INTEGER PRIMARY KEY,
  account_id INTEGER NOT NULL,
  folder_id INTEGER NOT NULL,
  message_id_header TEXT,
  gm_msgid TEXT,
  content_hash TEXT,
  kind TEXT NOT NULL CHECK (kind IN ('ai_annotation', 'followup', 'message_security', 'task')),
  task_id INTEGER,
  row_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_uidvalidity_staging_account
  ON uidvalidity_relink_staging(account_id, kind);
";

/// One staged metadata row as read back for relinking.
struct StagedRow {
    id: i64,
    kind: String,
    message_id_header: Option<String>,
    gm_msgid: Option<String>,
    content_hash: Option<String>,
    task_id: Option<i64>,
    row_json: String,
}

/// A staged metadata row (diagnosis view of `uidvalidity_relink_staging`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedMetadataRecord {
    pub id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub kind: String,
    pub message_id_header: Option<String>,
    pub gm_msgid: Option<String>,
    pub task_id: Option<i64>,
    pub created_at: i64,
}

fn row_to_staged_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<StagedMetadataRecord> {
    Ok(StagedMetadataRecord {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        folder_id: row.get("folder_id")?,
        kind: row.get("kind")?,
        message_id_header: row.get("message_id_header")?,
        gm_msgid: row.get("gm_msgid")?,
        task_id: row.get("task_id")?,
        created_at: row.get("created_at")?,
    })
}

const STAGED_COLS: &str = "id, account_id, folder_id, kind, message_id_header, gm_msgid, \
     task_id, created_at";

/// List an account's still-unmatched staged metadata rows (diagnosis).
pub fn list_staged_metadata(db: &Connection, account_id: i64) -> Result<Vec<StagedMetadataRecord>> {
    db.execute_batch(STAGING_DDL)?;
    let sql = format!(
        "SELECT {STAGED_COLS} FROM uidvalidity_relink_staging
         WHERE account_id = ?1 ORDER BY id"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(params![account_id], row_to_staged_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Explicitly prune staged rows created before `created_before_ms`.
/// Unmatched rows otherwise stay durably staged until matched.
pub fn prune_staged_metadata(db: &Connection, created_before_ms: i64) -> Result<usize> {
    db.execute_batch(STAGING_DDL)?;
    let changed = db.execute(
        "DELETE FROM uidvalidity_relink_staging WHERE created_at < ?1",
        params![created_before_ms],
    )?;
    Ok(changed)
}

/// Normalize an RFC 5322 `Message-ID` for identity matching: trim and strip
/// one pair of surrounding angle brackets (otherwise case-sensitive).
fn normalize_message_id_header(raw: &str) -> &str {
    let trimmed = raw.trim();
    match trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        Some(inner) => inner,
        None => trimmed,
    }
}

/// Stage the local user metadata of a folder's messages DURABLY, keyed by
/// `(account_id, message_id_header, gm_msgid)` — RFC `Message-ID` /
/// provider identity, never volatile local row ids. Runs inside the reset
/// transaction so a crash can never leave metadata half-staged. Returns the
/// number of rows staged.
fn stage_folder_metadata(tx: &Transaction<'_>, folder_id: i64) -> Result<usize> {
    let now = now_ms();
    let mut staged = 0usize;

    // ai_annotations (full row — the table cascades on message delete).
    staged += tx.execute(
        "INSERT INTO uidvalidity_relink_staging
           (account_id, folder_id, message_id_header, gm_msgid, content_hash,
            kind, task_id, row_json, created_at)
         SELECT m.account_id, m.folder_id, m.message_id, m.gm_msgid, es.content_hash,
                'ai_annotation', NULL,
                json_object(
                  'category', a.category, 'priority', a.priority, 'summary', a.summary,
                  'action_items_json', a.action_items_json, 'needs_reply', a.needs_reply,
                  'confidence', a.confidence,
                  'user_override_category', a.user_override_category,
                  'model', a.model, 'prompt_version', a.prompt_version,
                  'input_tokens', a.input_tokens, 'output_tokens', a.output_tokens,
                  'cost_usd', a.cost_usd, 'created_at', a.created_at,
                  'addressed_to_me', a.addressed_to_me
                ),
                ?2
         FROM ai_annotations a
         JOIN messages m ON m.id = a.message_id
         LEFT JOIN message_embedding_state es ON es.message_id = m.id
         WHERE m.folder_id = ?1",
        params![folder_id, now],
    )?;

    // followups (full row — cascades on message delete).
    staged += tx.execute(
        "INSERT INTO uidvalidity_relink_staging
           (account_id, folder_id, message_id_header, gm_msgid, content_hash,
            kind, task_id, row_json, created_at)
         SELECT m.account_id, m.folder_id, m.message_id, m.gm_msgid, es.content_hash,
                'followup', NULL,
                json_object(
                  'thread_key', f.thread_key, 'state', f.state,
                  'expects_reply', f.expects_reply, 'checked_at', f.checked_at,
                  'resolved_at', f.resolved_at, 'nudge_draft', f.nudge_draft,
                  'nudged_at', f.nudged_at
                ),
                ?2
         FROM followups f
         JOIN messages m ON m.id = f.message_id
         LEFT JOIN message_embedding_state es ON es.message_id = m.id
         WHERE m.folder_id = ?1",
        params![folder_id, now],
    )?;

    // message_security (full row + the content hash that later gates
    // re-attachment of verified security status).
    staged += tx.execute(
        "INSERT INTO uidvalidity_relink_staging
           (account_id, folder_id, message_id_header, gm_msgid, content_hash,
            kind, task_id, row_json, created_at)
         SELECT m.account_id, m.folder_id, m.message_id, m.gm_msgid, es.content_hash,
                'message_security', NULL,
                json_object(
                  'format', sec.format, 'encrypted', sec.encrypted,
                  'decryption', sec.decryption, 'signature', sec.signature,
                  'signer_fingerprint', sec.signer_fingerprint,
                  'signer_address', sec.signer_address, 'checked_at', sec.checked_at
                ),
                ?2
         FROM message_security sec
         JOIN messages m ON m.id = sec.message_id
         LEFT JOIN message_embedding_state es ON es.message_id = m.id
         WHERE m.folder_id = ?1",
        params![folder_id, now],
    )?;

    // tasks: the task row itself survives (no FK to messages) — stage only
    // its identity and ORIGINAL task_id; the reset detaches `source_id` and
    // the relink re-attaches it in place.
    staged += tx.execute(
        "INSERT INTO uidvalidity_relink_staging
           (account_id, folder_id, message_id_header, gm_msgid, content_hash,
            kind, task_id, row_json, created_at)
         SELECT m.account_id, m.folder_id, m.message_id, m.gm_msgid, es.content_hash,
                'task', t.id, '{}', ?2
         FROM tasks t
         JOIN messages m ON t.source_kind = 'mail' AND m.id = t.source_id
         LEFT JOIN message_embedding_state es ON es.message_id = m.id
         WHERE m.folder_id = ?1",
        params![folder_id, now],
    )?;

    Ok(staged)
}

/// Result of [`reset_folder_uidvalidity`].
#[derive(Debug, Clone)]
pub struct UidValidityReset {
    /// Metadata rows written to the durable staging table by this reset.
    pub staged_rows: usize,
    /// Surviving tasks detached from their source message (`source_id` NULL).
    pub detached_tasks: usize,
    /// Number of messages deleted.
    pub deleted_messages: usize,
    /// Number of op_queue entries dead-lettered (malformed + stale UIDs).
    pub dead_lettered_ops: usize,
}

/// Reset a folder after a UIDVALIDITY change — atomically in one transaction.
///
/// 1. Ensure the durable staging table exists, then stage local user
///    metadata (`ai_annotations`, `followups`, `message_security`, `tasks`
///    with original `task_id`) keyed by `(account_id, message_id_header,
///    gm_msgid)`.
/// 2. Detach surviving tasks' `source_id` BEFORE message rows are deleted
///    (row ids can be reused by the resync; tasks have no FK to messages).
/// 3. Delete the folder's messages and clean FTS5 / vec0 / embedding-state
///    orphans (virtual tables do not cascade).
/// 4. Reset the folder cursors (`uidnext`, backfill windows to NULL so the
///    next sync does a full backfill).
/// 5. Dead-letter ops: malformed legacy payloads are quarantined (they must
///    never abort the reset), and ALL UID-dependent ops (`setFlags`, `move`,
///    `delete`) for this folder whose `uidValidity` is missing or does not
///    match the new UIDVALIDITY. `append` is UID-independent and exempt.
///
/// A crash midway never leaves an empty folder with an old `uidnext`, and
/// staged metadata survives restarts until relinked or pruned.
pub fn reset_folder_uidvalidity(
    tx: &Transaction<'_>,
    folder_id: i64,
    new_uidvalidity: i64,
) -> Result<UidValidityReset> {
    let account_id: i64 = tx.query_row(
        "SELECT account_id FROM folders WHERE id = ?1",
        params![folder_id],
        |r| r.get(0),
    )?;

    // 1. Durable staging (inside this transaction).
    tx.execute_batch(STAGING_DDL)?;
    let staged_rows = stage_folder_metadata(tx, folder_id)?;

    // 2. Detach surviving tasks before row reuse.
    let detached_tasks = tx.execute(
        "UPDATE tasks SET source_id = NULL
         WHERE source_kind = 'mail'
           AND source_id IN (SELECT id FROM messages WHERE folder_id = ?1)",
        params![folder_id],
    )?;

    // 3. Delete messages; clean virtual-table orphans.
    let deleted_messages = tx.execute(
        "DELETE FROM messages WHERE folder_id = ?1",
        params![folder_id],
    )?;
    cleanup_search_orphans(tx)?;

    // 4. Reset cursors: uidnext NULL = full backfill on next sync.
    tx.execute(
        "UPDATE folders SET uidvalidity = ?1, uidnext = NULL,
           envelope_backfill_since = NULL, body_backfill_since = NULL
         WHERE id = ?2",
        params![new_uidvalidity, folder_id],
    )?;

    // 5a. Quarantine malformed legacy payloads (json_valid never raises, so
    // this cannot abort the reset).
    let malformed_ops = tx.execute(
        "UPDATE op_queue SET status = 'dead',
           last_error = 'uidvalidity: malformed payload'
         WHERE account_id = ?1 AND status = 'pending'
           AND json_valid(payload_json) = 0",
        params![account_id],
    )?;

    // 5b. Dead-letter UID-dependent ops of this folder with a missing or
    // mismatched UIDVALIDITY stamp. All remaining pending rows hold valid
    // JSON (5a removed the malformed ones), so json_extract is safe here.
    // `append` is UID-independent and stays ready.
    let stale_ops = tx.execute(
        "UPDATE op_queue SET status = 'dead',
           last_error = 'uidvalidity: folder reset'
         WHERE account_id = ?1 AND status = 'pending'
           AND kind IN ('setFlags', 'move', 'delete')
           AND json_extract(payload_json, '$.folderId') = ?2
           AND (json_extract(payload_json, '$.uidValidity') IS NULL
                OR json_extract(payload_json, '$.uidValidity') != ?3)",
        params![account_id, folder_id, new_uidvalidity],
    )?;

    Ok(UidValidityReset {
        staged_rows,
        detached_tasks,
        deleted_messages,
        dead_lettered_ops: malformed_ops + stale_ops,
    })
}

/// Re-link staged metadata to the account's newly synced messages.
///
/// Matching is strict within the SAME `account_id`, by RFC `Message-ID`
/// and/or `gm_msgid`. Ambiguous matches (several current rows share the
/// identity) and unmatched rows are NOT consumed — they stay durably staged
/// across restarts until a later call matches them or they are explicitly
/// pruned. Returns the number of staging rows consumed.
///
/// * `ai_annotations`: inserted with the full staged row; when the model
///   already re-annotated the re-synced message, only `user_override_category`
///   is merged (a staged override wins over NULL, fresh model fields are
///   never clobbered).
/// * `tasks`: re-attached IN PLACE via `UPDATE tasks SET source_id = ...`
///   with the original `task_id` — never `INSERT OR IGNORE`, which could
///   duplicate tasks or count ignored writes as linked.
/// * `message_security`: restored only when the staged content hash matches
///   the re-synced message's current hash; without a hash, only
///   non-cryptographic metadata (never a `valid` signature status) is
///   restored.
pub fn relink_staged_metadata(tx: &Transaction<'_>, account_id: i64) -> Result<usize> {
    tx.execute_batch(STAGING_DDL)?;

    // Identity index of the account's CURRENT messages.
    let mut by_message_id: HashMap<String, Vec<i64>> = HashMap::new();
    let mut by_gm_msgid: HashMap<String, Vec<i64>> = HashMap::new();
    {
        let mut stmt =
            tx.prepare("SELECT id, message_id, gm_msgid FROM messages WHERE account_id = ?1")?;
        let rows = stmt
            .query_map(params![account_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, message_id, gm_msgid) in rows {
            if let Some(mid) = message_id {
                by_message_id
                    .entry(normalize_message_id_header(&mid).to_string())
                    .or_default()
                    .push(id);
            }
            if let Some(gm) = gm_msgid {
                by_gm_msgid
                    .entry(gm.trim().to_string())
                    .or_default()
                    .push(id);
            }
        }
    }

    // Staged rows for this account, oldest first.
    let staged: Vec<StagedRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, kind, message_id_header, gm_msgid, content_hash, task_id, row_json
             FROM uidvalidity_relink_staging WHERE account_id = ?1 ORDER BY id",
        )?;
        stmt.query_map(params![account_id], |r| {
            Ok(StagedRow {
                id: r.get(0)?,
                kind: r.get(1)?,
                message_id_header: r.get(2)?,
                gm_msgid: r.get(3)?,
                content_hash: r.get(4)?,
                task_id: r.get(5)?,
                row_json: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut linked = 0usize;
    for row in &staged {
        // Candidate current messages: union of identity matches, deduped.
        let mut candidates: Vec<i64> = Vec::new();
        if let Some(header) = &row.message_id_header
            && let Some(ids) = by_message_id.get(normalize_message_id_header(header))
        {
            candidates.extend(ids.iter().copied());
        }
        if let Some(gm) = &row.gm_msgid
            && let Some(ids) = by_gm_msgid.get(gm.trim())
        {
            candidates.extend(ids.iter().copied());
        }
        candidates.sort_unstable();
        candidates.dedup();
        // Unmatched (0) or ambiguous (>1) matches stay durably staged.
        if candidates.len() != 1 {
            continue;
        }
        let new_id = candidates[0];

        // Ok(None) = keep staged; Ok(Some(counts_as_linked)) = consume row.
        let outcome = match row.kind.as_str() {
            "ai_annotation" => relink_ai_annotation(tx, new_id, &row.row_json)?,
            "followup" => relink_followup(tx, new_id, &row.row_json)?,
            "message_security" => {
                relink_message_security(tx, new_id, row.content_hash.as_deref(), &row.row_json)?
            }
            "task" => relink_task(tx, new_id, row.task_id)?,
            _ => None,
        };
        if let Some(counts_as_linked) = outcome {
            tx.execute(
                "DELETE FROM uidvalidity_relink_staging WHERE id = ?1",
                params![row.id],
            )?;
            if counts_as_linked {
                linked += 1;
            }
        }
    }
    Ok(linked)
}

/// Restore a staged AI annotation onto the re-synced message. On conflict
/// (the model already re-annotated it) only `user_override_category` is
/// merged — fresh model fields are never clobbered.
fn relink_ai_annotation(tx: &Transaction<'_>, new_id: i64, row_json: &str) -> Result<Option<bool>> {
    let v: serde_json::Value = serde_json::from_str(row_json)?;
    tx.execute(
        "INSERT INTO ai_annotations
           (message_id, category, priority, summary, action_items_json, needs_reply,
            confidence, user_override_category, model, prompt_version, input_tokens,
            output_tokens, cost_usd, created_at, addressed_to_me)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
         ON CONFLICT(message_id) DO UPDATE SET
           user_override_category = coalesce(excluded.user_override_category,
                                             ai_annotations.user_override_category)",
        params![
            new_id,
            v["category"].as_str().unwrap_or("other"),
            v["priority"].as_i64().unwrap_or(3),
            v["summary"].as_str(),
            v["action_items_json"].as_str(),
            v["needs_reply"].as_i64().unwrap_or(0),
            v["confidence"].as_f64(),
            v["user_override_category"].as_str(),
            v["model"].as_str(),
            v["prompt_version"].as_i64().unwrap_or(1),
            v["input_tokens"].as_i64(),
            v["output_tokens"].as_i64(),
            v["cost_usd"].as_f64(),
            v["created_at"].as_i64().unwrap_or(0),
            v["addressed_to_me"].as_i64().unwrap_or(1),
        ],
    )?;
    Ok(Some(true))
}

/// Restore a staged followup onto the re-synced message.
fn relink_followup(tx: &Transaction<'_>, new_id: i64, row_json: &str) -> Result<Option<bool>> {
    let v: serde_json::Value = serde_json::from_str(row_json)?;
    tx.execute(
        "INSERT OR REPLACE INTO followups
           (message_id, thread_key, state, expects_reply, checked_at, resolved_at,
            nudge_draft, nudged_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            new_id,
            v["thread_key"].as_str().unwrap_or(""),
            v["state"].as_str().unwrap_or("waiting"),
            v["expects_reply"].as_i64(),
            v["checked_at"].as_i64(),
            v["resolved_at"].as_i64(),
            v["nudge_draft"].as_str(),
            v["nudged_at"].as_i64(),
        ],
    )?;
    Ok(Some(true))
}

/// Restore staged message security state onto the re-synced message.
/// Verified security status is re-attached only when the staged content
/// hash matches the message's current hash; without a staged hash, only
/// non-cryptographic metadata (never a `valid` signature) is restored.
/// Returns `Ok(None)` when the row must stay staged.
fn relink_message_security(
    tx: &Transaction<'_>,
    new_id: i64,
    staged_hash: Option<&str>,
    row_json: &str,
) -> Result<Option<bool>> {
    let v: serde_json::Value = serde_json::from_str(row_json)?;
    let signature = v["signature"].as_str().unwrap_or("none");
    match staged_hash {
        Some(hash) => {
            let current_hash: Option<String> = tx
                .query_row(
                    "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
                    params![new_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if current_hash.as_deref() != Some(hash) {
                return Ok(None);
            }
        }
        None => {
            if signature == "valid" {
                return Ok(None);
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO message_security
           (message_id, format, encrypted, decryption, signature,
            signer_fingerprint, signer_address, checked_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            new_id,
            v["format"].as_str().unwrap_or("none"),
            v["encrypted"].as_i64().unwrap_or(0),
            v["decryption"].as_str().unwrap_or("none"),
            signature,
            v["signer_fingerprint"].as_str(),
            v["signer_address"].as_str(),
            v["checked_at"].as_i64().unwrap_or(0),
        ],
    )?;
    Ok(Some(true))
}

/// Re-attach a surviving task to the re-synced message IN PLACE (original
/// `task_id`, `UPDATE` — never `INSERT OR IGNORE`). Returns `Ok(Some(true))`
/// when re-attached, `Ok(Some(false))` when the staging row is consumed
/// without a re-attach (task deleted meanwhile, or the UNIQUE
/// `(source_kind, source_id, title)` dedupe already represents it).
fn relink_task(tx: &Transaction<'_>, new_id: i64, task_id: Option<i64>) -> Result<Option<bool>> {
    let Some(task_id) = task_id else {
        return Ok(Some(false));
    };
    let changed = tx.execute(
        "UPDATE OR IGNORE tasks SET source_id = ?1 WHERE id = ?2",
        params![new_id, task_id],
    )?;
    Ok(Some(changed > 0))
}
