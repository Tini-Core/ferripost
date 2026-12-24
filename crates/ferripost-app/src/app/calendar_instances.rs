//! Reads single dates of events, as the calendar shows them.

use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::calendar_ui::CalendarInstance;

const COLUMNS: &str = "i.object_id, i.calendar_id, i.recurrence_id, i.start_utc, i.end_utc,
            i.all_day, i.start_day, i.end_day, i.summary, i.location, i.status,
            o.has_rrule, i.is_override, o.pending_op IS NOT NULL, c.read_only";
const FROM: &str = "FROM cal_instances i JOIN cal_objects o ON o.id = i.object_id
     JOIN calendars c ON c.id = i.calendar_id";

/// Reads a row that starts with [`COLUMNS`].
fn instance(row: &Row<'_>) -> rusqlite::Result<CalendarInstance> {
    let object_id = row.get(0)?;
    let recurrence_id: Option<String> = row.get(2)?;
    let day = |i: usize| -> rusqlite::Result<Option<NaiveDate>> {
        Ok(row
            .get::<_, Option<String>>(i)?
            .and_then(|date| date.parse().ok()))
    };
    Ok(CalendarInstance {
        key: CalendarInstance::instance_key(object_id, recurrence_id.as_deref()),
        object_id,
        calendar_id: row.get(1)?,
        recurrence_id,
        start_utc: row.get(3)?,
        end_utc: row.get(4)?,
        all_day: row.get(5)?,
        start_day: day(6)?,
        end_day: day(7)?,
        summary: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
        location: row.get(9)?,
        status: row.get(10)?,
        recurring: row.get(11)?,
        is_override: row.get(12)?,
        pending: row.get(13)?,
        read_only: row.get(14)?,
    })
}

/// What happens in either of two time ranges (start, end).
pub(super) fn in_ranges(
    conn: &Connection,
    shown: (i64, i64),
    agenda: (i64, i64),
    with_declined: bool,
) -> rusqlite::Result<Vec<CalendarInstance>> {
    conn.prepare(&format!(
        "SELECT {COLUMNS} {FROM}
         WHERE ((i.start_utc < ?2 AND i.end_utc > ?1) OR (i.start_utc < ?4 AND i.end_utc > ?3))
           AND coalesce(i.status, '') != 'CANCELLED'
           AND (?5 OR coalesce(i.status, '') != 'DECLINED')
         ORDER BY i.start_utc"
    ))?
    .query_map(
        params![shown.0, shown.1, agenda.0, agenda.1, with_declined],
        instance,
    )?
    .collect()
}

/// What happens in a time range and was not declined, each with its event file.
pub(super) fn with_ics(
    conn: &Connection,
    range: (i64, i64),
) -> rusqlite::Result<Vec<(CalendarInstance, String)>> {
    conn.prepare(&format!(
        "SELECT {COLUMNS}, o.ics {FROM}
         WHERE i.start_utc < ?2 AND i.end_utc > ?1
           AND coalesce(i.status, '') NOT IN ('CANCELLED', 'DECLINED')
         ORDER BY i.start_utc"
    ))?
    .query_map([range.0, range.1], |row| {
        let ics: Option<String> = row.get(15)?;
        Ok((instance(row)?, ics.unwrap_or_default()))
    })?
    .collect()
}

/// One date of an event. Of a series without a given date: the next one, or
/// the last when all are over.
pub(super) fn of_event(
    conn: &Connection,
    object_id: i64,
    recurrence_id: Option<&str>,
    now_ms: i64,
) -> rusqlite::Result<Option<CalendarInstance>> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} {FROM}
             WHERE i.object_id = ?1 AND (?2 IS NULL OR i.recurrence_id = ?2)
             ORDER BY i.end_utc <= ?3,
                      CASE WHEN i.end_utc > ?3 THEN i.start_utc ELSE -i.start_utc END
             LIMIT 1"
        ),
        params![object_id, recurrence_id, now_ms],
        instance,
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wiring_tests::{seed_calendar, test_services};

    #[test]
    fn a_series_opens_at_its_next_date() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_services, _lock, db) = test_services(&dir).expect("services");
        seed_calendar(&db).expect("calendar");
        db.write(|tx| {
            Ok(tx.execute_batch(
                "INSERT INTO cal_objects(id, calendar_id, href, uid, ics, has_rrule)
                   VALUES (1, 7, '/1', 'u', '', 1);
                 INSERT INTO cal_instances(object_id, calendar_id, recurrence_id, start_utc, end_utc, all_day)
                   VALUES (1, 7, 'a', 10, 20, 0), (1, 7, 'b', 30, 40, 0), (1, 7, 'c', 50, 60, 0);",
            )?)
        })
        .expect("seed");
        let opened = |rid: Option<&str>, now: i64| {
            db.read(|conn| Ok(of_event(conn, 1, rid, now)?))
                .expect("read")
                .and_then(|found| found.recurrence_id)
        };
        assert_eq!(opened(None, 25).as_deref(), Some("b"));
        assert_eq!(opened(None, 99).as_deref(), Some("c"));
        assert_eq!(opened(Some("a"), 99).as_deref(), Some("a"));
        assert_eq!(opened(Some("x"), 0), None);
    }
}
