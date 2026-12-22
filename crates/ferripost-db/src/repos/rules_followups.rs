//! Rules and follow-ups repositories.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::Result;

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Rules (migration 007)
// ---------------------------------------------------------------------------

/// A row of the `rules` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRecord {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub source_text: String,
    pub rule_json: String,
    pub needs_ai: bool,
    pub enabled: bool,
    pub hits: i64,
    pub created_at: i64,
}

fn row_to_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<RuleRecord> {
    Ok(RuleRecord {
        id: row.get("id")?,
        name: row.get("name")?,
        description: row.get("description")?,
        source_text: row.get("source_text")?,
        rule_json: row.get("rule_json")?,
        needs_ai: row.get::<_, i64>("needs_ai")? != 0,
        enabled: row.get::<_, i64>("enabled")? != 0,
        hits: row.get("hits")?,
        created_at: row.get("created_at")?,
    })
}

const RULE_COLS: &str =
    "id, name, description, source_text, rule_json, needs_ai, enabled, hits, created_at";

/// Insert a rule. Returns the new id.
pub fn insert_rule(
    db: &Connection,
    name: &str,
    description: Option<&str>,
    source_text: &str,
    rule_json: &str,
    needs_ai: bool,
) -> Result<i64> {
    db.execute(
        "INSERT INTO rules (name, description, source_text, rule_json, needs_ai, enabled, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
        params![
            name,
            description,
            source_text,
            rule_json,
            if needs_ai { 1i64 } else { 0i64 },
            now_ms()
        ],
    )?;
    Ok(db.last_insert_rowid())
}

/// Get one rule.
pub fn get_rule(db: &Connection, id: i64) -> Result<Option<RuleRecord>> {
    let sql = format!("SELECT {RULE_COLS} FROM rules WHERE id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![id], row_to_rule)
        .optional()?;
    Ok(row)
}

/// All rules, newest first.
pub fn list_rules(db: &Connection) -> Result<Vec<RuleRecord>> {
    let sql = format!("SELECT {RULE_COLS} FROM rules ORDER BY id DESC");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map([], row_to_rule)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Only enabled rules (for the triage pipeline).
pub fn list_enabled_rules(db: &Connection) -> Result<Vec<RuleRecord>> {
    let sql = format!("SELECT {RULE_COLS} FROM rules WHERE enabled = 1 ORDER BY id");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map([], row_to_rule)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Enable/disable a rule.
pub fn set_rule_enabled(db: &Connection, id: i64, enabled: bool) -> Result<()> {
    db.execute(
        "UPDATE rules SET enabled = ?1 WHERE id = ?2",
        params![if enabled { 1i64 } else { 0i64 }, id],
    )?;
    Ok(())
}

/// Delete a rule.
pub fn delete_rule(db: &Connection, id: i64) -> Result<bool> {
    let changed = db.execute("DELETE FROM rules WHERE id = ?1", params![id])?;
    Ok(changed > 0)
}

/// Increment the hit counter of a rule.
pub fn record_rule_hit(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "UPDATE rules SET hits = hits + 1 WHERE id = ?1",
        params![id],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Followups (migrations 005 + 010 + 018)
// ---------------------------------------------------------------------------

/// Follow-up state values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FollowupState {
    Waiting,
    Resolved,
    Dismissed,
}

impl FollowupState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
        }
    }
}

/// A row of the `followups` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowupRecord {
    pub message_id: i64,
    pub thread_key: String,
    pub state: FollowupState,
    pub expects_reply: Option<bool>,
    pub checked_at: Option<i64>,
    pub resolved_at: Option<i64>,
    pub nudge_draft: Option<String>,
    pub nudged_at: Option<i64>,
}

fn row_to_followup(row: &rusqlite::Row<'_>) -> rusqlite::Result<FollowupRecord> {
    let state_raw: String = row.get("state")?;
    let state = match state_raw.as_str() {
        "resolved" => FollowupState::Resolved,
        "dismissed" => FollowupState::Dismissed,
        _ => FollowupState::Waiting,
    };
    Ok(FollowupRecord {
        message_id: row.get("message_id")?,
        thread_key: row.get("thread_key")?,
        state,
        expects_reply: row.get::<_, Option<i64>>("expects_reply")?.map(|v| v != 0),
        checked_at: row.get("checked_at")?,
        resolved_at: row.get("resolved_at")?,
        nudge_draft: row.get("nudge_draft")?,
        nudged_at: row.get("nudged_at")?,
    })
}

const FOLLOWUP_COLS: &str = "message_id, thread_key, state, expects_reply, checked_at, \
     resolved_at, nudge_draft, nudged_at";

/// Insert or update a followup entry.
pub fn upsert_followup(
    db: &Connection,
    message_id: i64,
    thread_key: &str,
    state: FollowupState,
    expects_reply: Option<bool>,
    checked_at: Option<i64>,
) -> Result<()> {
    db.execute(
        "INSERT INTO followups (message_id, thread_key, state, expects_reply, checked_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(message_id) DO UPDATE SET
           thread_key = excluded.thread_key,
           state = excluded.state,
           expects_reply = excluded.expects_reply,
           checked_at = excluded.checked_at",
        params![
            message_id,
            thread_key,
            state.as_str(),
            expects_reply.map(|b| if b { 1i64 } else { 0i64 }),
            checked_at
        ],
    )?;
    Ok(())
}

/// Get one followup.
pub fn get_followup(db: &Connection, message_id: i64) -> Result<Option<FollowupRecord>> {
    let sql = format!("SELECT {FOLLOWUP_COLS} FROM followups WHERE message_id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![message_id], row_to_followup)
        .optional()?;
    Ok(row)
}

/// Open (waiting, expects_reply) followups, oldest sent first.
pub fn list_open_followups(db: &Connection) -> Result<Vec<FollowupRecord>> {
    let sql = format!(
        "SELECT {FOLLOWUP_COLS} FROM followups
         WHERE state = 'waiting' AND expects_reply = 1
         ORDER BY message_id"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map([], row_to_followup)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Resolve a followup (a reply arrived).
pub fn resolve_followup(db: &Connection, message_id: i64, resolved_at: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE followups SET state = 'resolved', resolved_at = ?1
         WHERE message_id = ?2 AND state = 'waiting'",
        params![resolved_at, message_id],
    )?;
    Ok(changed > 0)
}

/// Dismiss a followup.
pub fn dismiss_followup(db: &Connection, message_id: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE followups SET state = 'dismissed' WHERE message_id = ?1 AND state = 'waiting'",
        params![message_id],
    )?;
    Ok(changed > 0)
}

/// Cache a nudge draft on the followup (generate once, show on next open).
pub fn cache_nudge_draft(db: &Connection, message_id: i64, draft: &str) -> Result<()> {
    db.execute(
        "UPDATE followups SET nudge_draft = ?1
          WHERE message_id = ?2 AND coalesce(nudge_draft, '') <> ?1",
        params![draft, message_id],
    )?;
    Ok(())
}

/// Mark a followup as nudged at the given timestamp.
pub fn mark_followup_nudged(db: &Connection, message_id: i64, at: i64) -> Result<()> {
    db.execute(
        "UPDATE followups SET nudged_at = ?1 WHERE message_id = ?2",
        params![at, message_id],
    )?;
    Ok(())
}

/// The reminder about this message did not go out after all.
pub fn forget_nudge(db: &Connection, message_id: i64) -> Result<()> {
    db.execute(
        "UPDATE followups SET nudged_at = NULL WHERE message_id = ?1",
        params![message_id],
    )?;
    Ok(())
}

/// Delete a followup.
pub fn delete_followup(db: &Connection, message_id: i64) -> Result<bool> {
    let changed = db.execute(
        "DELETE FROM followups WHERE message_id = ?1",
        params![message_id],
    )?;
    Ok(changed > 0)
}
