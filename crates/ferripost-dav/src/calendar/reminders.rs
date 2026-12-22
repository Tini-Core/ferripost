//! Reminders: which alarms are due now.
//!
//! Alarms that fired are kept in `cal_reminders_fired`, so nothing rings twice
//! after a restart. Alarms missed by up to a quarter of an hour are caught up.
//! `EMAIL` alarms are ignored.

use chrono::{Local, TimeZone};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, format_short_day, t};
use rusqlite::Connection;

use super::ics::{CalendarAlarm, parse_calendar, read_alarms};
use super::join_link::{join_link, own_hosts};
use super::recurrence::{ExpandOptions, Occurrence, expand_resource};
use super::repo::{self, RepoError};
use super::tz::{DAY_MS, Zone, parse_wall_iso};

const CATCH_UP_MS: i64 = 15 * 60 * 1000;
/// Alarms further ahead of their event than this are not considered.
const LOOKAHEAD_MS: i64 = 31 * DAY_MS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderNotice {
    pub object_id: i64,
    pub recurrence_id: Option<String>,
    pub title: String,
    /// When and where, in the user's time.
    pub body: String,
    /// Whether the event has a meeting that a "Join" button can open.
    pub can_join: bool,
}

/// The reminders that are due and have not been shown. Marks them as shown.
pub fn take_due_reminders(
    db: &Connection,
    now_ms: i64,
    lang: Language,
) -> Result<Vec<ReminderNotice>, RepoError> {
    repo::purge_old_reminders(db, now_ms)?;
    let events = db
        .prepare(
            "SELECT o.id, o.ics
             FROM cal_objects o JOIN calendars c ON c.id = o.calendar_id
             WHERE c.visible = 1 AND o.component = 'VEVENT'
               AND o.pending_op IS NOT 'delete'
               AND o.has_alarm = 1
               AND (o.has_rrule = 1
                    OR (o.dtstart_utc <= ?1 AND coalesce(o.dtend_utc, o.dtstart_utc) >= ?2))",
        )?
        .query_map([now_ms + LOOKAHEAD_MS, now_ms - DAY_MS], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<(i64, String)>, _>>()?;

    let hosts = own_hosts(db)?;
    let mut due = Vec::new();
    for (object_id, ics) in events {
        let Ok(root) = parse_calendar(&ics) else {
            continue;
        };
        let parts: Vec<_> = root.children_named("VEVENT").collect();
        let window = ExpandOptions {
            window_start: now_ms - DAY_MS,
            window_end: now_ms + LOOKAHEAD_MS,
            ..Default::default()
        };
        for occurrence in expand_resource(&root, &window) {
            let Some(event) = parts.get(occurrence.comp_index) else {
                continue;
            };
            let cancelled = event
                .prop_text("STATUS")
                .is_some_and(|status| status.eq_ignore_ascii_case("CANCELLED"));
            if cancelled || occurrence.end_utc.max(occurrence.start_utc) < now_ms - CATCH_UP_MS {
                continue;
            }
            for alarm in read_alarms(event) {
                let fire_at = alarm_time(&alarm, &occurrence);
                if alarm.action == "EMAIL" || !(now_ms - CATCH_UP_MS..=now_ms).contains(&fire_at) {
                    continue;
                }
                let key = format!(
                    "{}|{}|{}|{}",
                    alarm.action,
                    alarm.relative_to,
                    alarm.offset_seconds,
                    alarm.absolute_utc.unwrap_or(0)
                );
                let recurrence_id = occurrence.recurrence_id.clone();
                let part = recurrence_id.as_deref();
                let new = repo::record_reminder_fired(
                    db,
                    object_id,
                    part.unwrap_or_default(),
                    &key,
                    fire_at,
                    now_ms,
                )?;
                if !new {
                    continue;
                }
                due.push(ReminderNotice {
                    object_id,
                    title: event
                        .prop_text("SUMMARY")
                        .unwrap_or_else(|| t(lang, StringKey::CvNoTitle).to_owned()),
                    body: when_and_where(&occurrence, event.prop_text("LOCATION"), now_ms, lang),
                    can_join: join_link(&ics, part, &hosts).is_some(),
                    recurrence_id,
                });
            }
        }
    }
    Ok(due)
}

fn alarm_time(alarm: &CalendarAlarm, occurrence: &Occurrence) -> i64 {
    if let Some(at) = alarm.absolute_utc {
        return at;
    }
    let from_end = alarm.relative_to == "END";
    let base = if occurrence.all_day {
        // A day starts at the user's midnight.
        let end = occurrence.end_day.as_deref().filter(|_| from_end);
        end.or(occurrence.start_day.as_deref())
            .and_then(parse_wall_iso)
            .map_or(occurrence.start_utc, |day| {
                Zone::system().wall_to_utc_ms(day)
            })
    } else if from_end {
        occurrence.end_utc
    } else {
        occurrence.start_utc
    };
    base + alarm.offset_seconds * 1000
}

/// "14:00 · Room 4" today, "Fri, 25 Jun, 14:00" on another day.
fn when_and_where(
    occurrence: &Occurrence,
    location: Option<String>,
    now_ms: i64,
    lang: Language,
) -> String {
    let local = |ms| Local.timestamp_millis_opt(ms).single();
    let mut parts = Vec::new();
    if occurrence.all_day {
        let day = occurrence
            .start_day
            .as_deref()
            .and_then(|day| day.parse().ok());
        parts.extend(day.map(|day| format_short_day(lang, day)));
    } else if let Some(start) = local(occurrence.start_utc) {
        let day = start.date_naive();
        let time = start.format("%H:%M");
        parts.push(
            if local(now_ms).is_some_and(|now| now.date_naive() == day) {
                time.to_string()
            } else {
                format!("{}, {time}", format_short_day(lang, day))
            },
        );
    }
    parts.extend(location.filter(|place| !place.is_empty()));
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    /// An event in the user's zone, stored with its reminder.
    fn store(db: &Connection, uid: &str, start: &str, lines: &str) {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{uid}\r\n\
             {start}\r\n{lines}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        repo::upsert_object(
            db,
            &repo::UpsertObjectInput {
                calendar_id: 1,
                href: uid,
                etag: None,
                ics: &ics,
                pending_op: None,
            },
        )
        .expect("store");
    }

    fn db() -> Connection {
        let db = ferripost_db::open_in_memory().expect("db");
        db.execute_batch(
            "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
               VALUES(1,'A','https://dav.example.invalid','https://dav.example.invalid/','a',0);
             INSERT INTO calendars(id,account_id,url,display_name)
               VALUES(1,1,'https://dav.example.invalid/a/','A');",
        )
        .expect("seed");
        db
    }

    fn alarm(action: &str, before: &str) -> String {
        format!(
            "BEGIN:VALARM\r\nACTION:{action}\r\nDESCRIPTION:x\r\nTRIGGER:-{before}\r\nEND:VALARM"
        )
    }

    fn local(text: &str) -> i64 {
        Zone::system().wall_to_utc_ms(parse_wall_iso(text).expect("time"))
    }

    #[test]
    fn a_reminder_is_shown_once_with_local_time_and_place() {
        let db = db();
        let start = local("2027-06-25T14:00:00");
        let rest = format!(
            "LOCATION:Room 4\r\nURL:https://zoom.us/j/1\r\n{}\r\n{}",
            alarm("DISPLAY", "PT15M"),
            alarm("EMAIL", "PT15M")
        );
        store(&db, "Standup", "DTSTART:20270625T140000", &rest);
        let take = |now| take_due_reminders(&db, now, Language::En).expect("take");
        assert_eq!(take(start - HOUR), []);
        let due = take(start - HOUR / 4);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "Standup");
        assert_eq!(due[0].body, "14:00 · Room 4");
        assert!(due[0].can_join);
        assert_eq!(take(start - HOUR / 4 + 30_000), []);
    }

    #[test]
    fn a_reminder_for_another_day_names_the_day() {
        let db = db();
        let start = local("2027-06-25T14:00:00");
        store(
            &db,
            "Trip",
            "DTSTART:20270625T140000",
            &alarm("DISPLAY", "P1D"),
        );
        let due = take_due_reminders(&db, start - DAY_MS, Language::En).expect("take");
        assert_eq!(due[0].body, "Fri, 25 Jun, 14:00");
    }

    #[test]
    fn all_day_reminders_count_from_local_midnight() {
        let db = db();
        store(
            &db,
            "Holiday",
            "DTSTART;VALUE=DATE:20270625",
            &alarm("DISPLAY", "PT6H"),
        );
        let evening_before = local("2027-06-24T18:00:00");
        let take = |now| take_due_reminders(&db, now, Language::De).expect("take");
        assert_eq!(take(evening_before - 60_000), []);
        assert_eq!(take(evening_before)[0].body, "Fr., 25. Juni");
    }

    #[test]
    fn long_missed_and_cancelled_reminders_stay_silent() {
        let db = db();
        let start = local("2027-06-25T14:00:00");
        store(
            &db,
            "Old",
            "DTSTART:20270625T140000",
            &alarm("DISPLAY", "PT0S"),
        );
        let off = format!("STATUS:CANCELLED\r\n{}", alarm("DISPLAY", "PT1H"));
        store(&db, "Off", "DTSTART:20270625T140000", &off);
        let take = |now| take_due_reminders(&db, now, Language::En).expect("take");
        assert_eq!(take(start - HOUR), []);
        assert_eq!(take(start + CATCH_UP_MS + 1), []);
        assert_eq!(take(start + CATCH_UP_MS).len(), 1);
    }
}
