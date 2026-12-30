//! A Microsoft event as iCalendar text.

use serde::{Deserialize, Deserializer};

use super::recurrence::{Recurrence, nearest_day, to_rule};
use crate::calendar::edit::{https_address, make_time_prop};
use crate::calendar::ics::{
    Component, PRODID, Property, escape_text, mailto_address, serialize_calendar,
};
use crate::calendar::tz::{Wall, Zone, add_days, find_zone, format_utc_ics, parse_wall_iso};
use crate::calendar::vtimezone::define_zones;

/// The UID that Ferripost gave a new event. The service makes up its own and
/// takes no other.
pub(super) const UID_PROPERTY: &str =
    "String {00020329-0000-0000-C000-000000000046} Name ferripost-uid";
/// The address of a video call that is not one of the service's own.
pub(super) const CALL_PROPERTY: &str =
    "String {00020329-0000-0000-C000-000000000046} Name ferripost-call";

fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct GraphEvent {
    pub id: String,
    #[serde(rename = "@odata.etag")]
    pub etag: Option<String>,
    #[serde(rename = "iCalUId")]
    pub ical_uid: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub occurrence_id: Option<String>,
    pub subject: Option<String>,
    pub body: Option<Body>,
    pub start: Option<GraphTime>,
    pub end: Option<GraphTime>,
    pub original_start_time_zone: Option<String>,
    pub original_start: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub is_all_day: bool,
    #[serde(deserialize_with = "or_default")]
    pub is_cancelled: bool,
    pub is_organizer: Option<bool>,
    pub show_as: Option<String>,
    pub sensitivity: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub is_reminder_on: bool,
    pub reminder_minutes_before_start: Option<i64>,
    pub location: Option<Location>,
    pub recurrence: Option<Recurrence>,
    #[serde(deserialize_with = "or_default")]
    pub attendees: Vec<Attendee>,
    pub organizer: Option<Person>,
    pub response_status: Option<Response>,
    pub response_requested: Option<bool>,
    #[serde(deserialize_with = "or_default")]
    pub is_online_meeting: bool,
    pub online_meeting: Option<OnlineMeeting>,
    pub online_meeting_url: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub categories: Vec<String>,
    pub created_date_time: Option<String>,
    pub last_modified_date_time: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub cancelled_occurrences: Vec<String>,
    #[serde(deserialize_with = "or_default")]
    pub exception_occurrences: Vec<GraphEvent>,
    #[serde(deserialize_with = "or_default")]
    pub single_value_extended_properties: Vec<ExtendedProperty>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Body {
    pub content: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct GraphTime {
    pub date_time: String,
    pub time_zone: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Location {
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Person {
    pub email_address: EmailAddress,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct EmailAddress {
    pub name: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Attendee {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub status: Option<Response>,
    pub email_address: EmailAddress,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Response {
    pub response: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OnlineMeeting {
    pub join_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct ExtendedProperty {
    pub id: String,
    pub value: Option<String>,
}

impl EmailAddress {
    pub(super) fn mail(&self) -> Option<String> {
        mailto_address(self.address.as_deref()?)
    }
}

impl GraphTime {
    pub(super) fn utc_ms(&self) -> Option<i64> {
        let wall = parse_time(&self.date_time)?;
        let zone = self.time_zone.as_deref().and_then(find_zone);
        Some(zone.unwrap_or_else(Zone::utc).wall_to_utc_ms(wall))
    }

    fn day(&self) -> Option<Wall> {
        let wall = parse_time(&self.date_time)?;
        let midnight = Wall::date(wall.y, wall.m, wall.d);
        Some(if wall == midnight {
            midnight
        } else {
            nearest_day(self.utc_ms()?)
        })
    }
}

/// `2027-01-28T09:30:00.0000000`, also with a `Z`.
fn parse_time(value: &str) -> Option<Wall> {
    let value = value.strip_suffix('Z').unwrap_or(value);
    parse_wall_iso(value.split('.').next()?)
}

fn stamp(value: Option<&str>) -> Option<String> {
    Some(format_utc_ics(parse_time(value?)?.as_utc_ms()))
}

/// Outlook tells its time zones apart as Windows does.
fn zone_of(name: Option<&str>) -> Option<Zone> {
    find_zone(name.filter(|name| !name.is_empty())?)
}

impl GraphEvent {
    pub(super) fn is_series(&self) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("seriesMaster"))
    }

    /// The user was invited by someone else.
    pub(super) fn is_guest(&self) -> bool {
        self.is_organizer == Some(false)
    }

    pub(super) fn answer(&self) -> &'static str {
        partstat(self.response_status.as_ref())
    }

    pub(super) fn property(&self, id: &str) -> Option<&str> {
        self.single_value_extended_properties
            .iter()
            .find(|property| property.id.eq_ignore_ascii_case(id))
            .and_then(|property| property.value.as_deref())
            .filter(|value| !value.is_empty())
    }

    /// The meeting in Teams or Skype.
    pub(super) fn own_call(&self) -> Option<String> {
        let meeting = self.online_meeting.as_ref();
        meeting
            .and_then(|meeting| meeting.join_url.as_deref())
            .or(self.online_meeting_url.as_deref())
            .and_then(https_address)
    }

    /// Guests know a meeting by the service's own UID, and their answers name
    /// it. Without guests the event keeps the one it had in Ferripost.
    fn uid(&self) -> String {
        let own = self
            .property(UID_PROPERTY)
            .filter(|_| self.attendees.is_empty() && !self.is_guest());
        match (own, self.ical_uid.as_deref()) {
            (Some(uid), _) => uid.to_owned(),
            (None, Some(uid)) if !uid.is_empty() => foreign_uid(uid).unwrap_or(uid.to_owned()),
            _ => self.id.clone(),
        }
    }

    /// The slot of the series this exception belongs to.
    pub(super) fn slot(&self, all_day: bool, start: Wall, zone: &Zone) -> Option<Wall> {
        let day = self.occurrence_id.as_deref().and_then(occurrence_day);
        let original = self.original_start.as_deref().and_then(parse_time);
        if all_day {
            return day.or_else(|| Some(nearest_day(original?.as_utc_ms())));
        }
        original
            .map(|original| zone.utc_to_wall(original.as_utc_ms()))
            .or_else(|| Some(at_time_of(day?, start)))
    }
}

/// The day in `OID.{series}.{YYYY-MM-DD}`.
fn occurrence_day(id: &str) -> Option<Wall> {
    parse_wall_iso(id.rsplit('.').next().filter(|day| day.len() == 10)?)
}

fn at_time_of(day: Wall, start: Wall) -> Wall {
    Wall {
        y: day.y,
        m: day.m,
        d: day.d,
        ..start
    }
}

const FOREIGN: &str = "7643616C2D55696401000000";

/// The service wraps the UID of an invitation from elsewhere into its own
/// kind: hex, with the original behind the mark `vCal-Uid`.
fn foreign_uid(uid: &str) -> Option<String> {
    let upper = uid.to_ascii_uppercase();
    if !upper.starts_with("040000008200E0") || !upper.is_ascii() {
        return None;
    }
    let hex = &upper[upper.find(FOREIGN)? + FOREIGN.len()..];
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
        .collect::<Option<_>>()?;
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim_end_matches('\0');
    (!text.is_empty()).then(|| text.to_owned())
}

/// The UID as the service writes it for an event from elsewhere.
pub(super) fn wrapped_uid(uid: &str) -> String {
    let length = u32::try_from(uid.len() + 13).unwrap_or(u32::MAX);
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02X}")).collect() };
    format!(
        "040000008200E00074C5B7101A82E008{}{}{FOREIGN}{}00",
        "0".repeat(40),
        hex(&length.to_le_bytes()),
        hex(uid.as_bytes())
    )
}

fn partstat(response: Option<&Response>) -> &'static str {
    match response.and_then(|r| r.response.as_deref()) {
        Some("accepted" | "organizer") => "ACCEPTED",
        Some("tentativelyAccepted") => "TENTATIVE",
        Some("declined") => "DECLINED",
        _ => "NEEDS-ACTION",
    }
}

/// What the service adds below the notes of an online meeting starts with a
/// line of underscores.
fn own_notes(text: &str, online: bool) -> String {
    let text = text.replace("\r\n", "\n");
    let mut end = text.len();
    if online {
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let rule = line.trim();
            if rule.len() >= 20 && rule.bytes().all(|b| b == b'_') {
                end = at;
                break;
            }
            at += line.len();
        }
    }
    text[..end].trim_end().to_owned()
}

/// The whole event with its exceptions. `me` is the user's address.
pub(super) fn to_calendar(event: &GraphEvent, me: &str) -> Option<Component> {
    let mut root = Component::new("VCALENDAR");
    root.set_prop("VERSION", "2.0");
    root.set_prop("PRODID", PRODID);
    let uid = event.uid();

    let repeats = event.recurrence.as_ref();
    let zone = repeats
        .and_then(|r| zone_of(r.range.recurrence_time_zone.as_deref()))
        .filter(|zone| zone.id != "UTC")
        .or_else(|| zone_of(event.original_start_time_zone.as_deref()))
        .unwrap_or_else(Zone::utc);
    let mut master = component(event, me, &uid, &zone)?;
    let start = if event.is_all_day {
        event.start.as_ref()?.day()?
    } else {
        zone.utc_to_wall(event.start.as_ref()?.utc_ms()?)
    };
    let slot = |name: &str, wall: Wall| {
        make_time_prop(name, event.is_all_day, wall, Some(zone.id.as_str()))
    };
    if let Some(recurrence) = repeats {
        let rule = to_rule(recurrence, start, (!event.is_all_day).then_some(&zone))?;
        master.add_prop(Property::new("RRULE", &rule));
        for day in event
            .cancelled_occurrences
            .iter()
            .filter_map(|id| occurrence_day(id))
        {
            master.add_prop(slot("EXDATE", at_time_of(day, start)));
        }
    }
    let call = master.prop("CONFERENCE").cloned();
    root.children.push(master);
    for exception in &event.exception_occurrences {
        let Some(at) = exception.slot(event.is_all_day, start, &zone) else {
            continue;
        };
        let mut one = component(exception, me, &uid, &zone)?;
        one.props.insert(1, slot("RECURRENCE-ID", at));
        // The service leaves the extended properties of exceptions out.
        if let Some(call) = call.clone().filter(|_| !one.has_prop("CONFERENCE")) {
            one.add_prop(call);
        }
        root.children.push(one);
    }
    Some(root)
}

pub(super) fn to_ics(event: &GraphEvent, me: &str) -> Option<String> {
    let mut root = to_calendar(event, me)?;
    define_zones(&mut root);
    Some(serialize_calendar(&root))
}

fn component(event: &GraphEvent, me: &str, uid: &str, zone: &Zone) -> Option<Component> {
    let mut out = Component::new("VEVENT");
    out.set_prop("UID", &escape_text(uid));
    let (start, end) = (event.start.as_ref()?, event.end.as_ref()?);
    if event.is_all_day {
        let first = start.day()?;
        let mut after = end.day()?;
        if after.as_utc_ms() <= first.as_utc_ms() {
            after = add_days(first, 1);
        }
        out.add_prop(make_time_prop("DTSTART", true, first, None));
        out.add_prop(make_time_prop("DTEND", true, after, None));
    } else {
        for (name, time) in [("DTSTART", start), ("DTEND", end)] {
            let wall = zone.utc_to_wall(time.utc_ms()?);
            out.add_prop(make_time_prop(name, false, wall, Some(&zone.id)));
        }
    }
    let mut text = |name: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            out.add_prop(Property::new(name, &escape_text(value)));
        }
    };
    text("SUMMARY", event.subject.as_deref());
    let place = event.location.as_ref();
    text("LOCATION", place.and_then(|l| l.display_name.as_deref()));
    let own_call = event.own_call();
    let online = event.is_online_meeting || own_call.is_some();
    let notes = event.body.as_ref().and_then(|body| body.content.as_deref());
    let notes = notes.map(|notes| own_notes(notes, online));
    text("DESCRIPTION", notes.as_deref());

    let call = own_call.or_else(|| event.property(CALL_PROPERTY).and_then(https_address));
    if let Some(call) = call {
        let mut prop = Property::new("CONFERENCE", &call);
        prop.set_param("VALUE", "URI");
        prop.set_param("FEATURE", "VIDEO");
        prop.set_param("LABEL", "Video call");
        out.add_prop(prop);
    }
    if !event.categories.is_empty() {
        let names: Vec<String> = event.categories.iter().map(|c| escape_text(c)).collect();
        out.add_prop(Property::new("CATEGORIES", &names.join(",")));
    }
    for (name, time) in [
        ("CREATED", &event.created_date_time),
        ("LAST-MODIFIED", &event.last_modified_date_time),
        ("DTSTAMP", &event.last_modified_date_time),
    ] {
        if let Some(time) = stamp(time.as_deref()) {
            out.set_prop(name, &time);
        }
    }

    let show_as = event.show_as.as_deref().unwrap_or("busy");
    let status = if event.is_cancelled {
        "CANCELLED"
    } else if show_as == "tentative" && !event.is_guest() {
        "TENTATIVE"
    } else {
        "CONFIRMED"
    };
    out.set_prop("STATUS", status);
    let free = matches!(show_as, "free" | "workingElsewhere");
    out.set_prop("TRANSP", if free { "TRANSPARENT" } else { "OPAQUE" });
    match event.sensitivity.as_deref() {
        Some("private" | "personal") => out.set_prop("CLASS", "PRIVATE"),
        Some("confidential") => out.set_prop("CLASS", "CONFIDENTIAL"),
        _ => {}
    }
    add_people(&mut out, event, me);
    if let Some(minutes) = event
        .reminder_minutes_before_start
        .filter(|minutes| event.is_reminder_on && *minutes >= 0)
    {
        let mut alarm = Component::new("VALARM");
        alarm.set_prop("ACTION", "DISPLAY");
        alarm.set_prop("TRIGGER", &format!("-PT{minutes}M"));
        let title = event.subject.as_deref().filter(|title| !title.is_empty());
        alarm.set_prop("DESCRIPTION", &escape_text(title.unwrap_or("Reminder")));
        out.children.push(alarm);
    }
    Some(out)
}

/// Organizer and guests. An event without others has neither.
fn add_people(out: &mut Component, event: &GraphEvent, me: &str) {
    if event.attendees.is_empty() && !event.is_guest() {
        return;
    }
    let person = |name: &str, address: &str, called: Option<&str>| {
        let mut prop = Property::new(name, &format!("mailto:{address}"));
        if let Some(called) = called.map(str::trim).filter(|called| !called.is_empty()) {
            prop.set_param("CN", called);
        }
        prop
    };
    // The user may have invited people under an alias.
    let organizer = event.organizer.as_ref().map(|o| &o.email_address);
    let address = if event.is_guest() {
        organizer.and_then(EmailAddress::mail)
    } else {
        Some(me.to_owned())
    };
    if let Some(address) = address {
        let called = organizer.and_then(|o| o.name.as_deref());
        out.add_prop(person("ORGANIZER", &address, called));
    }
    let asked = event.response_requested != Some(false);
    let mut listed = false;
    for guest in &event.attendees {
        let Some(address) = guest.email_address.mail() else {
            continue;
        };
        let mine = event.is_guest() && address == me;
        listed |= mine;
        let (role, kind) = match guest.kind.as_deref() {
            Some("optional") => ("OPT-PARTICIPANT", "INDIVIDUAL"),
            Some("resource") => ("NON-PARTICIPANT", "RESOURCE"),
            _ => ("REQ-PARTICIPANT", "INDIVIDUAL"),
        };
        let answer = if mine {
            event.answer()
        } else {
            partstat(guest.status.as_ref())
        };
        let mut prop = person("ATTENDEE", &address, guest.email_address.name.as_deref());
        prop.set_param("CUTYPE", kind);
        prop.set_param("ROLE", role);
        prop.set_param("PARTSTAT", answer);
        if asked {
            prop.set_param("RSVP", "TRUE");
        }
        out.add_prop(prop);
    }
    // Invited through a group or an alias.
    if event.is_guest() && !listed {
        let mut prop = person("ATTENDEE", me, None);
        prop.set_param("CUTYPE", "INDIVIDUAL");
        prop.set_param("ROLE", "REQ-PARTICIPANT");
        prop.set_param("PARTSTAT", event.answer());
        if asked {
            prop.set_param("RSVP", "TRUE");
        }
        out.add_prop(prop);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::calendar::ics::{parse_calendar, read_attendees};

    fn ics(event: serde_json::Value) -> String {
        let event: GraphEvent = serde_json::from_value(event).expect("event");
        let text = to_ics(&event, "me@example.org").expect("calendar");
        parse_calendar(&text).expect("valid");
        text.replace("\r\n ", "").replace("\r\n", "\n")
    }

    fn time(at: &str) -> serde_json::Value {
        json!({"dateTime": format!("{at}.0000000"), "timeZone": "UTC"})
    }

    #[test]
    fn a_plain_event_keeps_the_zone_it_was_made_in() {
        let text = ics(json!({
            "id": "A1", "iCalUId": "0400AB", "subject": "Lunch; with, all",
            "body": {"contentType": "text", "content": "Line 1\r\nLine 2\r\n"},
            "start": time("2027-06-25T10:00:00"), "end": time("2027-06-25T11:00:00"),
            "originalStartTimeZone": "W. Europe Standard Time",
            "isOrganizer": true, "showAs": "free", "sensitivity": "private",
            "isReminderOn": true, "reminderMinutesBeforeStart": 15,
            "location": {"displayName": "Room 4"}, "categories": ["Red", "a,b"],
            "attendees": [], "recurrence": null, "cancelledOccurrences": null,
            "organizer": {"emailAddress": {"name": "Me", "address": "me@example.org"}},
            "lastModifiedDateTime": "2027-01-01T08:00:00.123Z",
        }));
        for line in [
            "UID:0400AB",
            "DTSTART;TZID=Europe/Berlin:20270625T120000",
            "DTEND;TZID=Europe/Berlin:20270625T130000",
            "SUMMARY:Lunch\\; with\\, all",
            "DESCRIPTION:Line 1\\nLine 2",
            "LOCATION:Room 4",
            "CATEGORIES:Red,a\\,b",
            "TRANSP:TRANSPARENT",
            "CLASS:PRIVATE",
            "TRIGGER:-PT15M",
            "DTSTAMP:20270101T080000Z",
            "BEGIN:VTIMEZONE",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
        }
        assert!(!text.contains("ORGANIZER"), "an event for oneself");
    }

    #[test]
    fn the_uid_ferripost_gave_stays_until_someone_is_invited() {
        let mut event = json!({
            "id": "A1", "iCalUId": "THEIRS", "isOrganizer": true,
            "start": time("2027-06-25T10:00:00"), "end": time("2027-06-25T11:00:00"),
            "singleValueExtendedProperties": [
                {"id": UID_PROPERTY, "value": "mine@ferripost"},
                {"id": CALL_PROPERTY, "value": "https://meet.example.org/x"},
            ],
        });
        let text = ics(event.clone());
        assert!(text.contains("\nUID:mine@ferripost\n"), "{text}");
        assert!(text.contains("CONFERENCE;") && text.contains(":https://meet.example.org/x\n"));
        event["attendees"] = json!([{"emailAddress": {"address": "Ann@Example.org"}}]);
        let text = ics(event);
        assert!(text.contains("\nUID:THEIRS\n"), "{text}");
        assert!(text.contains("ORGANIZER:mailto:me@example.org"));
        assert!(text.contains(":mailto:ann@example.org"));
    }

    #[test]
    fn uids_from_elsewhere_are_unwrapped() {
        let wrapped = wrapped_uid("abc-1@nextcloud.example");
        assert_eq!(
            foreign_uid(&wrapped).as_deref(),
            Some("abc-1@nextcloud.example")
        );
        assert_eq!(foreign_uid("040000008200E00074C5B7101A82E008AA"), None);
        assert_eq!(foreign_uid("abc-1@nextcloud.example"), None);
    }

    #[test]
    fn whole_days_stay_on_their_date() {
        for (start, end) in [
            ("2027-06-25T00:00:00", "2027-06-26T00:00:00"),
            // Midnight in Berlin
            ("2027-06-24T22:00:00", "2027-06-25T22:00:00"),
            // Midnight in New York
            ("2027-06-25T04:00:00", "2027-06-26T04:00:00"),
        ] {
            let text = ics(json!({
                "id": "A1", "isAllDay": true, "start": time(start), "end": time(end),
            }));
            assert!(text.contains("DTSTART;VALUE=DATE:20270625\n"), "{text}");
            assert!(text.contains("DTEND;VALUE=DATE:20270626\n"), "{text}");
        }
    }

    #[test]
    fn an_invitation_shows_my_answer_even_through_a_group() {
        let text = ics(json!({
            "id": "A1", "iCalUId": "U", "isOrganizer": false, "showAs": "tentative",
            "start": time("2027-06-25T10:00:00"), "end": time("2027-06-25T11:00:00"),
            "organizer": {"emailAddress": {"name": "Boss", "address": "boss@example.org"}},
            "responseStatus": {"response": "tentativelyAccepted"},
            "attendees": [
                {"type": "optional", "status": {"response": "declined"},
                 "emailAddress": {"name": "All", "address": "all@example.org"}},
                {"type": "resource", "emailAddress": {"address": "/o=Org/cn=room"}},
            ],
        }));
        let root = parse_calendar(&text).expect("calendar");
        let event = root.children_named("VEVENT").next().expect("event");
        let guests = read_attendees(event);
        assert_eq!(guests.len(), 2, "{text}");
        assert_eq!(guests[0].partstat, "DECLINED");
        assert_eq!(guests[0].role, "OPT-PARTICIPANT");
        assert_eq!(guests[1].email, "me@example.org");
        assert_eq!(guests[1].partstat, "TENTATIVE");
        assert!(text.contains("ORGANIZER;CN=Boss:mailto:boss@example.org"));
        assert!(text.contains("STATUS:CONFIRMED"), "my own reservation");
    }

    #[test]
    fn notes_of_an_online_meeting_come_without_the_text_of_the_service() {
        let rule = "_".repeat(60);
        let mut event = json!({
            "id": "A1", "start": time("2027-06-25T10:00:00"), "end": time("2027-06-25T11:00:00"),
            "isOnlineMeeting": true,
            "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/1"},
            "body": {"content": format!("Agenda\r\n\r\n{rule}\r\nJoin the meeting\r\n{rule}\r\n")},
        });
        let text = ics(event.clone());
        assert!(text.contains("\nDESCRIPTION:Agenda\n"), "{text}");
        assert!(text.contains(":https://teams.microsoft.com/l/meetup-join/1\n"));
        event["isOnlineMeeting"] = json!(false);
        event["onlineMeeting"] = json!(null);
        assert!(ics(event).contains("Join the meeting"));
    }

    #[test]
    fn a_series_with_a_moved_and_a_deleted_meeting() {
        let text = ics(json!({
            "id": "M", "type": "seriesMaster", "iCalUId": "S", "subject": "Weekly",
            "start": time("2027-03-18T08:00:00"), "end": time("2027-03-18T09:00:00"),
            "originalStartTimeZone": "Pacific Standard Time",
            "recurrence": {
                "pattern": {"type": "weekly", "interval": 1, "month": 0, "dayOfMonth": 0,
                            "daysOfWeek": ["thursday"], "firstDayOfWeek": "sunday", "index": "first"},
                "range": {"type": "endDate", "startDate": "2027-03-18", "endDate": "2027-05-06",
                          "recurrenceTimeZone": "W. Europe Standard Time", "numberOfOccurrences": 0}},
            // After the change to summer time
            "cancelledOccurrences": ["OID.M.2027-04-08"],
            "exceptionOccurrences": [{
                "id": "X", "type": "exception", "subject": "Weekly, later",
                "originalStart": "2027-04-01T07:00:00Z",
                "start": time("2027-04-01T12:00:00"), "end": time("2027-04-01T13:00:00"),
                "originalStartTimeZone": "Pacific Standard Time"}],
        }));
        for line in [
            "DTSTART;TZID=Europe/Berlin:20270318T090000",
            "RRULE:FREQ=WEEKLY;BYDAY=TH;UNTIL=20270506T070000Z",
            "EXDATE;TZID=Europe/Berlin:20270408T090000",
            "RECURRENCE-ID;TZID=Europe/Berlin:20270401T090000",
            "DTSTART;TZID=Europe/Berlin:20270401T140000",
            "SUMMARY:Weekly\\, later",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
        }
        assert_eq!(text.matches("UID:S\n").count(), 2);
    }
}
