//! Repeat rules: RRULE and the `recurrence` of a Microsoft event.
//!
//! A monthly date that a month does not have falls on its last day in
//! Outlook, while an RRULE skips that month. The rules made here say exactly
//! what Outlook does.

use serde::{Deserialize, Serialize};

use super::zones::windows_name;
use crate::calendar::recurrence::{ByDay, Recur};
use crate::calendar::tz::{
    DAY_MS, Wall, Zone, add_days, day_of_week, days_in_month, format_utc_ics, parse_ics_datetime,
    parse_wall_iso,
};
use crate::dav::DavError;

const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const SHORT: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
const INDEX: [(&str, i64); 5] = [
    ("first", 1),
    ("second", 2),
    ("third", 3),
    ("fourth", 4),
    ("last", -1),
];

const UNSUPPORTED: DavError = DavError::Unsupported("this repeat rule");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Recurrence {
    pub pattern: Pattern,
    pub range: Range,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Pattern {
    #[serde(rename = "type")]
    kind: String,
    interval: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    month: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    day_of_month: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    days_of_week: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_day_of_week: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Range {
    #[serde(rename = "type")]
    kind: String,
    start_date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    number_of_occurrences: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recurrence_time_zone: Option<String>,
}

fn names(days: &[ByDay]) -> Vec<String> {
    let mut days: Vec<usize> = days.iter().map(|day| usize::from(day.weekday)).collect();
    days.sort_unstable();
    days.dedup();
    days.into_iter().map(|day| DAYS[day].to_owned()).collect()
}

fn number(name: &str) -> Option<usize> {
    DAYS.iter().position(|day| day.eq_ignore_ascii_case(name))
}

/// The rule of an event that starts at `start`, which has no zone when the
/// event lasts all day.
pub(super) fn from_rule(
    rule: &str,
    start: Wall,
    zone: Option<&Zone>,
) -> Result<Recurrence, DavError> {
    let rule = Recur::parse(rule).ok_or(UNSUPPORTED)?;
    Ok(Recurrence {
        pattern: pattern_of(&rule, start)?,
        range: range_of(&rule, start, zone)?,
    })
}

fn pattern_of(rule: &Recur, start: Wall) -> Result<Pattern, DavError> {
    if rule.interval < 1 {
        return Err(UNSUPPORTED);
    }
    let plain_days = rule.by_day.iter().all(|day| day.ordinal.is_none());
    let new = |kind: &str| Pattern {
        kind: kind.to_owned(),
        interval: rule.interval,
        ..Pattern::default()
    };
    let weekly = |days: Vec<String>| Pattern {
        days_of_week: Some(days),
        first_day_of_week: Some(DAYS[usize::from(rule.week_start)].to_owned()),
        ..new("weekly")
    };
    match rule.freq.as_str() {
        "DAILY" | "WEEKLY"
            if !plain_days
                || !rule.by_month.is_empty()
                || !rule.by_month_day.is_empty()
                || !rule.by_set_pos.is_empty() =>
        {
            Err(UNSUPPORTED)
        }
        "DAILY" if rule.by_day.is_empty() => Ok(new("daily")),
        "DAILY" if rule.interval == 1 => Ok(weekly(names(&rule.by_day))),
        "WEEKLY" if rule.by_day.is_empty() => {
            let day = day_of_week(start).ok_or(UNSUPPORTED)?;
            Ok(weekly(vec![DAYS[usize::from(day)].to_owned()]))
        }
        "WEEKLY" => Ok(weekly(names(&rule.by_day))),
        "MONTHLY" if rule.by_month.is_empty() => {
            // The longest month there is.
            let january = Wall::date(start.y, 1, 1);
            Ok(if rule.by_day.is_empty() {
                Pattern {
                    day_of_month: Some(day_of_month(rule, start, january)?),
                    ..new("absoluteMonthly")
                }
            } else {
                let (index, days) = relative(rule)?;
                Pattern {
                    index: Some(index),
                    days_of_week: Some(days),
                    ..new("relativeMonthly")
                }
            })
        }
        "YEARLY" => {
            let month = match rule.by_month[..] {
                [] if rule.by_day.is_empty() && rule.by_month_day.is_empty() => start.m,
                [month @ 1..=12] => month,
                _ => return Err(UNSUPPORTED),
            };
            // A leap year, for February 29.
            let in_month = Wall::date(2028, month, 1);
            Ok(if rule.by_day.is_empty() {
                Pattern {
                    month: Some(month),
                    day_of_month: Some(day_of_month(rule, start, in_month)?),
                    ..new("absoluteYearly")
                }
            } else {
                let (index, days) = relative(rule)?;
                Pattern {
                    month: Some(month),
                    index: Some(index),
                    days_of_week: Some(days),
                    ..new("relativeYearly")
                }
            })
        }
        _ => Err(UNSUPPORTED),
    }
}

fn day_of_month(rule: &Recur, start: Wall, month: Wall) -> Result<i8, DavError> {
    let last = days_in_month(month.y, month.m);
    match (&rule.by_month_day[..], &rule.by_set_pos[..]) {
        ([], []) => Ok(start.d),
        ([-1], []) => Ok(last),
        ([day], []) if (1..=last).contains(day) => Ok(*day),
        ([28, 29], [-1]) => Ok(29),
        ([28, 29, 30], [-1]) => Ok(30),
        _ => Err(UNSUPPORTED),
    }
}

/// "The second Tuesday", "the last working day".
fn relative(rule: &Recur) -> Result<(String, Vec<String>), DavError> {
    if !rule.by_month_day.is_empty() {
        return Err(UNSUPPORTED);
    }
    let position = match (&rule.by_day[..], &rule.by_set_pos[..]) {
        ([one], []) => one.ordinal.map(i64::from),
        (days, [position]) if days.iter().all(|day| day.ordinal.is_none()) => Some(*position),
        _ => None,
    };
    let index = INDEX
        .iter()
        .find(|(_, number)| Some(*number) == position)
        .ok_or(UNSUPPORTED)?;
    let days = names(&rule.by_day);
    let known = matches!(days.len(), 1 | 7) || days == DAYS[..5] || days == DAYS[5..];
    if !known {
        return Err(UNSUPPORTED);
    }
    Ok((index.0.to_owned(), days))
}

fn range_of(rule: &Recur, start: Wall, zone: Option<&Zone>) -> Result<Range, DavError> {
    let mut range = Range {
        kind: "noEnd".to_owned(),
        start_date: start.to_date_string(),
        recurrence_time_zone: Some(match zone {
            Some(zone) => windows_name(&zone.id)
                .ok_or(DavError::Unsupported("series in this time zone"))?
                .to_owned(),
            None => "UTC".to_owned(),
        }),
        ..Range::default()
    };
    if let Some(count) = rule.count {
        range.kind = "numbered".to_owned();
        range.number_of_occurrences = Some(count);
    } else if let Some(until) = &rule.until {
        let (wall, is_date, is_utc) = parse_ics_datetime(until).ok_or(UNSUPPORTED)?;
        let last = match zone {
            Some(zone) if !is_date => {
                let until = if is_utc {
                    zone.utc_to_wall(wall.as_utc_ms())
                } else {
                    wall
                };
                // The meeting of that day may start after the end of the rule.
                let meeting = Wall {
                    y: until.y,
                    m: until.m,
                    d: until.d,
                    ..start
                };
                if meeting.as_utc_ms() > until.as_utc_ms() {
                    add_days(until, -1)
                } else {
                    until
                }
            }
            _ => wall,
        };
        range.kind = "endDate".to_owned();
        range.end_date = Some(last.to_date_string());
    }
    Ok(range)
}

/// The RRULE that says the same. `None`: a kind nobody knows yet.
pub(super) fn to_rule(recurrence: &Recurrence, start: Wall, zone: Option<&Zone>) -> Option<String> {
    let Recurrence { pattern, range } = recurrence;
    let days: Vec<&str> = pattern
        .days_of_week
        .iter()
        .flatten()
        .map(|name| Some(SHORT[number(name)?]))
        .collect::<Option<_>>()?;
    let relative = || {
        let index = pattern.index.as_deref().unwrap_or("first");
        let (_, position) = INDEX
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(index))?;
        Some(match &days[..] {
            [] => return None,
            [day] => format!("BYDAY={position}{day}"),
            days => format!("BYDAY={};BYSETPOS={position}", days.join(",")),
        })
    };
    let month = pattern.month.unwrap_or(start.m);
    let day = pattern.day_of_month.unwrap_or(start.d);
    let mut parts = match pattern.kind.to_ascii_lowercase().as_str() {
        "daily" => vec!["FREQ=DAILY".to_owned()],
        "weekly" => {
            let mut parts = vec!["FREQ=WEEKLY".to_owned()];
            if !days.is_empty() {
                parts.push(format!("BYDAY={}", days.join(",")));
            }
            // Only matters when weeks are skipped.
            let first = pattern.first_day_of_week.as_deref().and_then(number);
            if let Some(first @ 1..) = first.filter(|_| pattern.interval > 1) {
                parts.push(format!("WKST={}", SHORT[first]));
            }
            parts
        }
        "absolutemonthly" => vec![
            "FREQ=MONTHLY".to_owned(),
            match day {
                29 => "BYMONTHDAY=28,29;BYSETPOS=-1".to_owned(),
                30 => "BYMONTHDAY=28,29,30;BYSETPOS=-1".to_owned(),
                31.. => "BYMONTHDAY=-1".to_owned(),
                day => format!("BYMONTHDAY={day}"),
            },
        ],
        "relativemonthly" => vec!["FREQ=MONTHLY".to_owned(), relative()?],
        "absoluteyearly" => vec![
            "FREQ=YEARLY".to_owned(),
            format!("BYMONTH={month}"),
            if month == 2 && day >= 29 {
                "BYMONTHDAY=-1".to_owned()
            } else {
                format!("BYMONTHDAY={day}")
            },
        ],
        "relativeyearly" => vec![
            "FREQ=YEARLY".to_owned(),
            format!("BYMONTH={month}"),
            relative()?,
        ],
        _ => return None,
    };
    if pattern.interval > 1 {
        parts.insert(1, format!("INTERVAL={}", pattern.interval));
    }
    match range.kind.to_ascii_lowercase().as_str() {
        "numbered" => parts.push(format!("COUNT={}", range.number_of_occurrences?)),
        "enddate" => {
            let last = parse_wall_iso(range.end_date.as_deref()?)?;
            parts.push(match zone {
                None => format!("UNTIL={:04}{:02}{:02}", last.y, last.m, last.d),
                Some(zone) => {
                    let end = Wall {
                        y: last.y,
                        m: last.m,
                        d: last.d,
                        ..start
                    };
                    format!("UNTIL={}", format_utc_ics(zone.wall_to_utc_ms(end)))
                }
            });
        }
        _ => {}
    }
    Some(parts.join(";"))
}

/// The date nearest to a time that stands for a whole day.
pub(super) fn nearest_day(utc_ms: i64) -> Wall {
    let wall = Zone::utc().utc_to_wall(utc_ms + DAY_MS / 2);
    Wall::date(wall.y, wall.m, wall.d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin() -> Zone {
        Zone::iana("Europe/Berlin").expect("zone")
    }

    fn there(rule: &str, start: Wall) -> Result<Recurrence, DavError> {
        from_rule(rule, start, Some(&berlin()))
    }

    #[test]
    fn rules_survive_the_way_there_and_back() {
        // Thursday
        let start = Wall::new(2027, 1, 28, 9, 30, 0);
        for rule in [
            "FREQ=DAILY",
            "FREQ=DAILY;INTERVAL=3;COUNT=5",
            "FREQ=WEEKLY;BYDAY=TU,TH",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,SU;WKST=SU",
            "FREQ=MONTHLY;BYMONTHDAY=28",
            "FREQ=MONTHLY;BYMONTHDAY=28,29;BYSETPOS=-1",
            "FREQ=MONTHLY;BYMONTHDAY=28,29,30;BYSETPOS=-1",
            "FREQ=MONTHLY;BYMONTHDAY=-1",
            "FREQ=MONTHLY;INTERVAL=2;BYDAY=4TH",
            "FREQ=MONTHLY;BYDAY=-1FR",
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
            "FREQ=YEARLY;BYMONTH=1;BYMONTHDAY=28",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=-1",
            "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH;UNTIL=20301128T083000Z",
            "FREQ=WEEKLY;BYDAY=TH;UNTIL=20270624T073000Z",
        ] {
            let there = there(rule, start).unwrap_or_else(|e| panic!("{rule}: {e}"));
            let back = to_rule(&there, start, Some(&berlin()));
            assert_eq!(back.as_deref(), Some(rule), "{there:?}");
        }
    }

    #[test]
    fn short_rules_get_the_day_of_the_start() {
        let start = Wall::new(2027, 1, 31, 9, 30, 0);
        for (rule, full) in [
            ("FREQ=WEEKLY", "FREQ=WEEKLY;BYDAY=SU"),
            ("FREQ=MONTHLY", "FREQ=MONTHLY;BYMONTHDAY=-1"),
            ("FREQ=YEARLY", "FREQ=YEARLY;BYMONTH=1;BYMONTHDAY=31"),
            ("FREQ=DAILY;BYDAY=MO,FR", "FREQ=WEEKLY;BYDAY=MO,FR"),
        ] {
            let there = there(rule, start).expect(rule);
            let back = to_rule(&there, start, Some(&berlin()));
            assert_eq!(back.as_deref(), Some(full));
        }
    }

    #[test]
    fn what_outlook_cannot_repeat_is_refused() {
        let start = Wall::new(2027, 1, 28, 9, 30, 0);
        for rule in [
            "FREQ=HOURLY",
            "FREQ=DAILY;INTERVAL=2;BYDAY=MO",
            "FREQ=MONTHLY;BYDAY=5MO",
            "FREQ=MONTHLY;BYDAY=MO,WE",
            "FREQ=MONTHLY;BYDAY=MO,WE;BYSETPOS=1",
            "FREQ=MONTHLY;BYMONTHDAY=1,15",
            "FREQ=MONTHLY;BYMONTHDAY=-2",
            "FREQ=MONTHLY;BYMONTH=1,2",
            "FREQ=YEARLY;BYDAY=20MO",
            "FREQ=YEARLY;BYMONTH=1,7",
            "nonsense",
        ] {
            assert!(
                matches!(there(rule, start), Err(DavError::Unsupported(_))),
                "{rule}"
            );
        }
    }

    #[test]
    fn a_rule_that_ends_before_the_meeting_of_the_day_leaves_it_out() {
        let start = Wall::new(2027, 1, 28, 9, 30, 0);
        for (until, last) in [
            ("20270204T083000Z", "2027-02-04"),
            ("20270204T082959Z", "2027-02-03"),
            ("20270204", "2027-02-04"),
        ] {
            let there = there(&format!("FREQ=DAILY;UNTIL={until}"), start).expect(until);
            assert_eq!(there.range.end_date.as_deref(), Some(last), "{until}");
        }
    }
}
