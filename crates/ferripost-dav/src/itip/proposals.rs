//! A guest's proposal for another time (RFC 5546 COUNTER, DECLINECOUNTER).
//! Nothing here changes anything: a proposal is only ever acted on by a
//! click.
//!
//! A COUNTER counts only when the mail comes from the guest who proposes,
//! that guest is invited to an event the user organizes, and it is about the
//! event's current version (same SEQUENCE).

use std::collections::HashSet;

use rusqlite::{Connection, params};

use super::{
    attendee_addresses, comment_of, component_recurrence_id, organizer_of, pick_component,
};
use crate::calendar::ics::{
    CalendarAttendee, event_times, parse_calendar, recurrence_id_to_utc_ms,
};
use crate::calendar::recurrence::{ExpandOptions, Occurrence, expand_resource};
use crate::calendar::repo::CalObjectRow;
use crate::calendar::tz::DAY_MS;

/// An open proposal, for the event editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestProposal {
    pub email: String,
    pub start_utc: i64,
    pub end_utc: i64,
    pub comment: Option<String>,
    pub message_id: i64,
    pub thread_key: Option<String>,
}

/// The first guest of a stored invitation: who answers or proposes.
pub(super) fn first_attendee(json: &str) -> Option<CalendarAttendee> {
    serde_json::from_str::<Vec<CalendarAttendee>>(json)
        .ok()?
        .into_iter()
        .next()
}

/// The meeting of the stored series with this RECURRENCE-ID, if the series
/// (still) has it. A meeting moved to another day is found where it is now.
pub fn occurrence_of(ics: &str, recurrence_id: &str) -> Option<Occurrence> {
    let at = recurrence_id_to_utc_ms(recurrence_id)?;
    let root = parse_calendar(ics).ok()?;
    let moved_to = root
        .children_named("VEVENT")
        .find(|event| component_recurrence_id(event).as_deref() == Some(recurrence_id))
        .and_then(|event| event_times(event, None))
        .map_or(at, |times| times.start.utc_ms);
    let options = ExpandOptions {
        window_start: at.min(moved_to) - 2 * DAY_MS,
        window_end: at.max(moved_to) + 3 * DAY_MS,
        ..ExpandOptions::default()
    };
    expand_resource(&root, &options)
        .into_iter()
        .find(|occurrence| occurrence.recurrence_id.as_deref() == Some(recurrence_id))
}

/// Everyone invited to the event except its organizer.
pub fn guests_of(event: &CalObjectRow) -> HashSet<String> {
    let mut guests = attendee_addresses(&event.ics);
    if let Some(organizer) = organizer_of(&event.ics) {
        guests.remove(&organizer);
    }
    guests
}

/// Whether a COUNTER may be acted on: from the proposing guest, for an event
/// the user organizes.
pub fn counter_trusted(
    proposer: &str,
    event: &CalObjectRow,
    sender: Option<&str>,
    mine: &HashSet<String>,
) -> bool {
    sender.is_some_and(|sender| sender.trim().eq_ignore_ascii_case(proposer))
        && organizer_of(&event.ics).is_some_and(|organizer| mine.contains(&organizer))
        && guests_of(event).contains(&proposer.to_ascii_lowercase())
}

/// The revision (SEQUENCE) a proposal is measured against: that of the
/// meeting's own exception when it has one (the organizer may have changed
/// that meeting since), otherwise that of the event.
pub fn revision_of(event: &CalObjectRow, recurrence_id: Option<&str>) -> i64 {
    let own = recurrence_id.and_then(|rid| {
        let root = parse_calendar(&event.ics).ok()?;
        root.children_named("VEVENT")
            .find(|c| component_recurrence_id(c).as_deref() == Some(rid))
            .map(|c| {
                c.prop_value("SEQUENCE")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0)
            })
    });
    own.unwrap_or(event.sequence)
}

/// Whether a COUNTER names what it would move: one meeting that exists in the
/// stored event, or an event that is not a series. A COUNTER without
/// RECURRENCE-ID for a series would move the whole series; it is never
/// applied.
pub fn counter_scope_ok(event: &CalObjectRow, recurrence_id: Option<&str>) -> bool {
    match recurrence_id {
        Some(rid) => occurrence_of(&event.ics, rid).is_some(),
        None => parse_calendar(&event.ics).is_ok_and(|root| {
            pick_component(&root, None)
                .is_some_and(|event| !event.has_prop("RRULE") && !event.has_prop("RDATE"))
        }),
    }
}

/// Open proposals for an event the user organizes, newest per guest.
pub fn open_proposals(
    db: &Connection,
    event: &CalObjectRow,
    mine: &HashSet<String>,
) -> rusqlite::Result<Vec<GuestProposal>> {
    struct Row {
        attendees: String,
        sequence: i64,
        recurrence_id: Option<String>,
        sender: Option<String>,
        ics: String,
        proposal: GuestProposal,
    }
    let mut stmt = db.prepare(
        "SELECT i.attendees_json, i.sequence, i.recurrence_id, m.from_addr, i.ics,
                i.start_utc, i.end_utc, i.message_id, m.thread_key
         FROM invitations i JOIN messages m ON m.id = i.message_id
         WHERE i.uid = ?1 AND i.method = 'COUNTER'
           AND i.state NOT IN ('counter-accepted', 'counter-kept')
           AND i.start_utc IS NOT NULL AND i.end_utc IS NOT NULL
         ORDER BY i.created_at, i.id",
    )?;
    let rows = stmt.query_map(params![event.uid], |row| {
        Ok(Row {
            attendees: row.get(0)?,
            sequence: row.get(1)?,
            recurrence_id: row.get(2)?,
            sender: row.get(3)?,
            ics: row.get(4)?,
            proposal: GuestProposal {
                email: String::new(),
                start_utc: row.get(5)?,
                end_utc: row.get(6)?,
                comment: None,
                message_id: row.get(7)?,
                thread_key: row.get(8)?,
            },
        })
    })?;
    let mut out: Vec<GuestProposal> = Vec::new();
    for row in rows {
        let row = row?;
        let Some(proposer) = first_attendee(&row.attendees) else {
            continue;
        };
        if row.sequence != revision_of(event, row.recurrence_id.as_deref())
            || !counter_trusted(&proposer.email, event, row.sender.as_deref(), mine)
        {
            continue;
        }
        let proposal = GuestProposal {
            email: proposer.email.to_ascii_lowercase(),
            comment: comment_of(&row.ics),
            ..row.proposal
        };
        out.retain(|known| known.email != proposal.email);
        out.push(proposal);
    }
    Ok(out)
}
