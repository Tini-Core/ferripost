//! New events that the calendar server refused. They stay here, and a sync
//! does not take them for deleted on the server.

use std::collections::HashSet;

use ferripost_db::Result;
use rusqlite::{Connection, params};

/// Marks a never-uploaded CalDAV create as terminally failed.
pub fn mark_cal_create_failed(
    conn: &Connection,
    object_id: i64,
    reason: &str,
    failed_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO cal_failed_creates (object_id, reason, failed_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(object_id) DO UPDATE SET reason = excluded.reason, failed_at = excluded.failed_at",
        params![object_id, reason, failed_at],
    )?;
    Ok(())
}

/// Clears the terminally-failed marker (e.g. if the user retries or edits it).
pub fn clear_cal_create_failed(conn: &Connection, object_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM cal_failed_creates WHERE object_id = ?1",
        params![object_id],
    )?;
    Ok(())
}

/// Returns the set of `cal_objects.id` in `calendar_id` that failed initial
/// creation and therefore have never existed on the server.
pub fn list_failed_cal_creates(conn: &Connection, calendar_id: i64) -> Result<HashSet<i64>> {
    let mut stmt = conn.prepare(
        "SELECT f.object_id
           FROM cal_failed_creates f
           JOIN cal_objects o ON o.id = f.object_id
          WHERE o.calendar_id = ?1",
    )?;
    let ids = stmt
        .query_map(params![calendar_id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(ids)
}
