//! Settings and AI state repositories.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{DbError, Result};

// ---------------------------------------------------------------------------
// Settings (migration 001)
// ---------------------------------------------------------------------------

/// Get a setting value.
pub fn get_setting(db: &Connection, key: &str) -> Result<Option<String>> {
    let row = db
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row)
}

/// Get many settings at once. Returns a map of the keys that exist.
pub fn get_many_settings(
    db: &Connection,
    keys: &[&str],
) -> Result<std::collections::HashMap<String, String>> {
    if keys.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let keys_json = serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_string());
    let mut stmt = db.prepare(
        "SELECT key, value FROM settings WHERE key IN (SELECT value FROM json_each(?1))",
    )?;
    let rows = stmt
        .query_map(params![keys_json], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().collect())
}

/// Set a setting value (upsert).
pub fn set_setting(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Delete a setting.
pub fn delete_setting(db: &Connection, key: &str) -> Result<bool> {
    let changed = db.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
    Ok(changed > 0)
}

// ---------------------------------------------------------------------------
// AI state: annotations, decisions, jobs, usage (migrations 001/013/020/032/033)
// ---------------------------------------------------------------------------

/// Input for [`save_ai_annotation`] — the model's triage result.
///
/// Deliberately has no `user_override_category` field: a manual correction
/// permanently overrides the model and must only be written through
/// [`set_user_override_category`].
#[derive(Debug, Clone)]
pub struct AiAnnotationInput {
    pub message_id: i64,
    pub category: String,
    pub priority: i64,
    pub summary: Option<String>,
    pub action_items_json: Option<String>,
    pub needs_reply: bool,
    pub confidence: Option<f64>,
    pub model: Option<String>,
    pub prompt_version: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub addressed_to_me: bool,
    pub created_at: i64,
}

/// Save (upsert) an AI triage annotation for a message.
///
/// `user_override_category` is omitted from both the INSERT and the
/// `ON CONFLICT DO UPDATE` clause: a model re-run must never overwrite a
/// user's manual category correction with `None`.
pub fn save_ai_annotation(db: &Connection, input: &AiAnnotationInput) -> Result<()> {
    db.execute(
        "INSERT INTO ai_annotations
           (message_id, category, priority, summary, action_items_json, needs_reply,
            confidence, model, prompt_version, input_tokens,
            output_tokens, cost_usd, created_at, addressed_to_me)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
         ON CONFLICT(message_id) DO UPDATE SET
           category = excluded.category, priority = excluded.priority,
           summary = excluded.summary, action_items_json = excluded.action_items_json,
           needs_reply = excluded.needs_reply, confidence = excluded.confidence,
           model = excluded.model, prompt_version = excluded.prompt_version,
           input_tokens = excluded.input_tokens, output_tokens = excluded.output_tokens,
           cost_usd = excluded.cost_usd, created_at = excluded.created_at,
           addressed_to_me = excluded.addressed_to_me",
        params![
            input.message_id,
            input.category,
            input.priority,
            input.summary,
            input.action_items_json,
            if input.needs_reply { 1i64 } else { 0i64 },
            input.confidence,
            input.model,
            input.prompt_version,
            input.input_tokens,
            input.output_tokens,
            input.cost_usd,
            input.created_at,
            if input.addressed_to_me { 1i64 } else { 0i64 },
        ],
    )?;
    Ok(())
}

/// Set (or clear, with `None`) the manual category override for a message.
/// This is the only write path for `user_override_category` — explicit user
/// actions, never the model upsert.
///
/// When a message has no existing `ai_annotations` row yet (for instance
/// when Ferris is off or hasn't triaged it yet), setting a category inserts
/// a minimal manual row (`model = 'manual', prompt_version = 0`) so the
/// override takes effect immediately. Clearing (`None`) deletes such a
/// manual-only row so `coalesce(user_override_category, category)` reverts
/// to uncategorized instead of keeping the old manual category.
pub fn set_user_override_category(
    db: &Connection,
    message_id: i64,
    category: Option<&str>,
) -> Result<bool> {
    let changed = match category {
        Some(cat) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            db.execute(
                "INSERT INTO ai_annotations
                   (message_id, category, priority, needs_reply, user_override_category,
                    model, prompt_version, created_at)
                 VALUES (?1, ?2, 3, 0, ?2, 'manual', 0, ?3)
                 ON CONFLICT(message_id) DO UPDATE SET
                   user_override_category = excluded.user_override_category",
                params![message_id, cat, now_ms],
            )?
        }
        None => {
            let deleted = db.execute(
                "DELETE FROM ai_annotations
                 WHERE message_id = ?1 AND model = 'manual' AND prompt_version = 0",
                params![message_id],
            )?;
            if deleted > 0 {
                deleted
            } else {
                db.execute(
                    "UPDATE ai_annotations SET user_override_category = NULL WHERE message_id = ?1",
                    params![message_id],
                )?
            }
        }
    };
    Ok(changed > 0)
}

/// Input for [`save_ai_decision`].
#[derive(Debug, Clone, Default)]
pub struct AiDecisionInput {
    pub message_id: i64,
    pub model: String,
    pub category: Option<String>,
    pub category_confidence: Option<f64>,
    pub priority_score: Option<f64>,
    pub needs_reply: Option<f64>,
    pub addressed_to_me: Option<f64>,
    pub has_request: Option<f64>,
    pub proposes_meeting: Option<f64>,
    pub phishing: Option<f64>,
    pub phishing_signals_json: Option<String>,
    pub spam: Option<f64>,
    pub created_at: i64,
}

/// Save (upsert) a decision-model result for a message.
pub fn save_ai_decision(db: &Connection, input: &AiDecisionInput) -> Result<()> {
    db.execute(
        "INSERT INTO ai_decisions
           (message_id, model, category, category_confidence, priority_score, needs_reply,
            addressed_to_me, has_request, proposes_meeting, phishing, phishing_signals_json,
            spam, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(message_id) DO UPDATE SET
           model = excluded.model, category = excluded.category,
           category_confidence = excluded.category_confidence,
           priority_score = excluded.priority_score, needs_reply = excluded.needs_reply,
           addressed_to_me = excluded.addressed_to_me, has_request = excluded.has_request,
           proposes_meeting = excluded.proposes_meeting, phishing = excluded.phishing,
           phishing_signals_json = excluded.phishing_signals_json, spam = excluded.spam,
           created_at = excluded.created_at",
        params![
            input.message_id,
            input.model,
            input.category,
            input.category_confidence,
            input.priority_score,
            input.needs_reply,
            input.addressed_to_me,
            input.has_request,
            input.proposes_meeting,
            input.phishing,
            input.phishing_signals_json,
            input.spam,
            input.created_at,
        ],
    )?;
    Ok(())
}

/// AI job kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiJobKind {
    Triage,
    Draft,
    Events,
}

impl AiJobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Triage => "triage",
            Self::Draft => "draft",
            Self::Events => "events",
        }
    }
}

/// A row of the `ai_jobs` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiJobRecord {
    pub id: i64,
    pub message_id: i64,
    pub kind: AiJobKind,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: Option<i64>,
    pub last_error: Option<String>,
    /// Part of a scan that the user asked for, not of the sorting of new mail.
    pub requested: bool,
}

fn row_to_ai_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<AiJobRecord> {
    let kind_raw: String = row.get("kind")?;
    let kind = match kind_raw.as_str() {
        "draft" => AiJobKind::Draft,
        "events" => AiJobKind::Events,
        _ => AiJobKind::Triage,
    };
    Ok(AiJobRecord {
        id: row.get("id")?,
        message_id: row.get("message_id")?,
        kind,
        status: row.get("status")?,
        attempts: row.get("attempts")?,
        next_attempt_at: row.get("next_attempt_at")?,
        last_error: row.get("last_error")?,
        requested: row.get("requested")?,
    })
}

/// Enqueue an AI job (dedupe via `UNIQUE(message_id, kind)`). Returns the
/// job's id — for a duplicate, the *existing* row's id, never
/// `last_insert_rowid()` (which would be an unrelated earlier insert).
pub fn enqueue_ai_job(db: &Connection, message_id: i64, kind: AiJobKind) -> Result<i64> {
    let inserted: Option<i64> = db
        .query_row(
            "INSERT INTO ai_jobs (message_id, kind, status) VALUES (?1, ?2, 'pending')
             ON CONFLICT(message_id, kind) DO NOTHING
             RETURNING id",
            params![message_id, kind.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    let existing = db.query_row(
        "SELECT id FROM ai_jobs WHERE message_id = ?1 AND kind = ?2",
        params![message_id, kind.as_str()],
        |r| r.get(0),
    )?;
    Ok(existing)
}

/// Claim the next pending AI job (atomic transition to `running`).
/// Returns the claimed job, or `None` when the queue is empty.
pub fn claim_next_ai_job(db: &Connection, now: i64) -> Result<Option<AiJobRecord>> {
    let job: Option<AiJobRecord> = db
        .query_row(
            "SELECT id, message_id, kind, status, attempts, next_attempt_at, last_error, requested
             FROM ai_jobs
             WHERE status = 'pending' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1)
             ORDER BY (kind = 'events'), requested, id
             LIMIT 1",
            params![now],
            row_to_ai_job,
        )
        .optional()?;
    let Some(job) = job else {
        return Ok(None);
    };
    let changed = db.execute(
        "UPDATE ai_jobs SET status = 'running' WHERE id = ?1 AND status = 'pending'",
        params![job.id],
    )?;
    if changed == 0 {
        return Ok(None); // lost the race
    }
    Ok(Some(AiJobRecord {
        status: "running".to_string(),
        ..job
    }))
}

/// How a claimed job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiJobResult<'a> {
    /// Finished, or skipped for the given reason. The row stays so that the
    /// message is not picked up again.
    Done(Option<&'a str>),
    /// Not the job's fault: try again at the given time.
    Later { at: i64, error: Option<&'a str> },
    /// The job failed. Without a retry time it is given up.
    Failed {
        retry_at: Option<i64>,
        error: &'a str,
    },
}

/// Record how a claimed job ended.
pub fn finish_ai_job(db: &Connection, id: i64, result: AiJobResult<'_>) -> Result<()> {
    let (status, failed, next_attempt_at, error) = match result {
        AiJobResult::Done(note) => ("done", false, None, note),
        AiJobResult::Later { at, error } => ("pending", false, Some(at), error),
        AiJobResult::Failed {
            retry_at: Some(at),
            error,
        } => ("pending", true, Some(at), Some(error)),
        AiJobResult::Failed {
            retry_at: None,
            error,
        } => ("error", true, None, Some(error)),
    };
    db.execute(
        "UPDATE ai_jobs SET status = ?1, attempts = attempts + ?2, next_attempt_at = ?3,
                last_error = ?4
         WHERE id = ?5",
        params![status, failed, next_attempt_at, error, id],
    )?;
    Ok(())
}

/// Log AI usage for a day+model (upsert, accumulates).
pub fn log_ai_usage(
    db: &Connection,
    day: &str,
    model: &str,
    input_tokens: i64,
    output_tokens: i64,
    cost_usd: f64,
) -> Result<()> {
    db.execute(
        "INSERT INTO ai_usage_log (day, model, requests, input_tokens, output_tokens, cost_usd)
         VALUES (?1, ?2, 1, ?3, ?4, ?5)
         ON CONFLICT(day, model) DO UPDATE SET
           requests = requests + 1,
           input_tokens = input_tokens + excluded.input_tokens,
           output_tokens = output_tokens + excluded.output_tokens,
           cost_usd = cost_usd + excluded.cost_usd",
        params![day, model, input_tokens, output_tokens, cost_usd],
    )?;
    Ok(())
}

/// Daily + monthly cost summary from `ai_usage_log`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiUsageSummary {
    pub today_cost_usd: f64,
    pub month_cost_usd: f64,
}

/// Strict `YYYY-MM-DD` shape: ASCII digits with dashes at byte 4 and 7.
/// Validated before any slicing or comparison so non-ASCII input can never
/// panic on byte offsets and `%`/`_` can never act as `LIKE` wildcards.
fn is_valid_day(day: &str) -> bool {
    let b = day.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Get the daily and monthly AI usage cost. `today` must be a strict
/// `YYYY-MM-DD` day; anything else is rejected instead of being passed raw
/// into a `LIKE` prefix.
pub fn get_daily_monthly_usage(db: &Connection, today: &str) -> Result<AiUsageSummary> {
    if !is_valid_day(today) {
        return Err(DbError::InvalidInput("day must be YYYY-MM-DD"));
    }
    let month = &today[..7]; // safe: validated ASCII shape above
    let today_cost: f64 = db.query_row(
        "SELECT coalesce(sum(cost_usd), 0) FROM ai_usage_log WHERE day = ?1",
        params![today],
        |r| r.get(0),
    )?;
    // Equality on the month prefix, not `LIKE month || '-%'`: no wildcard
    // interpretation of the validated input.
    let month_cost: f64 = db.query_row(
        "SELECT coalesce(sum(cost_usd), 0) FROM ai_usage_log WHERE substr(day, 1, 7) = ?1",
        params![month],
        |r| r.get(0),
    )?;
    Ok(AiUsageSummary {
        today_cost_usd: today_cost,
        month_cost_usd: month_cost,
    })
}
