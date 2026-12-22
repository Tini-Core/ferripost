//! Reads an event into the words of the invitation mail: date and time in the
//! event's own zone (the mail cannot know the reader's; their calendar
//! converts), a sentence for the recurrence, guests by name, and what changed
//! between two versions.

use chrono::{NaiveDate, TimeZone, Utc};
use ferripost_core::i18n::{format_full_date, format_long_date, weekday_name};
use ferripost_core::{
    ConferenceFields, ConferenceSource, Language, VENDOR_CONFERENCE_PROPS, extract_conference_link,
    without_conference_text,
};

use super::invite_mail::{MailChanges, MailEvent, MailWhen, join_words};
use super::{component_recurrence_id, pick_component, text_capped};
use crate::calendar::ics::{
    Component, event_times, mailto_address, read_attendees, recurrence_id_to_utc_ms,
};
use crate::calendar::recurrence::Recur;
use crate::calendar::tz::{DAY_MS, Wall, Zone, resolve_zone};

const MAX_GUESTS_LISTED: usize = 40;

/// Start and end of an event as the mail tells them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub start_utc: i64,
    pub end_utc: i64,
    pub all_day: bool,
    pub tzid: Option<String>,
}

impl Span {
    pub fn of(comp: &Component) -> Option<Self> {
        let times = event_times(comp, None)?;
        Some(Self {
            start_utc: times.start.utc_ms,
            end_utc: times.end_utc,
            all_day: times.start.all_day,
            tzid: times.start.tzid,
        })
    }

    /// The same length, starting at another time.
    pub fn starting_at(&self, start_utc: i64) -> Self {
        Self {
            start_utc,
            end_utc: start_utc + (self.end_utc - self.start_utc),
            ..self.clone()
        }
    }
}

fn day_of(wall: Wall) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(wall.y), wall.m as u32, wall.d as u32).unwrap_or_default()
}

fn utc_day(ms: i64) -> NaiveDate {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|t| t.date_naive())
        .unwrap_or_default()
}

/// Date, time range and zone of an event for the mail.
pub fn mail_when(lang: Language, span: &Span) -> MailWhen {
    if span.all_day {
        let first = format_full_date(lang, utc_day(span.start_utc));
        let date = if span.end_utc - span.start_utc > DAY_MS {
            let last = format_full_date(lang, utc_day(span.end_utc - DAY_MS));
            format!("{first} – {last}")
        } else {
            first
        };
        return MailWhen {
            date,
            time: None,
            zone: None,
        };
    }
    let zone: Zone = resolve_zone(span.tzid.as_deref());
    let start = zone.utc_to_wall(span.start_utc);
    let clock = |ms: i64| {
        let wall = zone.utc_to_wall(ms);
        format!("{:02}:{:02}", wall.h, wall.mi)
    };
    let last = span.end_utc.max(span.start_utc);
    let mut time = clock(span.start_utc);
    if last > span.start_utc {
        time = format!("{time} – {}", clock(last));
    }
    let time = format!("{time} {}", zone.short_name(lang, last));
    let zone_line = zone.id.rsplit_once('/').map(|(_, city)| {
        let label = match lang {
            Language::De => "Zeitzone",
            Language::En => "Time zone",
        };
        format!("{label}: {} ({})", city.replace('_', " "), zone.id)
    });
    MailWhen {
        date: format_full_date(lang, day_of(start)),
        time: Some(time),
        zone: zone_line,
    }
}

/// A sentence for the recurrence, e.g. "Every week on Monday, until 29 March
/// 2027". Covers what the editor can build (frequency, interval, weekdays,
/// end); any other rule is named without detail rather than described wrongly.
pub fn describe_repeat(rrule: &str, lang: Language) -> String {
    let german = lang == Language::De;
    describe_simple_rule(rrule, lang).unwrap_or_else(|| {
        if german {
            "Serientermin"
        } else {
            "Recurring event"
        }
        .to_owned()
    })
}

fn describe_simple_rule(rrule: &str, lang: Language) -> Option<String> {
    let german = lang == Language::De;
    let known = ["FREQ", "INTERVAL", "COUNT", "UNTIL", "WKST", "BYDAY"];
    let simple = rrule
        .split(';')
        .filter_map(|part| part.split_once('='))
        .all(|(key, _)| known.iter().any(|k| key.eq_ignore_ascii_case(k)));
    let rule = Recur::parse(rrule)?;
    if !simple || rule.by_day.iter().any(|d| d.ordinal.is_some()) {
        return None;
    }
    let (one, many) = match (rule.freq.as_str(), german) {
        ("DAILY", true) => ("Jeden Tag", "Tage"),
        ("WEEKLY", true) => ("Jede Woche", "Wochen"),
        ("MONTHLY", true) => ("Jeden Monat", "Monate"),
        ("YEARLY", true) => ("Jedes Jahr", "Jahre"),
        ("DAILY", false) => ("Every day", "days"),
        ("WEEKLY", false) => ("Every week", "weeks"),
        ("MONTHLY", false) => ("Every month", "months"),
        ("YEARLY", false) => ("Every year", "years"),
        _ => return None,
    };
    let mut text = if rule.interval <= 1 {
        one.to_owned()
    } else {
        let every = if german { "Alle" } else { "Every" };
        format!("{every} {} {many}", rule.interval)
    };
    if !rule.by_day.is_empty() {
        if rule.freq != "WEEKLY" {
            return None;
        }
        let mut days: Vec<u8> = rule.by_day.iter().map(|d| d.weekday).collect();
        days.sort_unstable();
        let names: Vec<&str> = days.iter().map(|d| weekday_name(lang, *d)).collect();
        let (on, and) = if german { ("am", "und") } else { ("on", "and") };
        text += &format!(" {on} {}", join_words(&names, and));
    }
    if let Some(until) = &rule.until {
        let (wall, _, _) = crate::calendar::tz::parse_ics_datetime(until)?;
        let word = if german { "bis" } else { "until" };
        text += &format!(", {word} {}", format_long_date(lang, day_of(wall)));
    } else if let Some(count) = rule.count {
        text += &if german {
            format!(", {count}-mal")
        } else {
            format!(", {count} times")
        };
    }
    Some(text)
}

/// The places a component can carry a meeting address.
pub fn conference_fields(comp: &Component) -> ConferenceFields {
    let values = |name: &str| -> Vec<String> {
        comp.props_named(name)
            .map(|p| crate::calendar::ics::unescape_text(&p.value))
            .filter(|v| !v.is_empty())
            .collect()
    };
    ConferenceFields {
        conference: values("CONFERENCE"),
        vendor: VENDOR_CONFERENCE_PROPS
            .iter()
            .flat_map(|name| values(name))
            .collect(),
        location: comp.prop_text("LOCATION"),
        url: comp.prop_text("URL"),
        description: comp.prop_text("DESCRIPTION"),
    }
}

/// An event in the words of the mail.
#[derive(Debug, Clone)]
pub struct EventForMail {
    pub event: MailEvent,
    /// Guests by name, optional ones marked; the organizer is left out.
    pub guests: Vec<String>,
    pub notes: Option<String>,
    pub span: Option<Span>,
}

/// The event of a calendar object in the words of the mail; `None` if it has
/// no usable event.
pub fn event_for_mail(
    root: &Component,
    lang: Language,
    recurrence_id: Option<&str>,
) -> Option<EventForMail> {
    let comp = pick_component(root, recurrence_id)?;
    comp.prop_value("UID")
        .filter(|uid| !uid.trim().is_empty())?;
    let link = extract_conference_link(&conference_fields(comp), &[]);
    let mut location = text_capped(comp, "LOCATION", super::MAX_LOCATION);
    let mut notes = text_capped(comp, "DESCRIPTION", super::MAX_DESCRIPTION);
    if let Some(link) = link
        .as_ref()
        .filter(|link| link.source == ConferenceSource::Conference)
    {
        // Ferripost repeats the address in LOCATION and DESCRIPTION; the mail
        // shows it once, in its own row.
        (location, notes) =
            without_conference_text(location.as_deref(), notes.as_deref(), &link.url);
    }
    let organizer = comp
        .prop("ORGANIZER")
        .and_then(|p| mailto_address(&p.value));
    let invited: Vec<_> = read_attendees(comp)
        .into_iter()
        .filter(|a| Some(&a.email) != organizer.as_ref())
        .collect();
    let mut guests: Vec<String> = invited
        .iter()
        .take(MAX_GUESTS_LISTED)
        .map(|a| {
            let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
            let optional = if a.role == "OPT-PARTICIPANT" {
                " (optional)"
            } else {
                ""
            };
            format!("{}{optional}", name.unwrap_or(&a.email))
        })
        .collect();
    if invited.len() > MAX_GUESTS_LISTED {
        guests.push(format!("+{}", invited.len() - MAX_GUESTS_LISTED));
    }
    // One occurrence that has no exception yet: the series supplies the
    // details, the occurrence its own time. Otherwise the series' first date
    // would read as the time "before" in the update.
    let span = Span::of(comp).map(|span| match recurrence_id {
        Some(rid) if component_recurrence_id(comp).as_deref() != Some(rid) => {
            recurrence_id_to_utc_ms(rid).map_or(span.clone(), |start| span.starting_at(start))
        }
        _ => span,
    });
    Some(EventForMail {
        event: MailEvent {
            title: text_capped(comp, "SUMMARY", super::MAX_SUMMARY),
            when: span.as_ref().map(|span| mail_when(lang, span)),
            location,
            link: link.map(|link| link.url),
            // A single occurrence does not repeat, whether it has an
            // exception or not.
            repeats: match recurrence_id {
                Some(_) => None,
                None => comp
                    .prop_value("RRULE")
                    .map(|rule| describe_repeat(rule, lang)),
            },
        },
        guests,
        notes,
        span,
    })
}

fn same(a: &Option<String>, b: &Option<String>) -> bool {
    a.as_deref().map(str::trim).unwrap_or_default()
        == b.as_deref().map(str::trim).unwrap_or_default()
}

/// What a guest sees differently in `after`, with the previous values.
pub fn mail_changes(before: &EventForMail, after: &EventForMail) -> MailChanges {
    let (was, now) = (&before.event, &after.event);
    let old_when = was.when.as_ref().map(MailWhen::on_one_line);
    let new_when = now.when.as_ref().map(MailWhen::on_one_line);
    let moved = new_when.is_some() && old_when != new_when;
    let changed = |a: &Option<String>, b: &Option<String>| (!same(a, b)).then(|| a.clone());
    MailChanges {
        when: old_when.filter(|_| moved || !same(&was.repeats, &now.repeats)),
        title: changed(&was.title, &now.title),
        location: changed(&was.location, &now.location),
        link: changed(&was.link, &now.link),
        notes: !same(&before.notes, &after.notes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::ics::parse_calendar;

    const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\n\
DTSTART;TZID=Europe/Berlin:20260105T100000\r\nDTEND;TZID=Europe/Berlin:20260105T110000\r\n\
RRULE:FREQ=WEEKLY;BYDAY=WE,MO;UNTIL=20270329T220000Z\r\nSUMMARY:Plan\\, part 1\r\n\
LOCATION:Room 4\\, https://meet.jit.si/abc\r\nCONFERENCE;VALUE=URI:https://meet.jit.si/abc\r\n\
ORGANIZER:mailto:me@example.org\r\nATTENDEE:mailto:me@example.org\r\n\
ATTENDEE;CN=Kim;ROLE=OPT-PARTICIPANT:mailto:kim@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn read(ics: &str, lang: Language, rid: Option<&str>) -> EventForMail {
        event_for_mail(&parse_calendar(ics).expect("parses"), lang, rid).expect("has an event")
    }

    #[test]
    fn describes_the_event_in_its_own_zone() {
        let en = read(SERIES, Language::En, None);
        assert_eq!(en.event.title.as_deref(), Some("Plan, part 1"));
        assert_eq!(en.event.location.as_deref(), Some("Room 4"));
        assert_eq!(en.event.link.as_deref(), Some("https://meet.jit.si/abc"));
        assert_eq!(en.guests, ["Kim (optional)"]);
        assert_eq!(
            en.event.repeats.as_deref(),
            Some("Every week on Monday and Wednesday, until 29 March 2027")
        );
        let when = en.event.when.expect("time");
        assert_eq!(
            when.on_one_line(),
            "Monday 5 January 2026, 10:00 – 11:00 CET"
        );
        assert_eq!(
            when.zone.as_deref(),
            Some("Time zone: Berlin (Europe/Berlin)")
        );
        let de = read(SERIES, Language::De, None).event.when.expect("time");
        assert_eq!(
            de.on_one_line(),
            "Montag, 5. Januar 2026, 10:00 – 11:00 MEZ"
        );
    }

    #[test]
    fn an_occurrence_without_exception_has_its_own_date() {
        let one = read(SERIES, Language::En, Some("20260706T080000Z"));
        assert_eq!(
            one.event.when.expect("time").on_one_line(),
            "Monday 6 July 2026, 10:00 – 11:00 CEST"
        );
        assert_eq!(one.event.repeats, None);
    }

    #[test]
    fn rules_the_editor_cannot_build_stay_generic() {
        for (rule, text) in [
            ("FREQ=DAILY;INTERVAL=3;COUNT=5", "Every 3 days, 5 times"),
            ("FREQ=MONTHLY;BYMONTHDAY=3", "Recurring event"),
            ("FREQ=MONTHLY;BYDAY=2MO", "Recurring event"),
            ("FREQ=WEEKLY;BYSETPOS=1", "Recurring event"),
        ] {
            assert_eq!(describe_repeat(rule, Language::En), text);
        }
    }

    #[test]
    fn all_day_events_name_the_last_day() {
        let span = |days: i64| Span {
            start_utc: 0,
            end_utc: days * DAY_MS,
            all_day: true,
            tzid: None,
        };
        let one = mail_when(Language::En, &span(1));
        assert_eq!(one.on_one_line(), "Thursday 1 January 1970");
        let three = mail_when(Language::En, &span(3));
        assert_eq!(
            three.date,
            "Thursday 1 January 1970 – Saturday 3 January 1970"
        );
    }

    #[test]
    fn changes_carry_the_old_values() {
        let before = read(SERIES, Language::En, None);
        let moved = SERIES
            .replace("T100000", "T093000")
            .replace("Room 4", "Room 5");
        let changes = mail_changes(&before, &read(&moved, Language::En, None));
        assert_eq!(
            changes.when.as_deref(),
            Some("Monday 5 January 2026, 10:00 – 11:00 CET")
        );
        assert_eq!(changes.location, Some(Some("Room 4".to_owned())));
        assert!(changes.title.is_none() && !changes.notes);
        assert!(mail_changes(&before, &before).is_empty());
    }
}
