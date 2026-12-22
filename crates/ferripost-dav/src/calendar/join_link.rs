//! The address behind "Join": the meeting link of an event, when it is on a
//! known meeting service or one of the user's own rooms. An address that is
//! only marked as the meeting, on an unknown host, is shown as text elsewhere
//! and never opened from a button.

use ferripost_core::{
    ConferenceFields, ConferenceLink, VENDOR_CONFERENCE_PROPS, extract_conference_link,
    own_meeting_hosts,
};
use rusqlite::{Connection, OptionalExtension};

use super::ics::{Component, parse_calendar, unescape_text};
use crate::itip::pick_component;

/// The places a component can carry a meeting address.
pub fn conference_fields(comp: &Component) -> ConferenceFields {
    let values = |name: &str| -> Vec<String> {
        comp.props_named(name)
            .map(|p| unescape_text(&p.value))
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

/// The hosts of the user's Jitsi server and personal rooms.
pub fn own_hosts(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let setting = |key: &str| {
        db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
    };
    Ok(own_meeting_hosts(
        setting("meetings.jitsiServer")?.as_deref(),
        setting("meetings.rooms")?.as_deref(),
    ))
}

/// The meeting of an event, or of one occurrence of it.
pub fn conference_link(
    ics: &str,
    recurrence_id: Option<&str>,
    own_hosts: &[String],
) -> Option<ConferenceLink> {
    let root = parse_calendar(ics).ok()?;
    let event = pick_component(&root, recurrence_id)?;
    extract_conference_link(&conference_fields(event), own_hosts)
}

/// The address that "Join" opens.
pub fn join_link(ics: &str, recurrence_id: Option<&str>, own_hosts: &[String]) -> Option<String> {
    let link = conference_link(ics, recurrence_id, own_hosts)?;
    link.provider.is_some().then_some(link.url)
}

/// The address that "Join" opens for a stored event.
pub fn stored_join_link(
    db: &Connection,
    object_id: i64,
    recurrence_id: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    let ics = db
        .query_row(
            "SELECT ics FROM cal_objects WHERE id = ?1 AND pending_op IS NOT 'delete'",
            [object_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let hosts = own_hosts(db)?;
    Ok(ics.and_then(|ics| join_link(&ics, recurrence_id, &hosts)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(lines: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a@b\r\n\
             DTSTART:20270625T100000Z\r\n{lines}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    #[test]
    fn only_known_meeting_services_get_a_button() {
        let own = ["meet.example.org".to_owned()];
        for (lines, expected) in [
            (
                "LOCATION:Room 4\\, https://zoom.us/j/12",
                Some("https://zoom.us/j/12"),
            ),
            (
                "DESCRIPTION:Video: https://meet.example.org/team.",
                Some("https://meet.example.org/team"),
            ),
            ("DESCRIPTION:Agenda: https://wiki.example.net/plan", None),
            ("CONFERENCE:https://unknown.example.net/join", None),
            ("CONFERENCE:http://zoom.us/j/12", None),
        ] {
            assert_eq!(
                join_link(&event(lines), None, &own).as_deref(),
                expected,
                "{lines}"
            );
        }
    }

    #[test]
    fn a_moved_occurrence_has_its_own_address() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:a\r\n\
                   DTSTART:20270625T100000Z\r\nRRULE:FREQ=DAILY\r\nURL:https://zoom.us/j/1\r\n\
                   END:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID:20270626T100000Z\r\n\
                   DTSTART:20270626T120000Z\r\nURL:https://zoom.us/j/2\r\n\
                   END:VEVENT\r\nEND:VCALENDAR\r\n";
        let link = |rid| join_link(ics, rid, &[]);
        assert_eq!(
            link(Some("20270626T100000Z")).as_deref(),
            Some("https://zoom.us/j/2")
        );
        assert_eq!(
            link(Some("20270627T100000Z")).as_deref(),
            Some("https://zoom.us/j/1")
        );
    }
}
