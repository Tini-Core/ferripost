//! Wall-clock recurrence expansion: RRULE, RDATE, EXDATE, RECURRENCE-ID
//! overrides. Capped at 20,000 iterations / 5,000 occurrences.
//!
//! All calculation uses wall time + zone (see `tz.rs`) so DST transitions
//! come out right. The low-level RRULE generation engine lives in
//! `recurrence_expand.rs`.

use std::collections::{HashMap, HashSet};

use super::ics::{Component, event_times, read_time, recurrence_id_of, split_components};
use super::recurrence_expand::expand_rrule;
use super::tz::{DAY_MS, Wall, resolve_zone};

pub const MAX_ITERATIONS: usize = 20_000;
pub const MAX_OCCURRENCES: usize = 5_000;

/// A parsed RRULE.
#[derive(Debug, Clone, Default)]
pub struct Recur {
    pub freq: String,
    pub interval: i64,
    pub count: Option<i64>,
    pub until: Option<String>,
    pub by_day: Vec<ByDay>,
    pub by_month_day: Vec<i8>,
    pub by_month: Vec<i8>,
    pub by_set_pos: Vec<i64>,
    pub week_start: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByDay {
    /// 0 = Monday … 6 = Sunday
    pub weekday: u8,
    /// Ordinal within the period (e.g. -1 = last, 2 = second). None = every.
    pub ordinal: Option<i8>,
}

impl Recur {
    /// Parse an RRULE value string (without the `RRULE:` prefix).
    pub fn parse(value: &str) -> Option<Self> {
        let mut rule = Recur {
            interval: 1,
            week_start: 0,
            ..Default::default()
        };
        for part in value.split(';') {
            let (k, v) = part.split_once('=')?;
            match k.to_ascii_uppercase().as_str() {
                "FREQ" => rule.freq = v.to_ascii_uppercase(),
                "INTERVAL" => rule.interval = v.parse().ok()?,
                "COUNT" => rule.count = Some(v.parse().ok()?),
                "UNTIL" => rule.until = Some(v.to_owned()),
                "BYDAY" => {
                    for d in v.split(',') {
                        rule.by_day.push(parse_by_day(d)?);
                    }
                }
                "BYMONTHDAY" => {
                    for d in v.split(',') {
                        rule.by_month_day.push(d.parse().ok()?);
                    }
                }
                "BYMONTH" => {
                    for m in v.split(',') {
                        rule.by_month.push(m.parse().ok()?);
                    }
                }
                "BYSETPOS" => {
                    for p in v.split(',') {
                        rule.by_set_pos.push(p.parse().ok()?);
                    }
                }
                "WKST" => {
                    rule.week_start = parse_weekday(v)?;
                }
                _ => {} // ignore unknown parts (non-destructive)
            }
        }
        if rule.freq.is_empty() {
            return None;
        }
        Some(rule)
    }

    /// Serialize back to an RRULE value string.
    pub fn to_value_string(&self) -> String {
        let mut parts = vec![format!("FREQ={}", self.freq)];
        if self.interval != 1 {
            parts.push(format!("INTERVAL={}", self.interval));
        }
        if let Some(c) = self.count {
            parts.push(format!("COUNT={c}"));
        }
        if let Some(u) = &self.until {
            parts.push(format!("UNTIL={u}"));
        }
        if !self.by_day.is_empty() {
            let days: Vec<String> = self.by_day.iter().map(format_by_day).collect();
            parts.push(format!("BYDAY={}", days.join(",")));
        }
        if !self.by_month_day.is_empty() {
            let days: Vec<String> = self.by_month_day.iter().map(|d| d.to_string()).collect();
            parts.push(format!("BYMONTHDAY={}", days.join(",")));
        }
        if !self.by_month.is_empty() {
            let months: Vec<String> = self.by_month.iter().map(|m| m.to_string()).collect();
            parts.push(format!("BYMONTH={}", months.join(",")));
        }
        if !self.by_set_pos.is_empty() {
            let pos: Vec<String> = self.by_set_pos.iter().map(|p| p.to_string()).collect();
            parts.push(format!("BYSETPOS={}", pos.join(",")));
        }
        parts.join(";")
    }
}

fn parse_weekday(s: &str) -> Option<u8> {
    match s.to_ascii_uppercase().as_str() {
        "MO" => Some(0),
        "TU" => Some(1),
        "WE" => Some(2),
        "TH" => Some(3),
        "FR" => Some(4),
        "SA" => Some(5),
        "SU" => Some(6),
        _ => None,
    }
}

fn parse_by_day(s: &str) -> Option<ByDay> {
    // BYDAY tokens are pure ASCII (e.g. `MO`, `-1SU`, `2WE`). Reject any
    // non-ASCII input up front so the byte-index slicing below can never
    // split a multi-byte UTF-8 sequence and panic.
    if !s.is_ascii() {
        return None;
    }
    let upper = s.to_ascii_uppercase();
    let (ordinal, day) = if upper.len() > 2 {
        let (num, day) = upper.split_at(upper.len() - 2);
        // The ordinal prefix must be a valid signed integer (or empty).
        let ordinal: Option<i8> = if num.is_empty() {
            None
        } else {
            Some(num.parse::<i8>().ok()?)
        };
        (ordinal, day)
    } else {
        (None, upper.as_str())
    };
    Some(ByDay {
        weekday: parse_weekday(day)?,
        ordinal,
    })
}

fn format_by_day(bd: &ByDay) -> String {
    let day = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"][bd.weekday as usize];
    match bd.ordinal {
        Some(n) => format!("{n}{day}"),
        None => day.to_owned(),
    }
}

/// One expanded occurrence.
#[derive(Debug, Clone)]
pub struct Occurrence {
    pub recurrence_id: Option<String>,
    pub start_utc: i64,
    pub end_utc: i64,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub is_override: bool,
    /// Index of the component whose fields apply (into the source calendar).
    pub comp_index: usize,
}

#[derive(Default)]
pub struct ExpandOptions {
    pub window_start: i64,
    pub window_end: i64,
    /// Count occurrences outside the window too.
    pub all: bool,
    /// Stop after at most this many returned occurrences.
    pub max_count: Option<usize>,
}

/// All EXDATE entries of a master component as canonical occurrence IDs.
pub fn exdates_of(master: &Component) -> HashSet<String> {
    let mut out = HashSet::new();
    for prop in master.props_named("EXDATE") {
        let tzid = prop.param("TZID");
        for v in prop.value.split(',') {
            let synthetic = Component {
                name: "X".into(),
                props: vec![super::ics::Property {
                    name: "X".into(),
                    params: prop.params.clone(),
                    value: v.trim().to_owned(),
                }],
                children: vec![],
            };
            if let Some(info) = read_time(synthetic.prop("X"), tzid) {
                out.insert(recurrence_id_of(&info));
            }
        }
    }
    out
}

/// All RDATE entries of a master component as (wall, utc_ms) pairs.
fn rdates_of(master: &Component) -> Vec<(Wall, i64)> {
    let mut out = Vec::new();
    for prop in master.props_named("RDATE") {
        let tzid = prop.param("TZID");
        for v in prop.value.split(',') {
            let v = v.trim();
            // PERIOD values: start/end or start/duration — take the start.
            let start_str = v.split('/').next().unwrap_or(v);
            let synthetic = super::ics::Property {
                name: "X".into(),
                params: prop.params.clone(),
                value: start_str.to_owned(),
            };
            if let Some(info) = read_time(Some(&synthetic), tzid) {
                out.push((info.wall, info.utc_ms));
            }
        }
    }
    out
}

/// Occurrences of a calendar resource in `[window_start, window_end)`.
/// Exceptions (RECURRENCE-ID) replace the generated occurrence; EXDATE
/// removes it.
pub fn expand_resource(root: &Component, opts: &ExpandOptions) -> Vec<Occurrence> {
    let (master, overrides) = split_components(root, "VEVENT");
    let mut out: Vec<Occurrence> = Vec::new();

    let in_window = |s: i64, e: i64| -> bool {
        opts.all
            || (e > opts.window_start && s < opts.window_end)
            || (s == e && s >= opts.window_start && s < opts.window_end)
    };

    // Index components for the occurrence's comp_index.
    let all_events: Vec<&Component> = root.children_named("VEVENT").collect();
    let comp_index_of = |target: &Component| -> usize {
        all_events
            .iter()
            .position(|c| std::ptr::eq(*c, target))
            .unwrap_or(0)
    };

    let master_times = master.and_then(|m| event_times(m, None));
    let recurring = master.is_some_and(|m| m.has_prop("RRULE") || m.has_prop("RDATE"));

    // Map override recurrence-id → component
    let mut override_by_rid: HashMap<String, &Component> = HashMap::new();
    for o in &overrides {
        let Some(rid_info) = read_time(o.prop("RECURRENCE-ID"), None) else {
            continue;
        };
        let mut rid = recurrence_id_of(&rid_info);
        if let Some(mt) = &master_times
            && mt.start.all_day
            && !rid_info.all_day
        {
            rid = rid_info.wall.to_date_string();
        }
        override_by_rid.insert(rid, o);
    }

    if opts.max_count == Some(0) {
        return out;
    }

    if let (Some(m), Some(mt)) = (master, &master_times) {
        if !recurring {
            let s = &mt.start;
            if in_window(s.utc_ms, mt.end_utc) {
                out.push(make_occurrence(
                    None,
                    s.utc_ms,
                    mt.end_utc,
                    s.all_day,
                    mt,
                    false,
                    comp_index_of(m),
                ));
            }
            // Still process overrides below.
        } else {
            let start = &mt.start;
            let exdates = exdates_of(m);
            let zone = resolve_zone(start.tzid.as_deref());
            let mut generated: Vec<(Wall, i64)> = Vec::new();

            if let Some(rrule_str) = m.prop_value("RRULE") {
                if let Some(rule) = Recur::parse(rrule_str) {
                    // Seek directly to the requested window for unbounded old
                    // series; COUNT rules always generate from DTSTART.
                    let seek = if opts.all {
                        None
                    } else {
                        Some(opts.window_start)
                    };
                    let walls = expand_rrule(&rule, start, None, seek);
                    for w in walls {
                        let utc = if start.all_day {
                            w.as_utc_ms()
                        } else {
                            zone.wall_to_utc_ms(w)
                        };
                        // Early termination: past window end + 2 days
                        if !opts.all && utc > opts.window_end + 2 * DAY_MS {
                            break;
                        }
                        generated.push((w, utc));
                    }
                }
            } else {
                generated.push((start.wall, start.utc_ms));
            }

            // RDATE in addition
            for (w, utc) in rdates_of(m) {
                generated.push((w, utc));
            }

            generated.sort_by_key(|(_, utc)| *utc);
            let mut seen: HashSet<i64> = HashSet::new();
            for (w, utc) in generated {
                if !seen.insert(utc) {
                    continue;
                }
                let rid = if start.all_day {
                    w.to_date_string()
                } else {
                    super::tz::format_utc_ics(utc)
                };
                if exdates.contains(&rid) {
                    continue;
                }
                if override_by_rid.contains_key(&rid) {
                    continue;
                }
                let end_utc = utc + mt.duration_ms;
                if in_window(utc, end_utc) {
                    out.push(make_occurrence(
                        Some(rid),
                        utc,
                        end_utc,
                        start.all_day,
                        mt,
                        false,
                        comp_index_of(m),
                    ));
                }
                if opts.max_count.is_some_and(|mc| out.len() >= mc) {
                    break;
                }
            }
        }
    }

    // Exceptions (also without a master: invited to a single occurrence only)
    for (rid, o) in &override_by_rid {
        let fallback = master_times.as_ref().map(|mt| mt.duration_ms);
        let Some(times) = event_times(o, fallback) else {
            continue;
        };
        let s = &times.start;
        if in_window(s.utc_ms, times.end_utc) {
            out.push(make_occurrence(
                Some(rid.clone()),
                s.utc_ms,
                times.end_utc,
                s.all_day,
                &times,
                true,
                comp_index_of(o),
            ));
        }
    }

    out.sort_by_key(|o| (o.start_utc, o.end_utc));
    if let Some(mc) = opts.max_count {
        out.truncate(mc);
    }
    out
}

fn make_occurrence(
    rid: Option<String>,
    start_utc: i64,
    end_utc: i64,
    all_day: bool,
    times: &super::ics::EventTimes,
    is_override: bool,
    comp_index: usize,
) -> Occurrence {
    if all_day {
        let days = ((end_utc - start_utc) / DAY_MS).max(1);
        let start_wall = super::tz::Zone::utc().utc_to_wall(start_utc);
        let start_day = start_wall.to_date_string();
        let end_day = super::tz::Zone::utc()
            .utc_to_wall(start_utc + days * DAY_MS)
            .to_date_string();
        Occurrence {
            recurrence_id: rid,
            start_utc,
            end_utc: start_utc + days * DAY_MS,
            all_day: true,
            start_day: Some(start_day),
            end_day: Some(end_day),
            is_override,
            comp_index,
        }
    } else {
        Occurrence {
            recurrence_id: rid,
            start_utc,
            end_utc,
            all_day: false,
            start_day: None,
            end_day: None,
            is_override,
            comp_index,
        }
    }
    .with_times(times)
}

impl Occurrence {
    fn with_times(self, _times: &super::ics::EventTimes) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::ics::parse_calendar;
    use crate::calendar::tz::format_utc_ics;

    #[test]
    fn daily_rrule_expansion() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@d\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 5);
        assert_eq!(occs[0].start_utc, occs[1].start_utc - DAY_MS);
    }

    #[test]
    fn weekly_rrule_with_byday() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@w\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=6\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        // 2027-06-01 is a Tuesday.
        let days: Vec<_> = occs.iter().map(|o| format_utc_ics(o.start_utc)).collect();
        assert_eq!(
            days,
            [
                "20270602T100000Z",
                "20270604T100000Z",
                "20270607T100000Z",
                "20270609T100000Z",
                "20270611T100000Z",
                "20270614T100000Z",
            ]
        );
    }

    #[test]
    fn monthly_rrule_byday_ordinal() {
        // Last Sunday of every month
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@m\r\nDTSTART:20270131T100000Z\r\nDTEND:20270131T110000Z\r\nRRULE:FREQ=MONTHLY;BYDAY=-1SU;COUNT=3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        let days: Vec<_> = occs.iter().map(|o| format_utc_ics(o.start_utc)).collect();
        assert_eq!(
            days,
            ["20270131T100000Z", "20270228T100000Z", "20270328T100000Z"]
        );
    }

    #[test]
    fn yearly_rrule() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@y\r\nDTSTART:20270625T100000Z\r\nDTEND:20270625T110000Z\r\nRRULE:FREQ=YEARLY;COUNT=3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 3);
    }

    #[test]
    fn exdate_removes_occurrence() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@e\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20270603T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 4);
    }

    #[test]
    fn recurrence_id_override_replaces() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@o\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:test@o\r\nRECURRENCE-ID:20270602T100000Z\r\nDTSTART:20270602T140000Z\r\nDTEND:20270602T150000Z\r\nSUMMARY:Moved\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 3);
        let moved: Vec<_> = occs.iter().filter(|o| o.is_override).collect();
        assert_eq!(moved.len(), 1);
    }

    #[test]
    fn until_limits_expansion() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@u\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=DAILY;UNTIL=20270603T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 3);
    }

    #[test]
    fn window_filters_occurrences() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@win\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nRRULE:FREQ=DAILY;COUNT=10\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let start = super::super::tz::parse_wall_iso("2027-06-03T00:00:00")
            .expect("w")
            .as_utc_ms();
        let end = super::super::tz::parse_wall_iso("2027-06-06T00:00:00")
            .expect("w")
            .as_utc_ms();
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                window_start: start,
                window_end: end,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 3); // Jun 3, 4, 5
    }

    #[test]
    fn rrule_parse_roundtrip() {
        let rule = Recur::parse("FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR;COUNT=10").expect("parse");
        assert_eq!(rule.freq, "WEEKLY");
        assert_eq!(rule.interval, 2);
        assert_eq!(rule.count, Some(10));
        assert_eq!(rule.by_day.len(), 3);
        let s = rule.to_value_string();
        assert!(s.contains("FREQ=WEEKLY"));
        assert!(s.contains("INTERVAL=2"));
        assert!(s.contains("COUNT=10"));
    }

    #[test]
    fn dst_safe_weekly_expansion() {
        // Weekly event in Europe/Berlin across a DST boundary
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test@dst\r\nDTSTART;TZID=Europe/Berlin:20270301T100000\r\nDTEND;TZID=Europe/Berlin:20270301T110000\r\nRRULE:FREQ=WEEKLY;COUNT=8\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("parse");
        let occs = expand_resource(
            &root,
            &ExpandOptions {
                all: true,
                ..Default::default()
            },
        );
        assert_eq!(occs.len(), 8);
        // All occurrences should be at 10:00 wall time in Berlin
        let zone = resolve_zone(Some("Europe/Berlin"));
        for o in &occs {
            let wall = zone.utc_to_wall(o.start_utc);
            assert_eq!(wall.h, 10, "occurrence at {:?} not at 10:00 wall", wall);
        }
    }
}
