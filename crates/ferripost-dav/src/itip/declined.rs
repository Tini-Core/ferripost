//! Declined events: declining removes the event from the calendar (and the
//! server); the invitation is kept here so the Declined list can show it and
//! Restore can put it back. Restore is held for the undo window.

use rusqlite::{Connection, OptionalExtension, params};

pub const DECLINED_KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct DeclinedRow {
    pub id: i64,
    pub uid: String,
    pub recurrence_id: String,
    pub ics: String,
    pub summary: Option<String>,
    pub organizer: Option<String>,
    pub organizer_name: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub repeats: bool,
    pub my_address: Option<String>,
    pub mail_account_id: Option<i64>,
    pub calendar_id: Option<i64>,
    pub ends_utc: Option<i64>,
    pub declined_at: i64,
    pub pending_restore: Option<String>,
    pub pending_until: Option<i64>,
    pub restore_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeclinedInput {
    pub uid: String,
    pub recurrence_id: Option<String>,
    pub ics: String,
    pub summary: Option<String>,
    pub organizer: Option<String>,
    pub organizer_name: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub repeats: bool,
    pub my_address: Option<String>,
    pub mail_account_id: Option<i64>,
    pub calendar_id: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum DeclinedError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

fn row_to_declined(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeclinedRow> {
    Ok(DeclinedRow {
        id: row.get("id")?,
        uid: row.get("uid")?,
        recurrence_id: row.get("recurrence_id")?,
        ics: row.get("ics")?,
        summary: row.get("summary")?,
        organizer: row.get("organizer")?,
        organizer_name: row.get("organizer_name")?,
        start_utc: row.get("start_utc")?,
        end_utc: row.get("end_utc")?,
        all_day: row.get::<_, i64>("all_day")? != 0,
        start_day: row.get("start_day")?,
        end_day: row.get("end_day")?,
        repeats: row.get::<_, i64>("repeats")? != 0,
        my_address: row.get("my_address")?,
        mail_account_id: row.get("mail_account_id")?,
        calendar_id: row.get("calendar_id")?,
        ends_utc: row.get("ends_utc")?,
        declined_at: row.get("declined_at")?,
        pending_restore: row.get("pending_restore")?,
        pending_until: row.get("pending_until")?,
        restore_error: row.get("restore_error")?,
    })
}

const DECLINED_COLS: &str = "id, uid, recurrence_id, ics, summary, organizer, organizer_name, \
    start_utc, end_utc, all_day, start_day, end_day, repeats, my_address, mail_account_id, \
    calendar_id, ends_utc, declined_at, pending_restore, pending_until, restore_error";

pub fn record_declined(
    db: &Connection,
    input: &DeclinedInput,
    now_ms: i64,
) -> Result<(), DeclinedError> {
    let ends_utc = if input.repeats {
        None
    } else {
        input.end_utc.or(input.start_utc)
    };
    db.execute(
        "INSERT INTO cal_declined (uid, recurrence_id, ics, summary, organizer, organizer_name,
           start_utc, end_utc, all_day, start_day, end_day, repeats, my_address, mail_account_id,
           calendar_id, ends_utc, declined_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(uid, recurrence_id) DO UPDATE SET
           ics = excluded.ics, summary = excluded.summary, organizer = excluded.organizer,
           organizer_name = excluded.organizer_name, start_utc = excluded.start_utc,
           end_utc = excluded.end_utc, all_day = excluded.all_day, start_day = excluded.start_day,
           end_day = excluded.end_day, repeats = excluded.repeats, my_address = excluded.my_address,
           mail_account_id = excluded.mail_account_id,
           calendar_id = COALESCE(excluded.calendar_id, cal_declined.calendar_id),
           ends_utc = excluded.ends_utc, declined_at = excluded.declined_at",
        params![
            input.uid,
            input.recurrence_id.as_deref().unwrap_or(""),
            input.ics,
            input.summary,
            input.organizer,
            input.organizer_name,
            input.start_utc,
            input.end_utc,
            input.all_day as i64,
            input.start_day,
            input.end_day,
            input.repeats as i64,
            input.my_address,
            input.mail_account_id,
            input.calendar_id,
            ends_utc,
            now_ms,
        ],
    )?;
    Ok(())
}

/// The event is wanted after all (answered again, restored): forget the decline.
pub fn forget_declined(
    db: &Connection,
    uid: &str,
    recurrence_id: Option<&str>,
) -> Result<(), DeclinedError> {
    db.execute(
        "DELETE FROM cal_declined WHERE uid = ?1 AND recurrence_id = ?2",
        params![uid, recurrence_id.unwrap_or("")],
    )?;
    Ok(())
}

pub fn get_declined(db: &Connection, id: i64) -> Result<Option<DeclinedRow>, DeclinedError> {
    Ok(db
        .query_row(
            &format!("SELECT {DECLINED_COLS} FROM cal_declined WHERE id = ?1"),
            [id],
            row_to_declined,
        )
        .optional()?)
}

/// Hold a restore for the undo window (persisted; resumed on startup).
pub fn hold_restore(
    db: &Connection,
    id: i64,
    payload_json: &str,
    until_ms: i64,
) -> Result<(), DeclinedError> {
    db.execute(
        "UPDATE cal_declined SET pending_restore = ?1, pending_until = ?2, restore_error = NULL WHERE id = ?3",
        params![payload_json, until_ms, id],
    )?;
    Ok(())
}

/// Resume restores whose undo window expired while the app was closed.
pub fn resume_expired_restores(
    db: &Connection,
    now_ms: i64,
) -> Result<Vec<DeclinedRow>, DeclinedError> {
    let mut stmt = db.prepare(&format!(
        "SELECT {DECLINED_COLS} FROM cal_declined WHERE pending_until IS NOT NULL AND pending_until <= ?1"
    ))?;
    let rows: Vec<DeclinedRow> = stmt
        .query_map([now_ms], row_to_declined)?
        .collect::<Result<Vec<_>, _>>()?;
    for row in &rows {
        db.execute(
            "UPDATE cal_declined SET pending_restore = NULL, pending_until = NULL WHERE id = ?1",
            [row.id],
        )?;
    }
    Ok(rows)
}

/// Removes what ended more than 30 days ago; returns how many rows went.
pub fn purge_declined(db: &Connection, now_ms: i64) -> Result<usize, DeclinedError> {
    let changed = db.execute(
        "DELETE FROM cal_declined WHERE ends_utc IS NOT NULL AND ends_utc < ?1 AND pending_until IS NULL",
        [now_ms - DECLINED_KEEP_MS],
    )?;
    Ok(changed)
}

/// The Declined list, soonest event first. Purges expired rows on the way.
pub fn list_declined(db: &Connection, now_ms: i64) -> Result<Vec<DeclinedRow>, DeclinedError> {
    purge_declined(db, now_ms)?;
    let mut stmt = db.prepare(&format!(
        "SELECT {DECLINED_COLS} FROM cal_declined ORDER BY start_utc IS NULL, start_utc, id"
    ))?;
    let rows = stmt
        .query_map([], row_to_declined)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn delete_declined(db: &Connection, id: i64) -> Result<(), DeclinedError> {
    db.execute("DELETE FROM cal_declined WHERE id = ?1", [id])?;
    Ok(())
}
