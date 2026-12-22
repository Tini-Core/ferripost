//! Free times for replies to mail that asks for an appointment. The model sees
//! when the user is free and nothing else about the calendar.

use std::sync::LazyLock;

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use regex::Regex;

/// How many working days are offered.
const WORKING_DAYS: usize = 10;
const START_HOUR: i8 = 8;
const END_HOUR: i8 = 18;
/// Shorter gaps are no appointment.
const MIN_GAP_MS: i64 = 30 * 60_000;
/// Nothing is offered on shorter notice.
const LEAD_MS: i64 = 120 * 60_000;
const QUARTER_MS: i64 = 15 * 60_000;
const MAX_GAPS_PER_DAY: usize = 4;

/// Busy times `(start, end)` in milliseconds between two moments.
pub type BusyTimes = dyn Fn(&rusqlite::Connection, i64, i64) -> Vec<(i64, i64)> + Send + Sync;

static MEETING_ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(termin|treffen|besprechung|meeting|telefonat|call|videocall|gespräch|kaffee|",
        r"mittagessen|zeit(?:punkt|fenster)?|verfügbar|passt (?:es|dir|ihnen)|",
        r"wann (?:hast|haben|passt|könnt|können)|vorschlag|appointment|schedule|reschedule|",
        r"availability|available|catch up|get together|lunch|coffee|",
        r"when (?:are|can|could|would|works)|works for you|free (?:on|at|for))\b",
    ))
    .expect("meeting pattern")
});

pub(super) fn asks_for_meeting(text: &str) -> bool {
    MEETING_ASK.is_match(text)
}

fn working_days(from: Date) -> Vec<Date> {
    from.series(1.day())
        .filter(|day| !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday))
        .take(WORKING_DAYS)
        .collect()
}

fn millis(day: Date, hour: i8, zone: &TimeZone) -> Option<i64> {
    let at = day.at(hour, 0, 0, 0).to_zoned(zone.clone()).ok()?;
    Some(at.timestamp().as_millisecond())
}

/// The gaps between busy times within working hours, by day.
fn free_gaps(
    mut busy: Vec<(i64, i64)>,
    now_ms: i64,
    zone: &TimeZone,
) -> Vec<(Date, Vec<(i64, i64)>)> {
    busy.sort_unstable();
    let earliest = (now_ms + LEAD_MS + QUARTER_MS - 1).div_euclid(QUARTER_MS) * QUARTER_MS;
    let Ok(now) = Timestamp::from_millisecond(now_ms) else {
        return Vec::new();
    };
    let mut days = Vec::new();
    for day in working_days(now.to_zoned(zone.clone()).date()) {
        let (Some(start), Some(end)) = (millis(day, START_HOUR, zone), millis(day, END_HOUR, zone))
        else {
            continue;
        };
        let mut free_from = start.max(earliest);
        let mut gaps = Vec::new();
        for &(from, to) in busy.iter().chain([&(end, end)]) {
            let until = from.min(end);
            if until - free_from >= MIN_GAP_MS {
                gaps.push((free_from, until));
            }
            free_from = free_from.max(to);
        }
        if !gaps.is_empty() {
            gaps.truncate(MAX_GAPS_PER_DAY);
            days.push((day, gaps));
        }
    }
    days
}

/// The prompt section with the free times.
pub(super) fn availability_block(
    busy: impl Fn(i64, i64) -> Vec<(i64, i64)>,
    now_ms: i64,
    zone: &TimeZone,
) -> String {
    // Two weeks and a holiday weekend hold ten working days.
    let days = free_gaps(busy(now_ms, now_ms + 16 * 86_400_000), now_ms, zone);
    let name = zone.iana_name().unwrap_or("local time");
    if days.is_empty() {
        return format!(
            "\n\nUser availability (time zone {name}): there are no free time slots in the next \
             {WORKING_DAYS} working days (08-18). Do not propose concrete times; ask for \
             alternative dates or later periods instead."
        );
    }
    let clock = |ms: i64| {
        Timestamp::from_millisecond(ms).map_or_else(
            |_| String::new(),
            |at| at.to_zoned(zone.clone()).strftime("%H:%M").to_string(),
        )
    };
    let lines: Vec<String> = days
        .iter()
        .map(|(day, gaps)| {
            let gaps: Vec<String> = gaps
                .iter()
                .map(|&(from, to)| format!("{}-{}", clock(from), clock(to)))
                .collect();
            format!("{}: {}", day.strftime("%Y-%m-%d (%a)"), gaps.join(", "))
        })
        .collect();
    format!(
        "\n\nUser availability: the email asks for an appointment. Below are ONLY the user's free \
         time slots (time zone {name}, working days, 08-18), nothing else about the calendar.\n\
         Propose 2 to 3 concrete times exclusively from this list (date, weekday, time) and do \
         not invent others. Do not mention other appointments or calendar details.\n\
         <<<BEGIN FREE TIME SLOTS>>>\n{}\n<<<END FREE TIME SLOTS>>>",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> i64 {
        let berlin = TimeZone::get("Europe/Berlin").expect("zone");
        let civil: jiff::civil::DateTime = text.parse().expect("time");
        civil
            .to_zoned(berlin)
            .expect("zoned")
            .timestamp()
            .as_millisecond()
    }

    #[test]
    fn free_times_leave_out_appointments_weekends_and_short_notice() {
        let berlin = TimeZone::get("Europe/Berlin").expect("zone");
        // A Friday; summer time ends two days later.
        let now = at("2026-10-23T14:05");
        let busy = |_: i64, _: i64| {
            vec![
                (at("2026-10-26T12:00"), at("2026-10-26T13:00")),
                (at("2026-10-26T09:30"), at("2026-10-26T12:30")),
                (at("2026-10-27T07:00"), at("2026-10-27T19:00")),
                (at("2026-10-28T08:20"), at("2026-10-28T17:45")),
            ]
        };
        let block = availability_block(busy, now, &berlin);
        assert!(block.contains("2026-10-23 (Fri): 16:15-18:00\n"), "{block}");
        assert!(
            block.contains("2026-10-26 (Mon): 08:00-09:30, 13:00-18:00\n"),
            "{block}"
        );
        for absent in ["2026-10-24", "2026-10-25", "2026-10-27", "2026-10-28"] {
            assert!(!block.contains(absent), "{absent} in {block}");
        }
        assert!(
            block.contains("2026-11-05 (Thu): 08:00-18:00\n<<<END"),
            "{block}"
        );
    }

    #[test]
    fn a_full_calendar_asks_for_other_dates() {
        let zone = TimeZone::UTC;
        let block = availability_block(|from, to| vec![(from, to)], 0, &zone);
        assert!(block.contains("no free time slots"), "{block}");
    }

    #[test]
    fn meeting_requests_are_recognized() {
        assert!(asks_for_meeting("Wann passt es dir?"));
        assert!(asks_for_meeting("Are you free on Tuesday?"));
        assert!(!asks_for_meeting("Anbei die Rechnung."));
    }
}
