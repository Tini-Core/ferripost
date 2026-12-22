//! VTIMEZONE: written for the zones an event uses, and read for zones that
//! only the calendar itself defines ("Customized Time Zone" from Outlook).

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::civil::Weekday;
use jiff::tz::TimeZone;

use super::ics::{Component, Property};
use super::recurrence::Recur;
use super::tz::{Wall, find_zone, is_valid_iana, parse_ics_datetime};

/// Separates the name of a zone from the rule read out of its VTIMEZONE, in
/// TZID parameters in memory. It never reaches a file.
const RULE_MARK: char = '\u{1f}';

/// The zone's name without the rule.
pub fn zone_name(tzid: &str) -> &str {
    tzid.split(RULE_MARK).next().unwrap_or(tzid)
}

pub(super) fn zone_rule(tzid: &str) -> Option<&str> {
    tzid.split_once(RULE_MARK).map(|(_, rule)| rule)
}

/// Gives times in zones nobody knows by name the rule their calendar defines.
pub(super) fn attach_zone_rules(root: &mut Component) {
    let own: Vec<(String, String)> = root
        .children_named("VTIMEZONE")
        .filter_map(|zone| {
            let tzid = zone.prop_value("TZID")?;
            if find_zone(tzid).is_some() {
                return None;
            }
            Some((
                tzid.to_owned(),
                format!("{tzid}{RULE_MARK}{}", posix_rule(zone)?),
            ))
        })
        .collect();
    if own.is_empty() {
        return;
    }
    for prop in root
        .children
        .iter_mut()
        .filter(|child| child.name != "VTIMEZONE")
        .flat_map(|child| &mut child.props)
    {
        for (name, value) in &mut prop.params {
            if name.eq_ignore_ascii_case("TZID")
                && let Some((_, with_rule)) = own.iter().find(|(tzid, _)| tzid == value)
            {
                value.clone_from(with_rule);
            }
        }
    }
}

/// "+0100" in seconds.
fn offset_seconds(value: &str) -> Option<i32> {
    let (sign, digits) = match value.split_at_checked(1)? {
        ("+", digits) => (1, digits),
        ("-", digits) => (-1, digits),
        _ => return None,
    };
    let part = |range: std::ops::Range<usize>| digits.get(range)?.parse::<i32>().ok();
    let seconds = match digits.len() {
        4 => 0,
        6 => part(4..6)?,
        _ => return None,
    };
    Some(sign * (part(0..2)? * 3600 + part(2..4)? * 60 + seconds))
}

fn clock(seconds: i32) -> String {
    let abs = seconds.abs();
    let sign = if seconds < 0 { "-" } else { "" };
    format!("{sign}{}:{:02}:{:02}", abs / 3600, abs / 60 % 60, abs % 60)
}

/// The switch of an observance as POSIX writes it: "M3.5.0/2:00:00".
fn switch_rule(observance: &Component) -> Option<String> {
    let rule = Recur::parse(observance.prop_value("RRULE")?)?;
    let (start, _, _) = parse_ics_datetime(observance.prop_value("DTSTART")?)?;
    let mut parts = observance.prop_value("RRULE")?.split(';');
    if rule.until.is_some() || !parts.any(|part| part.eq_ignore_ascii_case("FREQ=YEARLY")) {
        return None;
    }
    let field = |name: &str| {
        observance
            .prop_value("RRULE")?
            .split(';')
            .find_map(|part| part.split_once('=').filter(|(key, _)| *key == name))
            .map(|(_, value)| value)
    };
    let month: u8 = match field("BYMONTH") {
        Some(month) => month.parse().ok()?,
        None => start.m as u8,
    };
    let by_day = field("BYDAY")?;
    let (nth, day) = by_day.split_at_checked(by_day.len().checked_sub(2)?)?;
    let day = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]
        .iter()
        .position(|name| *name == day)?;
    let week = match nth.trim_start_matches('+') {
        "-1" => 5,
        nth => nth.parse::<u8>().ok().filter(|nth| (1..=5).contains(nth))?,
    };
    let at = i32::from(start.h) * 3600 + i32::from(start.mi) * 60 + i32::from(start.s);
    Some(format!("M{month}.{week}.{day}/{}", clock(at)))
}

/// The rule of a VTIMEZONE as a POSIX TZ string. Only what is in force now
/// counts; a zone with one offset, or two that switch once a year each.
fn posix_rule(zone: &Component) -> Option<String> {
    let latest = |kind: &str| {
        zone.children_named(kind)
            .max_by_key(|o| o.prop_value("DTSTART").unwrap_or_default().to_owned())
    };
    let offset = |observance: &Component| {
        // POSIX counts west of Greenwich.
        offset_seconds(observance.prop_value("TZOFFSETTO")?).map(|seconds| clock(-seconds))
    };
    let standard = latest("STANDARD").or_else(|| latest("DAYLIGHT"))?;
    let fixed = format!("XST{}", offset(standard)?);
    let rule = latest("DAYLIGHT").and_then(|daylight| {
        Some(format!(
            "{fixed}XDT{},{},{}",
            offset(daylight)?,
            switch_rule(daylight)?,
            switch_rule(standard)?
        ))
    });
    let rule = rule.unwrap_or(fixed);
    TimeZone::posix(&rule).ok()?;
    Some(rule)
}

/// Adds the definition of every zone the events use and the calendar does
/// not define yet: other programs may not know the names (RFC 5545 §3.6.5
/// asks for it).
pub(super) fn define_zones(root: &mut Component) {
    let mut missing: BTreeSet<(String, i16)> = BTreeSet::new();
    for event in root.children.iter().filter(|c| c.name != "VTIMEZONE") {
        for prop in &event.props {
            let Some(tzid) = prop.param("TZID").filter(|tzid| is_valid_iana(tzid)) else {
                continue;
            };
            let defined = root
                .children_named("VTIMEZONE")
                .any(|zone| zone.prop_value("TZID") == Some(tzid))
                || missing.iter().any(|(known, _)| known == tzid);
            if let Some((wall, _, _)) = parse_ics_datetime(&prop.value).filter(|_| !defined) {
                missing.insert((tzid.to_owned(), wall.y));
            }
        }
    }
    let zones = missing
        .iter()
        .filter_map(|(tzid, year)| zone_definition(tzid, *year));
    root.children.splice(0..0, zones.collect::<Vec<_>>());
}

struct Switch {
    from: i32,
    to: i32,
    local: Wall,
}

/// A VTIMEZONE for a known zone: yearly rules when the switches follow one,
/// otherwise the dates of the years around the event.
fn zone_definition(tzid: &str, year: i16) -> Option<Component> {
    let zone = TimeZone::get(tzid).ok()?;
    let new_year = |year: i16| -> Option<Timestamp> {
        Some(
            jiff::civil::date(year.clamp(1, 9990), 1, 1)
                .to_zoned(TimeZone::UTC)
                .ok()?
                .timestamp(),
        )
    };
    let (from, until) = (new_year(year - 1)?, new_year(year + 9)?);
    let mut before = zone.to_offset(from).seconds();
    let mut switches: Vec<Switch> = Vec::new();
    for transition in zone.following(from).take_while(|t| t.timestamp() < until) {
        let to = transition.offset().seconds();
        if to != before {
            let local = jiff::tz::Offset::from_seconds(before)
                .ok()?
                .to_datetime(transition.timestamp());
            switches.push(Switch {
                from: before,
                to,
                local: Wall::new(
                    local.year(),
                    local.month(),
                    local.day(),
                    local.hour(),
                    local.minute(),
                    local.second(),
                ),
            });
        }
        before = to;
    }
    let mut out = Component::new("VTIMEZONE");
    out.set_prop("TZID", tzid);
    if switches.is_empty() {
        let start = Wall::date(1970, 1, 1);
        out.children
            .push(observance("STANDARD", before, before, start, None, &[]));
        return Some(out);
    }
    let kinds: BTreeSet<(i32, i32)> = switches.iter().map(|s| (s.from, s.to)).collect();
    for (from, to) in kinds {
        let dates: Vec<Wall> = switches
            .iter()
            .filter(|s| (s.from, s.to) == (from, to))
            .map(|s| s.local)
            .collect();
        let rule = yearly_rule(&dates).filter(|_| dates.len() >= 3);
        let extra = if rule.is_some() { &[] } else { &dates[1..] };
        let kind = if to > from { "DAYLIGHT" } else { "STANDARD" };
        out.children
            .push(observance(kind, from, to, dates[0], rule, extra));
    }
    Some(out)
}

fn observance(
    kind: &str,
    from: i32,
    to: i32,
    start: Wall,
    rule: Option<String>,
    extra: &[Wall],
) -> Component {
    let offset = |seconds: i32| {
        let sign = if seconds < 0 { '-' } else { '+' };
        let abs = seconds.abs();
        format!("{sign}{:02}{:02}", abs / 3600, abs / 60 % 60)
    };
    let local = |w: &Wall| {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            w.y, w.m, w.d, w.h, w.mi, w.s
        )
    };
    let mut out = Component::new(kind);
    out.set_prop("TZOFFSETFROM", &offset(from));
    out.set_prop("TZOFFSETTO", &offset(to));
    out.set_prop("DTSTART", &local(&start));
    if let Some(rule) = rule {
        out.set_prop("RRULE", &rule);
    }
    for date in extra {
        out.add_prop(Property::new("RDATE", &local(date)));
    }
    out
}

/// "FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU" when all dates follow it.
fn yearly_rule(dates: &[Wall]) -> Option<String> {
    let describe = |w: &Wall| {
        let date = jiff::civil::Date::new(w.y, w.m, w.d).ok()?;
        let day = match date.weekday() {
            Weekday::Sunday => "SU",
            Weekday::Monday => "MO",
            Weekday::Tuesday => "TU",
            Weekday::Wednesday => "WE",
            Weekday::Thursday => "TH",
            Weekday::Friday => "FR",
            Weekday::Saturday => "SA",
        };
        let last = w.d + 7 > date.days_in_month();
        Some(((w.m, day, w.h, w.mi, w.s), (w.d + 6) / 7, last))
    };
    let all: Vec<_> = dates.iter().map(describe).collect::<Option<_>>()?;
    let ((month, day, ..), nth, _) = *all.first()?;
    if all.iter().any(|one| one.0 != all[0].0) {
        return None;
    }
    let nth = if all.iter().all(|one| one.2) {
        -1
    } else if all.iter().all(|one| one.1 == nth) {
        nth
    } else {
        return None;
    };
    Some(format!("FREQ=YEARLY;BYMONTH={month};BYDAY={nth}{day}"))
}

#[cfg(test)]
mod tests {
    use super::super::ics::{event_times, parse_calendar, read_time, serialize_calendar};
    use super::*;

    #[test]
    fn definition_follows_the_zone() {
        for tzid in [
            "Europe/Berlin",
            "America/New_York",
            "Australia/Sydney",
            "Asia/Tokyo",
            "America/Phoenix",
        ] {
            let definition = zone_definition(tzid, 2026).expect("definition");
            let rule = posix_rule(&definition).expect("rule");
            let read = TimeZone::posix(&rule).expect("posix");
            let known = TimeZone::get(tzid).expect("zone");
            // Every 30 hours for three years, so all hours of a day occur.
            for step in 0..880 {
                let at = Timestamp::from_second(1_767_225_600 + step * 108_000).expect("time");
                assert_eq!(read.to_offset(at), known.to_offset(at), "{tzid} at {at}");
            }
        }
    }

    #[test]
    fn unknown_names_use_the_definition_in_the_calendar() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Customized Time Zone\r\n\
BEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\n\
BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:u\r\nDTSTART;TZID=Customized Time Zone:20260701T100000\r\n\
RECURRENCE-ID;TZID=Customized Time Zone:20260115T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let root = parse_calendar(ics).expect("calendar");
        let event = root.children_named("VEVENT").next().expect("event");
        let summer = event_times(event, None).expect("times").start;
        assert_eq!(
            super::super::tz::format_utc_ics(summer.utc_ms),
            "20260701T080000Z"
        );
        let winter = read_time(event.prop("RECURRENCE-ID"), None).expect("time");
        assert_eq!(
            super::super::tz::format_utc_ics(winter.utc_ms),
            "20260115T090000Z"
        );
        // The rule is only for us.
        assert_eq!(serialize_calendar(&root), ics);
    }
}
