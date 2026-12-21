//! Tasks repository.
//!
//! `tasks.source_id` has no foreign key to `messages` (tasks outlive their
//! source mail). The UIDVALIDITY reset in [`super::folders`] therefore
//! detaches `source_id` before message rows are deleted and re-attaches it
//! in place on relink — never via `INSERT OR IGNORE`, which could duplicate
//! tasks or link them across accounts.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::Result;

/// Task status values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Open,
    Done,
    Dismissed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::Dismissed => "dismissed",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "done" => Self::Done,
            "dismissed" => Self::Dismissed,
            _ => Self::Open,
        }
    }
}

/// A row of the `tasks` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub id: i64,
    pub source_kind: String,
    pub source_id: Option<i64>,
    pub account_id: Option<i64>,
    pub title: String,
    pub notes: Option<String>,
    pub due_date: Option<String>,
    pub status: TaskStatus,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    let status_raw: String = row.get("status")?;
    Ok(TaskRecord {
        id: row.get("id")?,
        source_kind: row.get("source_kind")?,
        source_id: row.get("source_id")?,
        account_id: row.get("account_id")?,
        title: row.get("title")?,
        notes: row.get("notes")?,
        due_date: row.get("due_date")?,
        status: TaskStatus::from_str(&status_raw),
        created_at: row.get("created_at")?,
        completed_at: row.get("completed_at")?,
    })
}

const TASK_COLS: &str = "id, source_kind, source_id, account_id, title, notes, due_date, \
     status, created_at, completed_at";

/// Input for [`insert_task`].
#[derive(Debug, Clone)]
pub struct NewTask {
    pub source_kind: String,
    pub source_id: Option<i64>,
    pub account_id: Option<i64>,
    pub title: String,
    pub notes: Option<String>,
    pub due_date: Option<String>,
    pub created_at: i64,
}

/// Insert a task. Dedupe via `UNIQUE(source_kind, source_id, title)` —
/// returns `None` when a duplicate was ignored.
pub fn insert_task(db: &Connection, task: &NewTask) -> Result<Option<i64>> {
    let changed = db.execute(
        "INSERT OR IGNORE INTO tasks
           (source_kind, source_id, account_id, title, notes, due_date, status, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7)",
        params![
            task.source_kind,
            task.source_id,
            task.account_id,
            task.title,
            task.notes,
            task.due_date,
            task.created_at
        ],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(db.last_insert_rowid()))
}

/// Get one task.
pub fn get_task(db: &Connection, id: i64) -> Result<Option<TaskRecord>> {
    let sql = format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![id], row_to_task)
        .optional()?;
    Ok(row)
}

/// List tasks by status. `open` returns only open tasks; `done` returns
/// done + dismissed. Ordered by due date (NULLs last), then newest first.
pub fn list_tasks(db: &Connection, status: TaskStatus, limit: usize) -> Result<Vec<TaskRecord>> {
    let status_clause = match status {
        TaskStatus::Open => "= 'open'",
        _ => "IN ('done', 'dismissed')",
    };
    let sql = format!(
        "SELECT {TASK_COLS} FROM tasks t
         WHERE t.status {status_clause}
         ORDER BY CASE WHEN t.due_date IS NULL THEN 1 ELSE 0 END, t.due_date, t.created_at DESC
         LIMIT ?1"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map(params![limit as i64], row_to_task)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Update a task's fields.
pub fn update_task(
    db: &Connection,
    id: i64,
    title: Option<&str>,
    notes: Option<Option<&str>>,
    due_date: Option<Option<&str>>,
) -> Result<bool> {
    let mut sets: Vec<&str> = Vec::new();
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(t) = title {
        sets.push("title = ?");
        values.push(Box::new(t.to_string()));
    }
    if let Some(n) = &notes {
        sets.push("notes = ?");
        values.push(Box::new(n.map(str::to_string)));
    }
    if let Some(d) = &due_date {
        sets.push("due_date = ?");
        values.push(Box::new(d.map(str::to_string)));
    }
    if sets.is_empty() {
        return Ok(false);
    }
    values.push(Box::new(id));
    let id_param = values.len();
    let sql = format!(
        "UPDATE tasks SET {} WHERE id = ?{}",
        sets.join(", "),
        id_param
    );
    let params_refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let changed = db.execute(&sql, params_refs.as_slice())?;
    Ok(changed > 0)
}

/// Toggle a task between open and done.
pub fn toggle_task_done(db: &Connection, id: i64, done: bool, at: i64) -> Result<bool> {
    let (status, completed) = if done {
        ("done", Some(at))
    } else {
        ("open", None)
    };
    let changed = db.execute(
        "UPDATE tasks SET status = ?1, completed_at = ?2 WHERE id = ?3",
        params![status, completed, id],
    )?;
    Ok(changed > 0)
}

/// Dismiss a task.
pub fn dismiss_task(db: &Connection, id: i64, at: i64) -> Result<bool> {
    let changed = db.execute(
        "UPDATE tasks SET status = 'dismissed', completed_at = ?1 WHERE id = ?2",
        params![at, id],
    )?;
    Ok(changed > 0)
}

/// Delete a task.
pub fn delete_task(db: &Connection, id: i64) -> Result<bool> {
    let changed = db.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
    Ok(changed > 0)
}

/// Task suggestion from the latest annotated message in the thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadTaskSuggestion {
    pub message_id: i64,
    pub account_id: i64,
    pub label: String,
    pub due: Option<String>,
    /// `true` once accepted into `tasks` (`status IN ('open', 'done')`).
    pub accepted: bool,
}

/// Returns the current task suggestion for a thread, if any.
///
/// Returns `None` when no annotated message has an action item or when the
/// suggestion was explicitly dismissed (`tasks.status = 'dismissed'`).
pub fn get_thread_task_suggestion(
    db: &Connection,
    thread_key: &str,
) -> Result<Option<ThreadTaskSuggestion>> {
    let row: Option<(i64, i64, String, Option<String>)> = db
        .query_row(
            "SELECT m.id, m.account_id,
                    json_extract(a.action_items_json, '$[0].title') AS label,
                    json_extract(a.action_items_json, '$[0].due') AS due
             FROM ai_annotations a
             JOIN messages m ON m.id = a.message_id
             WHERE m.thread_key = ?1
               AND json_array_length(coalesce(a.action_items_json, '[]')) > 0
             ORDER BY m.date DESC
             LIMIT 1",
            params![thread_key],
            |r| {
                let label: Option<String> = r.get(2)?;
                let due: Option<String> = r.get(3)?;
                Ok((r.get(0)?, r.get(1)?, label.unwrap_or_default(), due))
            },
        )
        .optional()?;
    let Some((message_id, account_id, label, due)) = row else {
        return Ok(None);
    };
    let label = label.trim().to_owned();
    if label.is_empty() {
        return Ok(None);
    }
    let existing_status: Option<String> = db
        .query_row(
            "SELECT t.status
             FROM tasks t
             JOIN messages m ON m.id = t.source_id
             WHERE t.source_kind = 'mail' AND m.thread_key = ?1
             ORDER BY t.id DESC
             LIMIT 1",
            params![thread_key],
            |r| r.get(0),
        )
        .optional()?;
    match existing_status.as_deref() {
        Some("dismissed") => Ok(None),
        Some(_) => Ok(Some(ThreadTaskSuggestion {
            message_id,
            account_id,
            label,
            due,
            accepted: true,
        })),
        None => Ok(Some(ThreadTaskSuggestion {
            message_id,
            account_id,
            label,
            due,
            accepted: false,
        })),
    }
}

/// Accepts or dismisses a thread's task suggestion: - `accept = true`: creates an
/// `'open'` task (`source_kind = 'mail'`) - `accept = false`: inserts a
/// `'dismissed'` marker so the suggestion does not reappear.
///
/// Returns `Ok(Some(task_id))` when a new task row was inserted.
pub fn decide_task_suggestion(
    db: &Connection,
    thread_key: &str,
    accept: bool,
    now_ms: i64,
) -> Result<Option<i64>> {
    struct Row {
        message_id: i64,
        account_id: i64,
        subject: Option<String>,
        raw_label: Option<String>,
        due: Option<String>,
    }
    let row = db
        .query_row(
            "SELECT m.id, m.account_id, m.subject,
                    json_extract(a.action_items_json, '$[0].title') AS label,
                    json_extract(a.action_items_json, '$[0].due') AS due
             FROM ai_annotations a
             JOIN messages m ON m.id = a.message_id
             WHERE m.thread_key = ?1
               AND json_array_length(coalesce(a.action_items_json, '[]')) > 0
             ORDER BY m.date DESC
             LIMIT 1",
            params![thread_key],
            |r| {
                Ok(Row {
                    message_id: r.get(0)?,
                    account_id: r.get(1)?,
                    subject: r.get(2)?,
                    raw_label: r.get(3)?,
                    due: r.get(4)?,
                })
            },
        )
        .optional()?;
    let Some(Row {
        message_id,
        account_id,
        subject,
        raw_label: Some(raw_label),
        due,
    }) = row
    else {
        return Ok(None);
    };
    let title: String = raw_label.trim().chars().take(200).collect();
    if title.is_empty() {
        return Ok(None);
    }
    let notes = subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Aus: {s}"));
    let status = if accept { "open" } else { "dismissed" };
    let changed = db.execute(
        "INSERT OR IGNORE INTO tasks
           (source_kind, source_id, account_id, title, notes, due_date, status, created_at)
         VALUES ('mail', ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![message_id, account_id, title, notes, due, status, now_ms],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(db.last_insert_rowid()))
}
