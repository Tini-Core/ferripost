//! Free/busy: local `self_busy()` (excluding cancelled/transparent/declined)
//! and RFC 6638 VFREEBUSY builder/parser.

use std::collections::HashSet;

use rusqlite::Connection;

use crate::calendar::ics::{Component, parse_calendar, read_attendees};
use crate::calendar::tz::format_utc_ics;

use super::{ItipMethod, find_my_attendee, new_calendar};

pub const MAX_RANGE_MS: i64 = 62 * 24 * 3600 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyInterval {
    pub start_utc: i64,
    pub end_utc: i64,
    pub busy_type: BusyType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BusyType {
    Busy,
    BusyTentative,
    BusyUnavailable,
}

impl BusyType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "BUSY",
            Self::BusyTentative => "BUSY-TENTATIVE",
            Self::BusyUnavailable => "BUSY-UNAVAILABLE",
        }
    }
}

/// Sort and merge overlapping intervals of the same type.
pub fn merge_busy(list: Vec<BusyInterval>) -> Vec<BusyInterval> {
    let mut sorted: Vec<BusyInterval> = list
        .into_iter()
        .filter(|b| b.end_utc > b.start_utc)
        .collect();
    sorted.sort_by_key(|b| (b.start_utc, b.end_utc));
    let mut out: Vec<BusyInterval> = Vec::new();
    for b in sorted {
        if let Some(last) = out.last_mut()
            && last.busy_type == b.busy_type
            && b.start_utc <= last.end_utc
        {
            last.end_utc = last.end_utc.max(b.end_utc);
            continue;
        }
        out.push(b);
    }
    out
}

/// FREEBUSY periods of a VFREEBUSY (FREE is ignored).
pub fn parse_freebusy(text: &str) -> Vec<BusyInterval> {
    let mut out = Vec::new();
    let Ok(root) = parse_calendar(text) else {
        return out;
    };
    for fb in root.children_named("VFREEBUSY") {
        for prop in fb.props_named("FREEBUSY") {
            let fbtype = prop.param("FBTYPE").unwrap_or("BUSY").to_ascii_uppercase();
            if fbtype == "FREE" {
                continue;
            }
            let busy_type = match fbtype.as_str() {
                "BUSY-TENTATIVE" => BusyType::BusyTentative,
                "BUSY-UNAVAILABLE" => BusyType::BusyUnavailable,
                _ => BusyType::Busy,
            };
            for value in prop.value.split(',') {
                let value = value.trim();
                // PERIOD: start/end or start/duration
                let Some((start_str, end_str)) = value.split_once('/') else {
                    continue;
                };
                let Some((start_wall, _, start_utc_flag)) =
                    crate::calendar::tz::parse_ics_datetime(start_str)
                else {
                    continue;
                };
                let start_utc = start_wall.as_utc_ms();
                let end_utc = if let Some(dur) = end_str.strip_prefix('P') {
                    let _ = dur;
                    crate::calendar::tz::parse_ics_duration(end_str)
                        .map(|secs| start_utc + secs * 1000)
                } else {
                    crate::calendar::tz::parse_ics_datetime(end_str).map(|(w, _, _)| w.as_utc_ms())
                };
                let _ = start_utc_flag;
                if let Some(end_utc) = end_utc
                    && start_utc < end_utc
                {
                    out.push(BusyInterval {
                        start_utc,
                        end_utc,
                        busy_type,
                    });
                }
            }
        }
    }
    merge_busy(out)
}

/// VFREEBUSY request (METHOD:REQUEST) for the scheduling outbox (RFC 6638 §5.1).
pub struct FreeBusyRequestOptions {
    pub organizer: String,
    pub attendees: Vec<String>,
    pub range_start: i64,
    pub range_end: i64,
    pub uid: String,
    pub now_ms: i64,
}

pub fn build_freebusy_request(opts: &FreeBusyRequestOptions) -> String {
    let mut root = new_calendar(Some(ItipMethod::Request.as_str()));
    let mut fb = Component::new("VFREEBUSY");
    fb.set_prop("UID", &opts.uid);
    fb.set_prop("DTSTAMP", &format_utc_ics(opts.now_ms));
    fb.set_prop("DTSTART", &format_utc_ics(opts.range_start));
    fb.set_prop("DTEND", &format_utc_ics(opts.range_end));
    let mut org =
        crate::calendar::ics::Property::new("ORGANIZER", &format!("mailto:{}", opts.organizer));
    org.set_param("CN", &opts.organizer);
    fb.add_prop(org);
    for a in &opts.attendees {
        fb.add_prop(crate::calendar::ics::Property::new(
            "ATTENDEE",
            &format!("mailto:{a}"),
        ));
    }
    root.children.push(fb);
    crate::calendar::ics::serialize_calendar(&root)
}

/// VFREEBUSY reply (METHOD:REPLY) with busy periods.
pub fn build_freebusy_reply(
    organizer: &str,
    attendee: &str,
    busy: &[BusyInterval],
    range_start: i64,
    range_end: i64,
    uid: &str,
    now_ms: i64,
) -> String {
    let mut root = new_calendar(Some(ItipMethod::Reply.as_str()));
    let mut fb = Component::new("VFREEBUSY");
    fb.set_prop("UID", uid);
    fb.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    fb.set_prop("DTSTART", &format_utc_ics(range_start));
    fb.set_prop("DTEND", &format_utc_ics(range_end));
    fb.add_prop(crate::calendar::ics::Property::new(
        "ORGANIZER",
        &format!("mailto:{organizer}"),
    ));
    fb.add_prop(crate::calendar::ics::Property::new(
        "ATTENDEE",
        &format!("mailto:{attendee}"),
    ));
    // Group consecutive periods by type into FREEBUSY lines.
    let merged = merge_busy(busy.to_vec());
    let mut by_type: std::collections::HashMap<BusyType, Vec<&BusyInterval>> =
        std::collections::HashMap::new();
    for b in &merged {
        by_type.entry(b.busy_type).or_default().push(b);
    }
    for (btype, intervals) in by_type {
        let periods: Vec<String> = intervals
            .iter()
            .map(|b| {
                format!(
                    "{}/{}",
                    format_utc_ics(b.start_utc),
                    format_utc_ics(b.end_utc)
                )
            })
            .collect();
        let mut prop = crate::calendar::ics::Property::new("FREEBUSY", &periods.join(","));
        if btype != BusyType::Busy {
            prop.set_param("FBTYPE", btype.as_str());
        }
        fb.add_prop(prop);
    }
    root.children.push(fb);
    crate::calendar::ics::serialize_calendar(&root)
}

pub struct SelfBusyInput {
    pub range_start: i64,
    pub range_end: i64,
    pub calendar_ids: Option<Vec<i64>>,
    /// This event does not count as busy (editor: the event itself).
    pub exclude_object_id: Option<i64>,
}

/// A row from the busy-instances query.
type BusyRow = (
    i64,
    Option<String>,
    i64,
    i64,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

/// Busy times from all (or the given) calendars: excluding cancelled events,
/// TRANSPARENT (free) ones and those the user declined; TENTATIVE (status or
/// PARTSTAT) counts as BUSY-TENTATIVE.
pub fn self_busy(
    db: &Connection,
    input: &SelfBusyInput,
    my_addresses: &HashSet<String>,
    now_ms: i64,
) -> Vec<BusyInterval> {
    if input.range_end <= input.range_start {
        return Vec::new();
    }
    let range_end = input.range_end.min(input.range_start + MAX_RANGE_MS * 3);
    let calendar_ids: Vec<i64> = match &input.calendar_ids {
        Some(ids) => ids.clone(),
        None => {
            let mut stmt = match db.prepare(
                "SELECT id FROM calendars WHERE (',' || components || ',') LIKE '%,VEVENT,%'",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let ids: Vec<i64> = stmt
                .query_map([], |r| r.get(0))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default();
            ids
        }
    };
    if calendar_ids.is_empty() {
        return Vec::new();
    }
    // Load instances in range
    let placeholders: String = calendar_ids
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT i.object_id, i.recurrence_id, i.start_utc, i.end_utc, i.all_day, i.start_day, i.end_day, i.status, o.ics
         FROM cal_instances i JOIN cal_objects o ON o.id = i.object_id
         WHERE i.calendar_id IN ({placeholders})
           AND i.end_utc > ? AND i.start_utc < ?"
    );
    let mut stmt = match db.prepare(&sql) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let mut params: Vec<rusqlite::types::Value> = calendar_ids
        .iter()
        .map(|id| rusqlite::types::Value::Integer(*id))
        .collect();
    params.push(rusqlite::types::Value::Integer(input.range_start));
    params.push(rusqlite::types::Value::Integer(range_end));
    let rows: Vec<BusyRow> =
        match stmt.query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get::<_, i64>(4)? != 0,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        }) {
            Ok(mapped) => mapped.filter_map(|r| r.ok()).collect(),
            Err(_) => return Vec::new(),
        };
    let _ = now_ms;
    let mut out = Vec::new();
    // Cache parsed objects
    let mut cache: std::collections::HashMap<i64, Option<Component>> =
        std::collections::HashMap::new();
    for (object_id, recurrence_id, start_utc, end_utc, all_day, start_day, end_day, status, ics) in
        rows
    {
        if status.as_deref() == Some("CANCELLED") {
            continue;
        }
        if Some(object_id) == input.exclude_object_id {
            continue;
        }
        let parsed = cache
            .entry(object_id)
            .or_insert_with(|| parse_calendar(&ics).ok());
        let mut tentative = status.as_deref() == Some("TENTATIVE");
        if let Some(root) = parsed.as_ref() {
            let (transparent, declined, tent) =
                occurrence_flags(root, recurrence_id.as_deref(), my_addresses);
            if transparent || declined {
                continue;
            }
            tentative = tentative || tent;
        }
        let (start, end) = if all_day {
            // All-day: local midnight instead of UTC midnight (approximated as UTC here;
            // callers needing zone-correct all-day busy times convert beforehand).
            let s = start_day
                .as_deref()
                .and_then(crate::calendar::tz::parse_wall_iso)
                .map(|w| w.as_utc_ms())
                .unwrap_or(start_utc);
            let e = end_day
                .as_deref()
                .and_then(crate::calendar::tz::parse_wall_iso)
                .map(|w| w.as_utc_ms())
                .unwrap_or(end_utc);
            (s, e)
        } else {
            (start_utc, end_utc)
        };
        out.push(BusyInterval {
            start_utc: start.max(input.range_start),
            end_utc: end.min(range_end),
            busy_type: if tentative {
                BusyType::BusyTentative
            } else {
                BusyType::Busy
            },
        });
    }
    merge_busy(out)
}

fn occurrence_flags(
    root: &Component,
    recurrence_id: Option<&str>,
    mine: &HashSet<String>,
) -> (bool, bool, bool) {
    let comp = super::pick_component(root, recurrence_id);
    let Some(comp) = comp else {
        return (false, false, false);
    };
    let transp = comp
        .prop_value("TRANSP")
        .unwrap_or("")
        .eq_ignore_ascii_case("TRANSPARENT");
    let attendees = read_attendees(comp);
    let me = find_my_attendee(&attendees, mine);
    let declined = me.is_some_and(|m| m.partstat == "DECLINED");
    let tentative = me.is_some_and(|m| m.partstat == "TENTATIVE");
    (transp, declined, tentative)
}

/// Parse a schedule-response (RFC 6638 §10.1) from the scheduling outbox.
pub struct ScheduleRecipientResult {
    pub email: String,
    pub ok: bool,
    pub status: Option<String>,
    pub busy: Vec<BusyInterval>,
}

pub fn parse_schedule_response(xml: &str) -> Vec<ScheduleRecipientResult> {
    let mut out = Vec::new();
    let Ok(root) = crate::dav::xml::parse_xml(xml) else {
        return out;
    };
    for resp in root.children_named(crate::dav::xml::ns::CALDAV, "response") {
        let href = resp
            .child(crate::dav::xml::ns::CALDAV, "recipient")
            .and_then(|r| r.child(crate::dav::xml::ns::DAV, "href"))
            .and_then(|h| h.text_trimmed());
        let Some(href) = href else {
            continue;
        };
        let email = href
            .trim_start_matches("mailto:")
            .trim_start_matches("MAILTO:")
            .trim()
            .to_ascii_lowercase();
        if email.is_empty() {
            continue;
        }
        let status = resp
            .child(crate::dav::xml::ns::CALDAV, "request-status")
            .and_then(|s| s.text_trimmed())
            .map(str::to_owned);
        let data = resp
            .child(crate::dav::xml::ns::CALDAV, "calendar-data")
            .and_then(|d| d.text_trimmed());
        let ok = status.as_deref().is_some_and(|s| s.starts_with("2."));
        let busy = if ok {
            data.map(parse_freebusy).unwrap_or_default()
        } else {
            Vec::new()
        };
        out.push(ScheduleRecipientResult {
            email,
            ok,
            status,
            busy,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_overlapping_intervals() {
        let list = vec![
            BusyInterval {
                start_utc: 0,
                end_utc: 100,
                busy_type: BusyType::Busy,
            },
            BusyInterval {
                start_utc: 50,
                end_utc: 200,
                busy_type: BusyType::Busy,
            },
            BusyInterval {
                start_utc: 300,
                end_utc: 400,
                busy_type: BusyType::Busy,
            },
        ];
        let merged = merge_busy(list);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].end_utc, 200);
    }

    #[test]
    fn parse_freebusy_periods() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VFREEBUSY\r\nFREEBUSY:20270625T100000Z/20270625T110000Z,20270625T140000Z/PT1H\r\nEND:VFREEBUSY\r\nEND:VCALENDAR\r\n";
        let busy = parse_freebusy(ics);
        assert_eq!(busy.len(), 2);
    }

    #[test]
    fn freebusy_roundtrip() {
        let busy = vec![BusyInterval {
            start_utc: 1_000_000,
            end_utc: 2_000_000,
            busy_type: BusyType::Busy,
        }];
        let ics = build_freebusy_reply(
            "org@example.com",
            "att@example.com",
            &busy,
            0,
            3_000_000,
            "uid-1",
            500_000,
        );
        let parsed = parse_freebusy(&ics);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].start_utc, 1_000_000);
        assert_eq!(parsed[0].end_utc, 2_000_000);
    }
}
