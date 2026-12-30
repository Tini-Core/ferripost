//! What has to be sent to turn a Microsoft event into the one the user wants.
//!
//! Only fields that differ are sent. Everything Ferripost does not know about
//! an event stays as it is, and guests only hear of real changes.

use serde_json::{Map, Value, json};

use super::event::{CALL_PROPERTY, GraphEvent, UID_PROPERTY};
use super::recurrence::from_rule;
use super::zones::windows_name;
use crate::calendar::edit::https_address;
use crate::calendar::ics::{
    Component, event_times, mailto_address, read_alarms, read_attendees, unescape_text,
};
use crate::calendar::tz::{Wall, Zone, resolve_zone};
use crate::dav::DavError;

/// The addresses of the user, the one of the account first.
#[derive(Debug, Clone)]
pub struct Myself {
    pub address: String,
    pub others: Vec<String>,
}

impl Myself {
    pub(super) fn is(&self, address: &str) -> bool {
        self.address == address || self.others.iter().any(|other| other == address)
    }
}

#[derive(Debug, Default)]
pub(super) struct Change {
    pub fields: Map<String, Value>,
    /// New notes for an online meeting: they have to be put above what the
    /// service wrote there.
    pub notes: Option<String>,
    pub answer: Option<Answer>,
    /// The organizer calls the meeting off.
    pub cancel: bool,
    /// The service forgets the exceptions of a series when its times change.
    pub moves_series: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Answer {
    pub action: &'static str,
    /// The service tells the organizer. Off when Ferripost did by mail.
    pub notify: bool,
}

impl Change {
    pub(super) fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.notes.is_none() && self.answer.is_none() && !self.cancel
    }
}

/// A new event.
pub(super) fn creation(wanted: &Component, me: &Myself) -> Result<Change, DavError> {
    let mut change = change(None, &GraphEvent::default(), wanted, me)?;
    let uid = wanted.prop_text("UID").unwrap_or_default();
    let mut properties = vec![json!({"id": UID_PROPERTY, "value": uid})];
    if let Some(Value::Array(call)) = change.fields.remove(EXTENDED) {
        properties.extend(call);
    }
    change.fields.insert(EXTENDED.to_owned(), properties.into());
    Ok(change)
}

const EXTENDED: &str = "singleValueExtendedProperties";

/// `now` is the event as the service has it, `event` the same in its words.
pub(super) fn change(
    now: Option<&Component>,
    event: &GraphEvent,
    wanted: &Component,
    me: &Myself,
) -> Result<Change, DavError> {
    let mut change = Change::default();
    if wanted.has_prop("RDATE") {
        return Err(DavError::Unsupported("extra dates of a series"));
    }
    let differs = |name: &str| {
        let text = |event: &Component| event.prop_text(name).map(|text| tidy(&text));
        let wanted = text(wanted);
        (now.and_then(text) != wanted).then(|| wanted.unwrap_or_default())
    };
    let fields = &mut change.fields;
    if let Some(subject) = differs("SUMMARY") {
        fields.insert("subject".into(), subject.into());
    }
    if let Some(place) = differs("LOCATION") {
        fields.insert("location".into(), json!({"displayName": place}));
    }
    let own_call = event.own_call();
    if let Some(notes) = differs("DESCRIPTION") {
        if event.is_online_meeting || own_call.is_some() {
            change.notes = Some(notes);
        } else {
            let body = json!({"contentType": "text", "content": notes});
            fields.insert("body".into(), body);
        }
    }
    let wanted_call = call_of(wanted);
    if now.and_then(call_of) != wanted_call {
        if own_call.is_some() {
            return Err(DavError::Unsupported(
                "another address for its own online meeting",
            ));
        }
        let call = json!([{"id": CALL_PROPERTY, "value": wanted_call.unwrap_or_default()}]);
        fields.insert(EXTENDED.into(), call);
    }

    change.moves_series = time_and_rule(now, wanted, fields)? && event.is_series();

    let show_as = |event: &Component, guest: bool| {
        let is = |name: &str, value: &str| {
            event
                .prop_value(name)
                .is_some_and(|v| v.eq_ignore_ascii_case(value))
        };
        if is("TRANSP", "TRANSPARENT") {
            "free"
        } else if is("STATUS", "TENTATIVE") && !guest {
            "tentative"
        } else {
            "busy"
        }
    };
    let guest = event.is_guest();
    let wanted_as = show_as(wanted, guest);
    if now.map(|now| show_as(now, guest)) != Some(wanted_as) {
        fields.insert("showAs".into(), wanted_as.into());
    }
    let wanted_class = sensitivity(wanted);
    if now.map_or("normal", sensitivity) != wanted_class {
        fields.insert("sensitivity".into(), wanted_class.into());
    }
    let wanted_names = categories(wanted);
    if now.map(categories).unwrap_or_default() != wanted_names {
        fields.insert("categories".into(), wanted_names.into());
    }
    let alarm = reminder(wanted);
    // Left out, a new event would get the reminder of the user's settings.
    if now.map(reminder) != Some(alarm) {
        fields.insert("isReminderOn".into(), alarm.is_some().into());
        if let Some(minutes) = alarm {
            fields.insert("reminderMinutesBeforeStart".into(), minutes.into());
        }
    }

    // Guests of someone else's meeting are never sent: the service would
    // invite them in the name of the user.
    if !guest && invites(wanted, me) {
        let wanted_guests = guests(wanted, me);
        if now.map(|now| guests(now, me)).unwrap_or_default() != wanted_guests {
            fields.insert("attendees".into(), attendees(event, &wanted_guests));
        }
    }
    if guest {
        change.answer = answer(now, wanted, me);
    }
    let cancelled = |event: &Component| event.prop_value("STATUS") == Some("CANCELLED");
    change.cancel =
        !guest && !event.attendees.is_empty() && cancelled(wanted) && !now.is_some_and(cancelled);
    Ok(change)
}

/// The service ends lines in its own way and drops spaces at the end.
fn tidy(text: &str) -> String {
    text.replace("\r\n", "\n").trim_end().to_owned()
}

fn call_of(event: &Component) -> Option<String> {
    event
        .props_named("CONFERENCE")
        .find_map(|call| https_address(&call.value))
}

fn sensitivity(event: &Component) -> &'static str {
    match event.prop_value("CLASS") {
        Some("PRIVATE") => "private",
        Some("CONFIDENTIAL") => "confidential",
        _ => "normal",
    }
}

fn categories(event: &Component) -> Vec<String> {
    event
        .props_named("CATEGORIES")
        .flat_map(|names| split_list(&names.value))
        .filter(|name| !name.is_empty())
        .collect()
}

/// Splits at commas that are not escaped.
fn split_list(value: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut escaped = false;
    for c in value.chars() {
        if c == ',' && !escaped {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    parts
        .iter()
        .map(|part| unescape_text(part).trim().to_owned())
        .collect()
}

/// Minutes before the start. The service knows one reminder per event.
fn reminder(event: &Component) -> Option<i64> {
    let start = event_times(event, None)?.start.utc_ms;
    read_alarms(event)
        .iter()
        .filter(|alarm| alarm.relative_to == "START")
        .map(|alarm| match alarm.absolute_utc {
            Some(at) => (start - at) / 60_000,
            None => -alarm.offset_seconds / 60,
        })
        .find(|minutes| *minutes >= 0)
}

/// Whether the service may invite the guests of this event.
fn invites(event: &Component, me: &Myself) -> bool {
    event.prop("ORGANIZER").is_none_or(|organizer| {
        let by_client = organizer
            .param("SCHEDULE-AGENT")
            .is_some_and(|agent| !agent.eq_ignore_ascii_case("SERVER"));
        !by_client && mailto_address(&organizer.value).is_some_and(|address| me.is(&address))
    })
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Guest {
    address: String,
    kind: &'static str,
}

fn guests(event: &Component, me: &Myself) -> Vec<Guest> {
    let mut guests: Vec<Guest> = read_attendees(event)
        .into_iter()
        .filter(|guest| !me.is(&guest.email))
        .map(|guest| Guest {
            kind: match (guest.cutype.as_str(), guest.role.as_str()) {
                ("RESOURCE" | "ROOM", _) => "resource",
                (_, "OPT-PARTICIPANT" | "NON-PARTICIPANT") => "optional",
                _ => "required",
            },
            address: guest.email,
        })
        .collect();
    guests.sort();
    guests.dedup_by(|a, b| a.address == b.address);
    guests
}

/// The whole list: who is left out is uninvited. Entries Ferripost cannot
/// show, such as internal ones without a mail address, stay on it.
fn attendees(event: &GraphEvent, wanted: &[Guest]) -> Value {
    let entry = |address: &str, name: Option<&str>, kind: &str| {
        let mut person = json!({"address": address});
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            person["name"] = name.into();
        }
        json!({"emailAddress": person, "type": kind})
    };
    let mut list: Vec<Value> = wanted
        .iter()
        .map(|guest| {
            let known = event
                .attendees
                .iter()
                .find(|known| known.email_address.mail().as_deref() == Some(&guest.address));
            let name = known.and_then(|known| known.email_address.name.as_deref());
            entry(&guest.address, name, guest.kind)
        })
        .collect();
    for hidden in &event.attendees {
        let (None, Some(address)) = (
            hidden.email_address.mail(),
            hidden.email_address.address.as_deref(),
        ) else {
            continue;
        };
        let kind = hidden.kind.as_deref().unwrap_or("required");
        list.push(entry(address, hidden.email_address.name.as_deref(), kind));
    }
    list.into()
}

fn answer(now: Option<&Component>, wanted: &Component, me: &Myself) -> Option<Answer> {
    let mine = |event: &Component| {
        let guest = read_attendees(event)
            .into_iter()
            .find(|guest| me.is(&guest.email))?;
        Some(guest.partstat)
    };
    let wanted_answer = mine(wanted)?;
    if now.and_then(mine).as_ref() == Some(&wanted_answer) {
        return None;
    }
    let action = match wanted_answer.as_str() {
        "ACCEPTED" => "accept",
        "TENTATIVE" => "tentativelyAccept",
        "DECLINED" => "decline",
        _ => return None,
    };
    let by_mail = wanted
        .prop("ORGANIZER")
        .and_then(|organizer| organizer.param("SCHEDULE-AGENT"))
        .is_some_and(|agent| !agent.eq_ignore_ascii_case("SERVER"));
    Some(Answer {
        action,
        notify: !by_mail,
    })
}

#[derive(PartialEq)]
struct Times {
    all_day: bool,
    start: i64,
    end: i64,
    /// Where a series happens: its other meetings depend on it.
    series_zone: Option<String>,
}

fn time_and_rule(
    now: Option<&Component>,
    wanted: &Component,
    fields: &mut Map<String, Value>,
) -> Result<bool, DavError> {
    let read = |event: &Component| {
        let times = event_times(event, None)?;
        let zone = resolve_zone(times.start.tzid.as_deref());
        let rule = event.prop_value("RRULE");
        let start: Wall = times.start.wall;
        let series_zone = rule.filter(|_| !times.start.all_day).map(|_| {
            let name = windows_name(&zone.id).unwrap_or(&zone.id);
            name.to_owned()
        });
        let recurrence = rule.map(|rule| {
            let zone = (!times.start.all_day).then_some(&zone);
            from_rule(rule, start, zone)
        });
        let times = Times {
            all_day: times.start.all_day,
            start: times.start.utc_ms,
            end: times.end_utc,
            series_zone,
        };
        Some((times, zone, recurrence))
    };
    let (times, zone, recurrence) =
        read(wanted).ok_or(DavError::Unsupported("events without a time"))?;
    let recurrence = recurrence.transpose()?;
    let before = now.and_then(read);
    let mut changed = false;
    if before.as_ref().map(|(times, ..)| times) != Some(&times) {
        let (zone, name) = match windows_name(&zone.id) {
            Some(name) if !times.all_day => (zone, name),
            _ => (Zone::utc(), "UTC"),
        };
        let at = |utc_ms: i64| {
            let wall = zone.utc_to_wall(utc_ms).to_iso_string();
            json!({"dateTime": wall, "timeZone": name})
        };
        fields.insert("start".into(), at(times.start));
        fields.insert("end".into(), at(times.end));
        fields.insert("isAllDay".into(), times.all_day.into());
        changed = true;
    }
    let known = match before {
        Some((_, _, Some(Ok(known)))) => Some(known),
        _ => None,
    };
    if known != recurrence {
        let rule = serde_json::to_value(&recurrence).map_err(|_| DavError::InvalidAnswer)?;
        fields.insert("recurrence".into(), rule);
        changed = true;
    }
    Ok(changed)
}

/// Puts new notes above the part of an online meeting's text (HTML) that the
/// service needs to keep. `None` when that part cannot be found.
pub(super) fn notes_above_meeting(html: &str, notes: &str) -> Option<String> {
    let rule = html.find(&"_".repeat(20))?;
    let before = &html[..rule];
    let start = ["<div", "<p", "<span"]
        .iter()
        .find_map(|tag| before.rfind(tag))
        .unwrap_or(rule);
    let mut out = String::new();
    for c in notes.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br>\n"),
            c => out.push(c),
        }
    }
    Some(format!(
        "<html><body><div>{out}</div><br>\n{}",
        &html[start..]
    ))
}

#[cfg(test)]
mod tests {
    use super::super::event::to_calendar;
    use super::*;
    use crate::calendar::ics::parse_calendar;

    fn me() -> Myself {
        Myself {
            address: "me@example.org".into(),
            others: vec!["alias@example.org".into()],
        }
    }

    fn event(lines: &str) -> Component {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a@b\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            lines.replace('\n', "\r\n")
        );
        parse_calendar(&ics).expect("ics").children.remove(0)
    }

    const TIMES: &str = "DTSTART;TZID=Europe/Vienna:20270625T120000\nDURATION:PT1H";

    #[test]
    fn a_new_event_says_everything_that_matters() {
        let wanted = event(&format!(
            "{TIMES}\nSUMMARY:Jour fixe\nLOCATION:Room 4\nDESCRIPTION:One\\nTwo\n\
             CONFERENCE;VALUE=URI:https://meet.example.org/x\nRRULE:FREQ=WEEKLY;COUNT=3\n\
             ORGANIZER:mailto:alias@example.org\nATTENDEE;ROLE=CHAIR:mailto:alias@example.org\n\
             ATTENDEE;CN=Ann;ROLE=OPT-PARTICIPANT:mailto:ann@example.org"
        ));
        let fields = Value::Object(creation(&wanted, &me()).expect("change").fields);
        assert_eq!(
            fields,
            json!({
                "subject": "Jour fixe",
                "location": {"displayName": "Room 4"},
                "body": {"contentType": "text", "content": "One\nTwo"},
                "start": {"dateTime": "2027-06-25T12:00:00", "timeZone": "W. Europe Standard Time"},
                "end": {"dateTime": "2027-06-25T13:00:00", "timeZone": "W. Europe Standard Time"},
                "isAllDay": false,
                "recurrence": {
                    "pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["friday"],
                                "firstDayOfWeek": "monday"},
                    "range": {"type": "numbered", "startDate": "2027-06-25",
                              "numberOfOccurrences": 3,
                              "recurrenceTimeZone": "W. Europe Standard Time"}},
                "showAs": "busy",
                "isReminderOn": false,
                "attendees": [{"emailAddress": {"address": "ann@example.org"}, "type": "optional"}],
                "singleValueExtendedProperties": [
                    {"id": UID_PROPERTY, "value": "a@b"},
                    {"id": CALL_PROPERTY, "value": "https://meet.example.org/x"}],
            })
        );
    }

    #[test]
    fn nobody_is_invited_to_someone_elses_meeting() {
        for organizer in [
            "ORGANIZER:mailto:boss@example.org",
            "ORGANIZER;SCHEDULE-AGENT=CLIENT:mailto:me@example.org",
        ] {
            let wanted = event(&format!(
                "{TIMES}\n{organizer}\nATTENDEE:mailto:ann@example.org"
            ));
            let change = creation(&wanted, &me()).expect("change");
            assert!(!change.fields.contains_key("attendees"), "{organizer}");
        }
    }

    fn served(json: Value) -> (GraphEvent, Component) {
        let mut base = json!({
            "id": "A", "iCalUId": "a@b", "isOrganizer": true, "subject": "Jour fixe",
            "start": {"dateTime": "2027-06-25T10:00:00", "timeZone": "UTC"},
            "end": {"dateTime": "2027-06-25T11:00:00", "timeZone": "UTC"},
            "originalStartTimeZone": "W. Europe Standard Time",
        });
        for (key, value) in json.as_object().expect("object") {
            base[key] = value.clone();
        }
        let event: GraphEvent = serde_json::from_value(base).expect("event");
        let mut root = to_calendar(&event, "me@example.org").expect("calendar");
        (event, root.children.remove(0))
    }

    #[test]
    fn only_what_differs_is_sent() {
        let (graph, now) = served(json!({
            "showAs": "oof", "sensitivity": "personal", "isReminderOn": true,
            "reminderMinutesBeforeStart": 10,
            "body": {"content": "Line  \r\n"}, "categories": ["Red"],
            "attendees": [
                {"type": "required", "emailAddress": {"name": "Ann", "address": "Ann@example.org"}},
                {"type": "resource", "emailAddress": {"name": "Room", "address": "/o=x/cn=room"}}],
        }));
        let none = change(Some(&now), &graph, &now, &me()).expect("change");
        assert!(none.is_empty(), "{none:?}");

        let mut wanted = now.clone();
        wanted.set_prop("SUMMARY", "Other");
        let mut bob = crate::calendar::Property::new("ATTENDEE", "mailto:bob@example.org");
        bob.set_param("CN", "Bob");
        wanted.add_prop(bob);
        let change = change(Some(&now), &graph, &wanted, &me()).expect("change");
        assert_eq!(
            Value::Object(change.fields),
            json!({"subject": "Other", "attendees": [
                {"type": "required", "emailAddress": {"name": "Ann", "address": "ann@example.org"}},
                {"type": "required", "emailAddress": {"address": "bob@example.org"}},
                {"type": "resource", "emailAddress": {"name": "Room", "address": "/o=x/cn=room"}},
            ]})
        );
    }

    #[test]
    fn an_answer_is_an_answer_and_no_edit() {
        let (graph, now) = served(json!({
            "isOrganizer": false, "showAs": "tentative",
            "organizer": {"emailAddress": {"address": "boss@example.org"}},
            "responseStatus": {"response": "notResponded"},
            "attendees": [{"emailAddress": {"address": "me@example.org"}}],
        }));
        for (agent, notify) in [(None, true), (Some("CLIENT"), false)] {
            let mut wanted = now.clone();
            let mine = wanted.prop_mut("ATTENDEE").expect("me");
            mine.set_param("PARTSTAT", "TENTATIVE");
            if let Some(agent) = agent {
                let organizer = wanted.prop_mut("ORGANIZER").expect("organizer");
                organizer.set_param("SCHEDULE-AGENT", agent);
            }
            let change = change(Some(&now), &graph, &wanted, &me()).expect("change");
            assert!(change.fields.is_empty(), "{change:?}");
            let action = "tentativelyAccept";
            assert_eq!(change.answer, Some(Answer { action, notify }));
        }
    }

    #[test]
    fn an_online_meeting_keeps_its_address_and_its_text() {
        let rule = "_".repeat(80);
        let (graph, now) = served(json!({
            "isOnlineMeeting": true,
            "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/1"},
            "body": {"content": format!("Agenda\r\n{rule}\r\nJoin")},
        }));
        let mut wanted = now.clone();
        wanted.set_prop("DESCRIPTION", "New <agenda>\\nTwo");
        let change_notes = change(Some(&now), &graph, &wanted, &me()).expect("change");
        assert!(change_notes.fields.is_empty());
        let html = format!(
            "<html><body><p>Agenda</p><br><div style=\"x\"><span>{rule}</span></div>\
             <a href=\"https://teams.microsoft.com/l/1\">Join</a></body></html>"
        );
        let html = notes_above_meeting(&html, &change_notes.notes.expect("notes")).expect("html");
        assert!(html.starts_with("<html><body><div>New &lt;agenda&gt;<br>\nTwo</div>"));
        assert!(html.contains("<div style=\"x\"><span>___") && html.contains("/l/1"));
        assert!(!html.contains("<p>Agenda"));

        wanted.set_prop("CONFERENCE", "https://meet.example.org/x");
        assert!(matches!(
            change(Some(&now), &graph, &wanted, &me()),
            Err(DavError::Unsupported(_))
        ));
    }

    #[test]
    fn the_same_rule_in_a_zone_next_door_is_no_change() {
        let (graph, now) = served(json!({
            "type": "seriesMaster",
            "recurrence": {
                "pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["friday"],
                            "firstDayOfWeek": "sunday"},
                "range": {"type": "noEnd", "startDate": "2027-06-25", "endDate": "0001-01-01",
                          "recurrenceTimeZone": "W. Europe Standard Time"}},
        }));
        let mut wanted = event(&format!("{TIMES}\nSUMMARY:Jour fixe\nRRULE:FREQ=WEEKLY"));
        let same = change(Some(&now), &graph, &wanted, &me()).expect("change");
        assert!(same.is_empty(), "{same:?}");
        wanted.remove_props("RRULE");
        let once = change(Some(&now), &graph, &wanted, &me()).expect("change");
        assert_eq!(once.fields["recurrence"], Value::Null);
        assert!(once.moves_series);
        wanted.set_prop("RDATE", "20270701T100000Z");
        assert!(change(Some(&now), &graph, &wanted, &me()).is_err());
    }
}
