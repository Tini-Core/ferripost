//! Cached alarm scheduler.
//!
//! Parsed/expanded alarm schedules are cached per `(object_id, etag)` and
//! invalidated ONLY on `calendar:changed` — instead of re-parsing and
//! re-expanding every recurring ICS every 30 s. Missed alarms ≤ 15 min are
//! caught up; fired keys persist in `cal_reminders_fired` (7-day retention).
//! `EMAIL` alarms are ignored; a safe conference `join_url` is extracted.

use std::collections::HashMap;
use std::sync::Mutex;

use rusqlite::Connection;

use super::ics::{CalendarAlarm, Component, parse_calendar, read_alarms};
use super::recurrence::{ExpandOptions, expand_resource};
use super::repo::{self, RepoError};
use super::tz::DAY_MS;

pub const CATCH_UP_MS: i64 = 15 * 60 * 1000;
pub const LOOKAHEAD_MS: i64 = 31 * DAY_MS;
pub const FIRED_RETENTION_MS: i64 = 7 * DAY_MS;

#[derive(Debug, Clone)]
pub struct ReminderNotice {
    pub object_id: i64,
    pub recurrence_id: Option<String>,
    pub title: String,
    pub body: String,
    pub start_utc: i64,
    pub all_day: bool,
    /// Meeting address on a known service, for a Join button; `None` without one.
    pub join_url: Option<String>,
}

/// Cached expansion of one object's alarms, keyed by content revision and
/// the covered window end. Re-expanded when `now` advances past the cached
/// window OR the local content revision changes (P1 #23) — an infinite TTL
/// on a matching/null ETag would age out recurring alarms and treat two
/// unsynced null-ETag edits as identical.
struct CachedSchedule {
    /// Hash of the ICS content the schedule was computed from.
    content_revision: String,
    /// The `now_ms + LOOKAHEAD_MS` window end this schedule covers.
    covered_window_end: i64,
    /// (recurrence_id, alarm_key, fire_at, title, body, start_utc, all_day, join_url)
    entries: Vec<ScheduledAlarm>,
}

#[derive(Debug, Clone)]
struct ScheduledAlarm {
    recurrence_id: Option<String>,
    alarm_key: String,
    fire_at: i64,
    title: String,
    body: String,
    start_utc: i64,
    all_day: bool,
    join_url: Option<String>,
}

/// A row from the candidate-objects query: (id, ics, etag, has_rrule, dtstart, dtend).
type CandidateRow = (i64, String, Option<String>, bool, Option<i64>, Option<i64>);

/// The scheduler. Call [`ReminderScheduler::tick`] periodically (e.g. every
/// 30 s) and on `calendar:changed` call [`ReminderScheduler::invalidate`].
pub struct ReminderScheduler {
    cache: Mutex<HashMap<i64, CachedSchedule>>,
}

impl Default for ReminderScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl ReminderScheduler {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Invalidate the cached schedule of an object (on `calendar:changed`).
    pub fn invalidate(&self, object_id: i64) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.remove(&object_id);
        }
    }

    /// Invalidate all cached schedules (calendar list changed).
    pub fn invalidate_all(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    /// One scheduler pass. Returns the notices that fired.
    pub fn tick(
        &self,
        db: &Connection,
        now_ms: i64,
        enabled: bool,
    ) -> Result<Vec<ReminderNotice>, RepoError> {
        let mut fired = Vec::new();
        if !enabled {
            return Ok(fired);
        }
        repo::purge_old_reminders(db, now_ms)?;

        // Load candidate objects: visible calendars, VEVENTs with alarms.
        let mut stmt = db.prepare(
            "SELECT o.id, o.ics, o.etag, o.has_rrule, o.dtstart_utc, o.dtend_utc
             FROM cal_objects o JOIN calendars c ON c.id = o.calendar_id
             WHERE c.visible = 1 AND o.component = 'VEVENT'
               AND o.pending_op IS NOT 'delete'
               AND o.has_alarm = 1
               AND (o.has_rrule = 1
                    OR (o.dtstart_utc <= ?1 AND coalesce(o.dtend_utc, o.dtstart_utc) >= ?2))",
        )?;
        let rows: Vec<CandidateRow> = stmt
            .query_map(
                rusqlite::params![now_ms + LOOKAHEAD_MS, now_ms - DAY_MS],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get::<_, i64>(3)? != 0,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;

        for (object_id, ics, etag, has_rrule, _dtstart, _dtend) in rows {
            let schedule = self.schedule_for(db, object_id, &ics, &etag, has_rrule, now_ms)?;
            for entry in schedule {
                if entry.fire_at > now_ms || now_ms - entry.fire_at > CATCH_UP_MS {
                    continue;
                }
                let rid = entry.recurrence_id.clone().unwrap_or_default();
                let inserted = repo::record_reminder_fired(
                    db,
                    object_id,
                    &rid,
                    &entry.alarm_key,
                    entry.fire_at,
                    now_ms,
                )?;
                if !inserted {
                    continue; // already fired
                }
                fired.push(ReminderNotice {
                    object_id,
                    recurrence_id: entry.recurrence_id,
                    title: entry.title,
                    body: entry.body,
                    start_utc: entry.start_utc,
                    all_day: entry.all_day,
                    join_url: entry.join_url,
                });
            }
        }
        Ok(fired)
    }

    /// Get the cached schedule for an object, computing it when the content
    /// revision changed OR `now` advanced past the cached window.
    fn schedule_for(
        &self,
        _db: &Connection,
        object_id: i64,
        ics: &str,
        etag: &Option<String>,
        has_rrule: bool,
        now_ms: i64,
    ) -> Result<Vec<ScheduledAlarm>, RepoError> {
        let content_revision = super::repo::ics_revision_hash(ics);
        let window_end = now_ms + LOOKAHEAD_MS;
        // Check cache: valid only while the content is unchanged AND the
        // requested window is still covered.
        {
            if let Ok(cache) = self.cache.lock()
                && let Some(cached) = cache.get(&object_id)
                && cached.content_revision == content_revision
                && window_end <= cached.covered_window_end
            {
                return Ok(cached.entries.clone());
            }
        }
        // Compute (the etag is recorded for observability but the content
        // hash is the cache key — two null-ETag edits differ by content).
        let _ = etag;
        let entries = compute_schedule(ics, has_rrule, now_ms);
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(
                object_id,
                CachedSchedule {
                    content_revision,
                    covered_window_end: window_end,
                    entries: entries.clone(),
                },
            );
        }
        Ok(entries)
    }
}

fn compute_schedule(ics: &str, has_rrule: bool, now_ms: i64) -> Vec<ScheduledAlarm> {
    let Ok(root) = parse_calendar(ics) else {
        return Vec::new();
    };
    let (win_start, win_end, all) = if has_rrule {
        (now_ms - DAY_MS, now_ms + LOOKAHEAD_MS, false)
    } else {
        (0, 0, true)
    };
    let occurrences = expand_resource(
        &root,
        &ExpandOptions {
            window_start: win_start,
            window_end: win_end,
            all,
            ..Default::default()
        },
    );
    let all_events: Vec<&Component> = root.children_named("VEVENT").collect();
    let mut out = Vec::new();
    for occ in &occurrences {
        // Skip long-past occurrences
        if occ.end_utc < now_ms - CATCH_UP_MS && occ.start_utc < now_ms - CATCH_UP_MS {
            continue;
        }
        let Some(comp) = all_events.get(occ.comp_index) else {
            continue;
        };
        // Skip cancelled occurrences
        if comp
            .prop_text("STATUS")
            .is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED"))
        {
            continue;
        }
        let title = comp
            .prop_text("SUMMARY")
            .unwrap_or_else(|| "Termin".to_owned());
        let location = comp.prop_text("LOCATION");
        let join_url = extract_join_url(comp);
        for alarm in read_alarms(comp) {
            if alarm.action == "EMAIL" {
                continue; // EMAIL alarms are ignored
            }
            let fire_at = alarm_fire_at(&alarm, occ, now_ms);
            let key = format!(
                "{}|{}|{}|{}",
                alarm.action,
                alarm.relative_to,
                alarm.offset_seconds,
                alarm.absolute_utc.unwrap_or(0)
            );
            let body = format_reminder_body(occ, location.as_deref());
            out.push(ScheduledAlarm {
                recurrence_id: occ.recurrence_id.clone(),
                alarm_key: key,
                fire_at,
                title: title.clone(),
                body,
                start_utc: occ.start_utc,
                all_day: occ.all_day,
                join_url: join_url.clone(),
            });
        }
    }
    out
}

fn alarm_fire_at(alarm: &CalendarAlarm, occ: &super::recurrence::Occurrence, _now_ms: i64) -> i64 {
    if let Some(abs) = alarm.absolute_utc {
        return abs;
    }
    let base = if occ.all_day {
        // All-day: relative to midnight UTC of the start/end day
        let day = if alarm.relative_to == "END" {
            occ.end_day.as_deref().or(occ.start_day.as_deref())
        } else {
            occ.start_day.as_deref()
        };
        day.and_then(super::tz::parse_wall_iso)
            .map(|w| w.as_utc_ms())
            .unwrap_or(occ.start_utc)
    } else if alarm.relative_to == "END" {
        occ.end_utc
    } else {
        occ.start_utc
    };
    base + alarm.offset_seconds * 1000
}

fn format_reminder_body(occ: &super::recurrence::Occurrence, location: Option<&str>) -> String {
    let when = if occ.all_day {
        occ.start_day.clone().unwrap_or_default()
    } else {
        super::tz::format_utc_ics(occ.start_utc)
    };
    match location {
        Some(loc) if !loc.is_empty() => format!("{when} · {loc}"),
        _ => when,
    }
}

/// Extract a safe (HTTPS-only) conference join URL from a component.
pub fn extract_join_url(comp: &Component) -> Option<String> {
    // RFC 7986 CONFERENCE property (HTTPS only)
    for prop in comp.props_named("CONFERENCE") {
        if let Some(url) = super::edit::https_address(&prop.value) {
            return Some(url);
        }
    }
    // URL property (HTTPS only)
    if let Some(url) = comp.prop_value("URL")
        && let Some(safe) = super::edit::https_address(url)
    {
        return Some(safe);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_alarms_are_ignored() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a@b\r\nDTSTART:20270625T100000Z\r\nDTEND:20270625T110000Z\r\nBEGIN:VALARM\r\nACTION:EMAIL\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Mail me\r\nEND:VALARM\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nDESCRIPTION:Show me\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let schedule = compute_schedule(ics, false, 0);
        assert_eq!(schedule.len(), 1);
        assert!(schedule[0].alarm_key.starts_with("DISPLAY"));
    }

    #[test]
    fn join_url_https_only() {
        let mut comp = Component::new("VEVENT");
        let mut prop =
            super::super::ics::Property::new("CONFERENCE", "http://insecure.example.com/join");
        prop.set_param("FEATURE", "VIDEO");
        comp.add_prop(prop);
        assert!(extract_join_url(&comp).is_none());
        let mut comp2 = Component::new("VEVENT");
        comp2.add_prop(super::super::ics::Property::new(
            "CONFERENCE",
            "https://meet.example.com/join",
        ));
        assert_eq!(
            extract_join_url(&comp2).as_deref(),
            Some("https://meet.example.com/join")
        );
    }
}
