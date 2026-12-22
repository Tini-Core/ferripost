//! Tasks <-> CalDAV VTODO bidirectional sync.
//!
//! Maps `title<->SUMMARY`, `notes<->DESCRIPTION`, `due<->DUE`,
//! `done<->STATUS:COMPLETED+COMPLETED+PERCENT-COMPLETE:100`,
//! `source_mail<->X-FERRIPOST-MESSAGE-ID + URL:mid:<id>`. Only changed fields are
//! patched; `RRULE`, `PRIORITY`, `VALARM`, `RELATED-TO`, `X-*` are preserved.
//! `task_caldav` holds the SHA-256 `fields_hash` and the ETag that were last in
//! step. When a task changed on both sides, the server's version stays in the
//! task and the local one becomes a task of its own, so neither is lost.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::calendar::ics::{Component, Property, parse_calendar, serialize_calendar};
use crate::calendar::repo::{self, CalObjectRow, CalendarRow};
use crate::calendar::tz::format_utc_ics;

pub const MESSAGE_ID_PROP: &str = "X-FERRIPOST-MESSAGE-ID";
/// A change that the server refused is offered again after this time.
const RETRY_REFUSED_MS: i64 = 24 * 3600 * 1000;
/// Setting with the id of the calendar whose task list is kept in sync.
const TASKS_CALENDAR_KEY: &str = "tasks.caldavCalendar";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFields {
    pub title: String,
    pub notes: Option<String>,
    /// `YYYY-MM-DD` or `None`.
    pub due: Option<String>,
    pub done: bool,
}

#[derive(Debug, Clone)]
pub struct TodoFields {
    pub uid: String,
    pub title: String,
    pub notes: Option<String>,
    pub due: Option<String>,
    pub done: bool,
    /// RFC Message-ID from X-FERRIPOST-MESSAGE-ID (without angle brackets).
    pub message_id: Option<String>,
}

impl TodoFields {
    fn task_fields(&self) -> TaskFields {
        TaskFields {
            title: self.title.clone(),
            notes: self.notes.clone(),
            due: self.due.clone(),
            done: self.done,
        }
    }
}

/// SHA-256 hash of the sync fields with normalized line endings and edge
/// whitespace.
pub fn fields_hash(f: &TaskFields) -> String {
    let norm = |s: &Option<String>| -> Option<String> {
        s.as_ref().map(|v| {
            let n = v.replace("\r\n", "\n").replace('\r', "\n");
            let t = n.trim();
            if t.is_empty() {
                String::new()
            } else {
                t.to_owned()
            }
        })
    };
    let payload = format!(
        "{}\u{0}{}\u{0}{}\u{0}{}",
        f.title.trim(),
        norm(&f.notes).unwrap_or_default(),
        f.due.as_deref().unwrap_or(""),
        f.done
    );
    let digest = Sha256::digest(payload.as_bytes());
    hex::encode(digest)
}

mod hex {
    pub fn encode(bytes: impl AsRef<[u8]>) -> String {
        bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn text_of(comp: &Component, name: &str) -> Option<String> {
    comp.prop_text(name)
}

fn todo_of(root: &Component) -> Option<&Component> {
    let all: Vec<&Component> = root.children_named("VTODO").collect();
    all.iter()
        .find(|c| !c.has_prop("RECURRENCE-ID"))
        .copied()
        .or_else(|| all.first().copied())
}

/// Due as wall date; UTC instants in the system zone, otherwise the wall
/// date of its own zone.
fn due_date(comp: &Component) -> Option<String> {
    let info = crate::calendar::ics::read_time(comp.prop("DUE"), None)?;
    if info.all_day {
        return Some(info.wall.to_date_string());
    }
    if info.tzid.as_deref() == Some("UTC") {
        let zone = crate::calendar::tz::resolve_zone(None);
        return Some(zone.utc_to_wall(info.utc_ms).to_date_string());
    }
    Some(info.wall.to_date_string())
}

/// Read a VTODO resource into task fields.
pub fn read_todo(ics: &str) -> Result<TodoFields, String> {
    let root = parse_calendar(ics).map_err(|e| e.to_string())?;
    let comp = todo_of(&root).ok_or("no VTODO")?;
    let uid = text_of(comp, "UID").ok_or("UID fehlt")?;
    let status = text_of(comp, "STATUS").map(|s| s.to_ascii_uppercase());
    let percent = comp
        .prop_value("PERCENT-COMPLETE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let done = status.as_deref() == Some("COMPLETED")
        || status.as_deref() == Some("CANCELLED")
        || comp.has_prop("COMPLETED")
        || percent >= 100;
    let mid = text_of(comp, MESSAGE_ID_PROP)
        .map(|m| m.trim_start_matches('<').trim_end_matches('>').to_owned());
    let title = text_of(comp, "SUMMARY")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(ohne Titel)".to_owned());
    Ok(TodoFields {
        uid,
        title,
        notes: text_of(comp, "DESCRIPTION"),
        due: due_date(comp),
        done,
        message_id: mid,
    })
}

fn set_text_prop(comp: &mut Component, name: &str, value: Option<&str>) {
    comp.remove_props(name);
    if let Some(v) = value
        && !v.is_empty()
    {
        comp.set_prop(name, v);
    }
}

fn apply_fields(comp: &mut Component, next: &TaskFields, prev: Option<&TaskFields>, now_ms: i64) {
    let title_changed = prev.is_none_or(|p| p.title.trim() != next.title.trim());
    if title_changed {
        set_text_prop(comp, "SUMMARY", Some(&next.title));
    }
    let notes_changed = prev
        .is_none_or(|p| p.notes.as_deref().unwrap_or("") != next.notes.as_deref().unwrap_or(""));
    if notes_changed {
        set_text_prop(comp, "DESCRIPTION", next.notes.as_deref());
    }
    let due_changed = prev.is_none_or(|p| p.due != next.due);
    if due_changed {
        comp.remove_props("DUE");
        if let Some(due) = &next.due {
            let mut prop = Property::new("DUE", &due.replace('-', ""));
            prop.set_param("VALUE", "DATE");
            comp.add_prop(prop);
        }
    }
    let done_changed = prev.is_none_or(|p| p.done != next.done);
    if done_changed {
        comp.remove_props("STATUS");
        comp.remove_props("COMPLETED");
        comp.remove_props("PERCENT-COMPLETE");
        if next.done {
            comp.set_prop("STATUS", "COMPLETED");
            comp.set_prop("COMPLETED", &format_utc_ics(now_ms));
            comp.set_prop("PERCENT-COMPLETE", "100");
        } else {
            comp.set_prop("STATUS", "NEEDS-ACTION");
        }
    }
    comp.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    comp.set_prop("LAST-MODIFIED", &format_utc_ics(now_ms));
    let seq = comp
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    comp.set_prop("SEQUENCE", &(seq + 1).to_string());
}

/// New VTODO object (VCALENDAR wrapper) from a task.
pub fn build_todo_ics(
    uid: &str,
    fields: &TaskFields,
    now_ms: i64,
    message_id: Option<&str>,
) -> String {
    let mut root = Component::new("VCALENDAR");
    root.set_prop("VERSION", "2.0");
    root.set_prop("PRODID", crate::calendar::ics::PRODID);
    let mut comp = Component::new("VTODO");
    comp.set_prop("UID", uid);
    comp.set_prop("CREATED", &format_utc_ics(now_ms));
    apply_fields(&mut comp, fields, None, now_ms);
    // Freshly created: start the sequence at 0
    comp.set_prop("SEQUENCE", "0");
    if let Some(mid) = message_id {
        let mid = mid.trim_start_matches('<').trim_end_matches('>');
        comp.set_prop(MESSAGE_ID_PROP, mid);
        // Back link as a URI (RFC 2392 mid:)
        comp.set_prop("URL", &format!("mid:{mid}"));
    }
    root.children.push(comp);
    serialize_calendar(&root)
}

/// Change only the fields that differ between `prev` (server state) and
/// `next` (local), leaving everything else untouched (RRULE, PRIORITY,
/// VALARM, RELATED-TO, X-* are preserved).
pub fn patch_todo_ics(
    ics: &str,
    next: &TaskFields,
    prev: &TaskFields,
    now_ms: i64,
) -> Result<String, String> {
    let mut root = parse_calendar(ics).map_err(|e| e.to_string())?;
    // Find the VTODO component index
    let idx = root
        .children
        .iter()
        .position(|c| c.name == "VTODO" && !c.has_prop("RECURRENCE-ID"))
        .or_else(|| root.children.iter().position(|c| c.name == "VTODO"))
        .ok_or("no VTODO")?;
    apply_fields(&mut root.children[idx], next, Some(prev), now_ms);
    Ok(serialize_calendar(&root))
}

// --- Reconciler -----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TaskRow {
    pub id: i64,
    pub source_kind: String,
    pub source_id: Option<i64>,
    pub title: String,
    pub notes: Option<String>,
    pub due_date: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct MappingRow {
    pub task_id: i64,
    pub calendar_id: i64,
    pub uid: String,
    pub synced_hash: Option<String>,
    pub synced_etag: Option<String>,
}

#[derive(Debug, Default)]
pub struct ReconcileResult {
    pub tasks_changed: bool,
    pub queued: bool,
    /// Titles of the local versions that became tasks of their own.
    pub kept_aside: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ReconcileError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Repo(#[from] repo::RepoError),
    #[error(transparent)]
    Db(#[from] ferripost_db::DbError),
}

/// The calendar the user chose for tasks. `None` when there is none, or when it
/// can't take tasks any more.
pub fn tasks_calendar(db: &Connection) -> Result<Option<CalendarRow>, ReconcileError> {
    let chosen = ferripost_db::repos::get_setting(db, TASKS_CALENDAR_KEY)?;
    let Some(id) = chosen.and_then(|id| id.parse().ok()) else {
        return Ok(None);
    };
    let calendar = repo::get_calendar(db, id)?;
    Ok(calendar.filter(|calendar| !calendar.read_only && calendar.components.contains("VTODO")))
}

/// Chooses the calendar for tasks, or none. All tasks stay on this device, and
/// what was uploaded to another calendar stays there.
pub fn set_tasks_calendar(
    tx: &Connection,
    calendar_id: Option<i64>,
) -> Result<(), ferripost_db::DbError> {
    if let Some(id) = calendar_id {
        tx.execute("DELETE FROM task_caldav WHERE calendar_id <> ?1", [id])?;
    }
    let value = calendar_id.map(|id| id.to_string()).unwrap_or_default();
    ferripost_db::repos::set_setting(tx, TASKS_CALENDAR_KEY, &value)
}

/// Brings tasks and the chosen calendar in step when it belongs to the account.
/// `None` when it does not.
pub fn reconcile_account(
    tx: &Connection,
    account_id: i64,
    now_ms: i64,
) -> Result<Option<ReconcileResult>, ReconcileError> {
    match tasks_calendar(tx)? {
        Some(calendar) if calendar.account_id == account_id => {
            reconcile_tasks(tx, &calendar, now_ms).map(Some)
        }
        _ => Ok(None),
    }
}

fn task_fields_of(t: &TaskRow) -> TaskFields {
    TaskFields {
        title: t.title.clone(),
        notes: t.notes.clone(),
        due: t.due_date.clone(),
        done: t.status == "done",
    }
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: row.get("id")?,
        source_kind: row.get("source_kind")?,
        source_id: row.get("source_id")?,
        title: row.get("title")?,
        notes: row.get("notes")?,
        due_date: row.get("due_date")?,
        status: row.get("status")?,
    })
}

const TASK_COLS: &str = "id, source_kind, source_id, title, notes, due_date, status";

fn get_task(db: &Connection, id: i64) -> Result<Option<TaskRow>, rusqlite::Error> {
    db.query_row(
        &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
        [id],
        row_to_task,
    )
    .optional()
}

/// Whether the server refused a change of this task a short time ago.
fn refused_recently(
    db: &Connection,
    calendar_id: i64,
    uid: &str,
    now_ms: i64,
) -> Result<bool, rusqlite::Error> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM cal_pending_ops
         WHERE calendar_id = ?1 AND uid = ?2 AND status = 'dead' AND created_at > ?3)",
        params![calendar_id, uid, now_ms - RETRY_REFUSED_MS],
        |r| r.get(0),
    )
}

/// Whether an upload of exactly this version was given up. The mapping counts a
/// queued version as synced, but this one never arrived.
fn never_arrived(
    db: &Connection,
    calendar_id: i64,
    uid: &str,
    version: &str,
) -> Result<bool, rusqlite::Error> {
    let mut given_up = db.prepare_cached(
        "SELECT ics FROM cal_pending_ops WHERE calendar_id = ?1 AND uid = ?2
         AND status = 'dead' AND kind <> 'delete' AND ics IS NOT NULL",
    )?;
    let mut rows = given_up.query(params![calendar_id, uid])?;
    while let Some(row) = rows.next()? {
        let todo = read_todo(row.get_ref(0)?.as_str()?);
        if todo.is_ok_and(|todo| fields_hash(&todo.task_fields()) == version) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn set_mapping(
    db: &Connection,
    task_id: i64,
    calendar_id: i64,
    uid: &str,
    synced_hash: Option<&str>,
    synced_etag: Option<&str>,
    now_ms: i64,
) -> Result<(), rusqlite::Error> {
    db.execute(
        "INSERT INTO task_caldav (task_id, calendar_id, uid, synced_hash, synced_etag, last_synced)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(task_id) DO UPDATE SET calendar_id = excluded.calendar_id,
           uid = excluded.uid, synced_hash = excluded.synced_hash,
           synced_etag = excluded.synced_etag, last_synced = excluded.last_synced",
        params![task_id, calendar_id, uid, synced_hash, synced_etag, now_ms],
    )?;
    Ok(())
}

fn drop_mapping(db: &Connection, task_id: i64) -> Result<(), rusqlite::Error> {
    db.execute("DELETE FROM task_caldav WHERE task_id = ?1", [task_id])?;
    Ok(())
}

fn apply_to_task(
    db: &Connection,
    task_id: i64,
    f: &TodoFields,
    now_ms: i64,
) -> Result<bool, rusqlite::Error> {
    let changed = db.execute(
        "UPDATE OR IGNORE tasks SET title = ?1, notes = ?2, due_date = ?3, status = ?4, completed_at = ?5 WHERE id = ?6",
        params![
            f.title,
            f.notes,
            f.due,
            if f.done { "done" } else { "open" },
            if f.done { Some(now_ms) } else { None },
            task_id,
        ],
    )?;
    Ok(changed > 0)
}

fn insert_task(db: &Connection, f: &TaskFields, now_ms: i64) -> Result<i64, rusqlite::Error> {
    db.execute(
        "INSERT INTO tasks (source_kind, title, notes, due_date, status, created_at, completed_at)
         VALUES ('manual', ?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            f.title,
            f.notes,
            f.due,
            if f.done { "done" } else { "open" },
            now_ms,
            f.done.then_some(now_ms),
        ],
    )?;
    Ok(db.last_insert_rowid())
}

/// The to-dos on the server that belong to no task yet.
fn unmapped_todos(
    db: &Connection,
    calendar_id: i64,
) -> Result<Vec<(CalObjectRow, TaskFields)>, ReconcileError> {
    let ids: Vec<i64> = db
        .prepare(
            "SELECT o.id FROM cal_objects o
             WHERE o.calendar_id = ?1 AND o.component = 'VTODO' AND o.pending_op IS NULL
               AND NOT EXISTS (SELECT 1 FROM task_caldav tc
                               WHERE tc.calendar_id = o.calendar_id AND tc.uid = o.uid)",
        )?
        .query_map([calendar_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut todos = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(object) = repo::get_object(db, id)?
            && let Ok(todo) = read_todo(&object.ics)
        {
            todos.push((object, todo.task_fields()));
        }
    }
    Ok(todos)
}

/// Brings the tasks and the to-dos of a calendar in step, in one transaction.
/// Changes only the database: uploads are queued, and what the server has comes
/// from the last calendar sync.
pub fn reconcile_tasks(
    db: &Connection,
    calendar: &CalendarRow,
    now_ms: i64,
) -> Result<ReconcileResult, ReconcileError> {
    if db.is_autocommit() {
        let tx = db.unchecked_transaction()?;
        let result = reconcile_tasks_in_tx(&tx, calendar, now_ms)?;
        tx.commit()?;
        Ok(result)
    } else {
        reconcile_tasks_in_tx(db, calendar, now_ms)
    }
}

fn reconcile_tasks_in_tx(
    tx: &Connection,
    calendar: &CalendarRow,
    now_ms: i64,
) -> Result<ReconcileResult, ReconcileError> {
    let mut result = ReconcileResult::default();

    // 1. Existing mappings
    let mappings: Vec<MappingRow> = {
        let mut stmt = tx.prepare(
            "SELECT task_id, calendar_id, uid, synced_hash, synced_etag FROM task_caldav WHERE calendar_id = ?1",
        )?;
        stmt.query_map([calendar.id], |row| {
            Ok(MappingRow {
                task_id: row.get(0)?,
                calendar_id: row.get(1)?,
                uid: row.get(2)?,
                synced_hash: row.get(3)?,
                synced_etag: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?
    };

    for m in &mappings {
        let task = get_task(tx, m.task_id)?;
        let obj = repo::get_object_by_uid(tx, calendar.id, &m.uid)?;

        // Deleted or dismissed locally → delete on the server
        let Some(task) = task else {
            if let Some(o) = &obj
                && o.pending_op.as_deref() != Some("delete")
            {
                repo::enqueue_delete(tx, o, calendar, now_ms)?;
                result.queued = true;
            }
            drop_mapping(tx, m.task_id)?;
            continue;
        };
        if task.status == "dismissed" {
            if let Some(o) = &obj
                && o.pending_op.as_deref() != Some("delete")
            {
                repo::enqueue_delete(tx, o, calendar, now_ms)?;
                result.queued = true;
            }
            drop_mapping(tx, m.task_id)?;
            continue;
        }

        // The server deleted it
        let Some(obj) = obj else {
            // P0 #08: never delete a mirrored task when the remote disappears
            // if the local task has a NEWER unsynced edit — the local change
            // must be preserved and re-pushed, not silently destroyed.
            let local = task_fields_of(&task);
            let local_changed = m.synced_hash.as_deref() != Some(fields_hash(&local).as_str());
            if local_changed || never_arrived(tx, calendar.id, &m.uid, &fields_hash(&local))? {
                // Local edit not yet synced: re-create the VTODO on the server
                // instead of deleting the local task.
                if !refused_recently(tx, calendar.id, &m.uid, now_ms)? {
                    let ics = build_todo_ics(&m.uid, &local, now_ms, None);
                    repo::enqueue_create(tx, calendar, &m.uid, &ics, now_ms)?;
                    result.queued = true;
                }
                continue; // keep the mapping and the local task
            }
            if m.synced_etag.is_some() {
                tx.execute("DELETE FROM tasks WHERE id = ?1", [task.id])?;
                result.tasks_changed = true;
            }
            drop_mapping(tx, m.task_id)?;
            continue;
        };
        if obj.pending_op.as_deref() == Some("delete") {
            continue;
        }

        let Ok(server) = read_todo(&obj.ics) else {
            continue; // never overwrite an unreadable VTODO
        };
        let local = task_fields_of(&task);
        let server_task = server.task_fields();
        let h_local = fields_hash(&local);
        let h_server = fields_hash(&server_task);
        let pending = obj.pending_op.is_some();
        let local_changed = m.synced_hash.as_deref() != Some(h_local.as_str());
        // Some servers send no ETag. Then only the content tells.
        let server_changed = !pending
            && (obj.etag.is_none() || obj.etag != m.synced_etag)
            && m.synced_hash.as_deref() != Some(h_server.as_str());

        if server_changed {
            if h_local != h_server {
                if !apply_to_task(tx, task.id, &server, now_ms)? {
                    // The same mail already has a task of that name.
                    continue;
                }
                result.tasks_changed = true;
                if local_changed || never_arrived(tx, calendar.id, &m.uid, &h_local)? {
                    insert_task(tx, &local, now_ms)?;
                    result.kept_aside.push(local.title);
                }
            }
            set_mapping(
                tx,
                task.id,
                calendar.id,
                &m.uid,
                Some(&h_server),
                obj.etag.as_deref(),
                now_ms,
            )?;
        } else if h_local != h_server
            && (local_changed
                || never_arrived(tx, calendar.id, &m.uid, &h_local)?
                    && !refused_recently(tx, calendar.id, &m.uid, now_ms)?)
        {
            let Ok(ics) = patch_todo_ics(&obj.ics, &local, &server_task, now_ms) else {
                continue;
            };
            repo::enqueue_update(tx, &obj, calendar, &ics, now_ms)?;
            result.queued = true;
            set_mapping(
                tx,
                task.id,
                calendar.id,
                &m.uid,
                Some(&h_local),
                m.synced_etag.as_deref(),
                now_ms,
            )?;
        } else if !pending
            && h_local == h_server
            // Without an ETag the upload was refused.
            && obj.etag.is_some()
            && (obj.etag.as_deref() != m.synced_etag.as_deref()
                || m.synced_hash.as_deref() != Some(h_local.as_str()))
        {
            // Own push confirmed, or only unmapped properties changed
            set_mapping(
                tx,
                task.id,
                calendar.id,
                &m.uid,
                Some(&h_local),
                obj.etag.as_deref(),
                now_ms,
            )?;
        }
    }

    // 2. Open tasks without a mapping belong to an equal to-do on the server, for
    // example after the calendar was chosen again. The others are uploaded.
    let unmapped: Vec<TaskRow> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT t.{TASK_COLS} FROM tasks t LEFT JOIN task_caldav tc ON tc.task_id = t.id
             WHERE t.status = 'open' AND tc.task_id IS NULL ORDER BY t.id"
        ))?;
        stmt.query_map([], row_to_task)?
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut todos = unmapped_todos(tx, calendar.id)?;
    for task in &unmapped {
        let fields = task_fields_of(task);
        let version = fields_hash(&fields);
        let twin = todos
            .iter()
            .position(|(_, todo)| fields_hash(todo) == version);
        let (uid, etag) = match twin.map(|index| todos.swap_remove(index).0) {
            Some(object) => (object.uid, object.etag),
            None => {
                // Random, as another device may number its tasks the same way.
                let uid: String = tx.query_row(
                    "SELECT 'ferripost-task-' || lower(hex(randomblob(16))) || '@ferripost'",
                    [],
                    |r| r.get(0),
                )?;
                let ics = build_todo_ics(&uid, &fields, now_ms, None);
                repo::enqueue_create(tx, calendar, &uid, &ics, now_ms)?;
                result.queued = true;
                (uid, None)
            }
        };
        let etag = etag.as_deref();
        set_mapping(tx, task.id, calendar.id, &uid, Some(&version), etag, now_ms)?;
    }

    // 3. The remaining to-dos on the server become tasks
    for (object, todo) in &todos {
        let task_id = insert_task(tx, todo, now_ms)?;
        let version = fields_hash(todo);
        let etag = object.etag.as_deref();
        set_mapping(
            tx,
            task_id,
            calendar.id,
            &object.uid,
            Some(&version),
            etag,
            now_ms,
        )?;
        result.tasks_changed = true;
    }

    Ok(result)
}

/// How far a task is from its copy on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSync {
    /// A local change still has to go out.
    Pending,
    Synced,
    /// The server refused a change within the last day.
    Conflict,
}

/// The state of every task that lives in a task list on the server.
pub fn task_sync_states(
    conn: &Connection,
    now_ms: i64,
) -> Result<HashMap<i64, TaskSync>, rusqlite::Error> {
    let mut mappings = conn.prepare_cached(
        "SELECT tc.task_id, tc.synced_hash, tc.synced_etag, o.pending_op IS NOT NULL,
                EXISTS (SELECT 1 FROM cal_pending_ops p WHERE p.calendar_id = tc.calendar_id
                        AND p.uid = tc.uid AND p.status = 'dead' AND p.created_at > ?1),
                t.title, t.notes, t.due_date, t.status = 'done'
         FROM task_caldav tc
         JOIN tasks t ON t.id = tc.task_id
         LEFT JOIN cal_objects o ON o.calendar_id = tc.calendar_id AND o.uid = tc.uid
                                AND o.component = 'VTODO'",
    )?;
    let states = mappings.query_map([now_ms - RETRY_REFUSED_MS], |row| {
        let hash = fields_hash(&TaskFields {
            title: row.get(5)?,
            notes: row.get(6)?,
            due: row.get(7)?,
            done: row.get(8)?,
        });
        let synced_hash: Option<String> = row.get(1)?;
        let etag: Option<String> = row.get(2)?;
        let state = if row.get(4)? {
            TaskSync::Conflict
        } else if row.get(3)? || etag.is_none() || synced_hash != Some(hash) {
            TaskSync::Pending
        } else {
            TaskSync::Synced
        };
        Ok((row.get(0)?, state))
    })?;
    states.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_hash_is_sha256() {
        let f = TaskFields {
            title: "Test".into(),
            notes: Some("Notes".into()),
            due: Some("2027-06-25".into()),
            done: false,
        };
        let h = fields_hash(&f);
        assert_eq!(h.len(), 64); // SHA-256 hex = 64 chars (SHA-1 would be 40)
    }

    #[test]
    fn fields_hash_normalizes_whitespace() {
        let a = TaskFields {
            title: "  Test  ".into(),
            notes: Some("line1\r\nline2".into()),
            due: None,
            done: true,
        };
        let b = TaskFields {
            title: "Test".into(),
            notes: Some("line1\nline2".into()),
            due: None,
            done: true,
        };
        assert_eq!(fields_hash(&a), fields_hash(&b));
    }

    #[test]
    fn todo_roundtrip() {
        let fields = TaskFields {
            title: "Buy milk".into(),
            notes: Some("2 liters".into()),
            due: Some("2027-06-25".into()),
            done: false,
        };
        let ics = build_todo_ics(
            "task-1@ferripost",
            &fields,
            1_000_000,
            Some("msg-1@ferripost"),
        );
        let todo = read_todo(&ics).expect("read back");
        assert_eq!(todo.uid, "task-1@ferripost");
        assert_eq!(todo.title, "Buy milk");
        assert_eq!(todo.notes.as_deref(), Some("2 liters"));
        assert_eq!(todo.due.as_deref(), Some("2027-06-25"));
        assert!(!todo.done);
        assert_eq!(todo.message_id.as_deref(), Some("msg-1@ferripost"));
    }

    #[test]
    fn patch_preserves_unknown_props() {
        let original = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:task-1@ferripost\r\nSUMMARY:Old title\r\nPRIORITY:5\r\nRRULE:FREQ=WEEKLY\r\nX-CUSTOM:keep-me\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let prev = TaskFields {
            title: "Old title".into(),
            notes: None,
            due: None,
            done: false,
        };
        let next = TaskFields {
            title: "New title".into(),
            notes: None,
            due: None,
            done: true,
        };
        let patched = patch_todo_ics(original, &next, &prev, 2_000_000).expect("patch");
        assert!(patched.contains("SUMMARY:New title"));
        assert!(patched.contains("PRIORITY:5"));
        assert!(patched.contains("RRULE:FREQ=WEEKLY"));
        assert!(patched.contains("X-CUSTOM:keep-me"));
        assert!(patched.contains("BEGIN:VALARM"));
        assert!(patched.contains("STATUS:COMPLETED"));
        assert!(patched.contains("PERCENT-COMPLETE:100"));
    }

    #[test]
    fn read_todo_done_detection() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:t@1\r\nSUMMARY:Done task\r\nSTATUS:COMPLETED\r\nPERCENT-COMPLETE:100\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let todo = read_todo(ics).expect("read");
        assert!(todo.done);
    }
}
