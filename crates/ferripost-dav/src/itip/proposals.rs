//! A guest's proposal for another time (RFC 5546 COUNTER, DECLINECOUNTER).
//! Nothing here changes anything: a proposal is only ever acted on by a
//! click.
//!
//! A COUNTER counts only when the mail verifiably comes from the guest who
//! proposes, that guest is invited to an event the user organizes, and it is
//! about the event's current version (same SEQUENCE).

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    CounterProposal, CounterStatus, EventTime, ItipMethod, KeptInvitation, MailSender, MyProposal,
    StoredInvitation, attendee_addresses, comment_of, component_recurrence_id, occurrence_of,
    organizer_of, pick_component,
};
use crate::calendar::ics::{CalendarAttendee, event_times, parse_calendar};
use crate::calendar::repo::CalObjectRow;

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

/// Everyone invited to the event except its organizer.
pub fn guests_of(event: &CalObjectRow) -> HashSet<String> {
    let mut guests = attendee_addresses(&event.ics);
    if let Some(organizer) = organizer_of(&event.ics) {
        guests.remove(&organizer);
    }
    guests
}

/// Whether a COUNTER says it comes from the proposing guest of an event the
/// user organizes. It may only be acted on when the sender is verified too.
pub fn counter_fits(
    proposer: &str,
    event: &CalObjectRow,
    sender: &MailSender,
    mine: &HashSet<String>,
) -> bool {
    sender.claims(proposer)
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

/// Open proposals for an event the user organizes, newest per guest. Those
/// from unverified senders are left out, or a forged one would hide the real.
pub fn open_proposals(
    db: &Connection,
    event: &CalObjectRow,
    mine: &HashSet<String>,
) -> ferripost_db::Result<Vec<GuestProposal>> {
    struct Row {
        attendees: String,
        sequence: i64,
        recurrence_id: Option<String>,
        ics: String,
        proposal: GuestProposal,
    }
    let mut stmt = db.prepare(
        "SELECT i.attendees_json, i.sequence, i.recurrence_id, i.ics,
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
            ics: row.get(3)?,
            proposal: GuestProposal {
                email: String::new(),
                start_utc: row.get(4)?,
                end_utc: row.get(5)?,
                comment: None,
                message_id: row.get(6)?,
                thread_key: row.get(7)?,
            },
        })
    })?;
    let mut out: Vec<GuestProposal> = Vec::new();
    for row in rows {
        let row = row?;
        let Some(proposer) = first_attendee(&row.attendees) else {
            continue;
        };
        if row.sequence != revision_of(event, row.recurrence_id.as_deref()) {
            continue;
        }
        let sender = MailSender::of(db, row.proposal.message_id)?;
        if !sender.verified || !counter_fits(&proposer.email, event, &sender, mine) {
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

/// The time of the stored event, or of one meeting of the series.
pub(super) fn event_time_of(
    event: &CalObjectRow,
    recurrence_id: Option<&str>,
) -> Option<EventTime> {
    if let Some(rid) = recurrence_id {
        return occurrence_of(&event.ics, rid).map(|meeting| EventTime {
            start_utc: meeting.start_utc,
            end_utc: meeting.end_utc,
            all_day: meeting.all_day,
        });
    }
    let root = parse_calendar(&event.ics).ok()?;
    let times = event_times(pick_component(&root, None)?, None)?;
    Some(EventTime {
        start_utc: times.start.utc_ms,
        end_utc: times.end_utc,
        all_day: times.start.all_day,
    })
}

/// The COUNTER card: who proposes what, and where it stands.
pub(super) fn counter_of(
    proposal: &StoredInvitation,
    event: Option<&CalObjectRow>,
    sender: &MailSender,
    mine: &HashSet<String>,
) -> Option<CounterProposal> {
    if proposal.method != Some(ItipMethod::Counter) {
        return None;
    }
    let proposer = proposal.attendees.first()?;
    let rid = proposal.recurrence_id.as_deref();
    let fitting = event.filter(|event| counter_fits(&proposer.email, event, sender, mine));
    let status = match (fitting, proposal.state.as_str()) {
        (None, _) => CounterStatus::Untrusted,
        (_, "counter-accepted") => CounterStatus::Accepted,
        (_, "counter-kept") => CounterStatus::Kept,
        _ if !sender.verified => CounterStatus::Unverified,
        (Some(event), _) if revision_of(event, rid) != proposal.sequence => CounterStatus::Outdated,
        (Some(event), _) if !counter_scope_ok(event, rid) => CounterStatus::Series,
        _ => CounterStatus::Open,
    };
    Some(CounterProposal {
        status,
        proposer_email: proposer.email.to_ascii_lowercase(),
        proposer_name: proposer.name.clone(),
        comment: comment_of(&proposal.ics),
        current: fitting.and_then(|event| event_time_of(event, rid)),
        guest_count: fitting.map_or(0, |event| guests_of(event).len()),
        decided_at: proposal
            .responded_at
            .filter(|_| matches!(status, CounterStatus::Accepted | CounterStatus::Kept)),
    })
}

/// What is kept of a proposal the user sent (`cal_invite_state.proposal`).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SentProposal {
    start_utc: i64,
    end_utc: i64,
    at: i64,
    #[serde(default)]
    comment: Option<String>,
}

fn sent_proposal(json: Option<&str>) -> Option<MyProposal> {
    let sent: SentProposal = serde_json::from_str(json?).ok()?;
    Some(MyProposal {
        start_utc: sent.start_utc,
        end_utc: sent.end_utc,
        at: sent.at,
        comment: sent.comment,
    })
}

pub(super) fn record_sent_proposal(
    db: &Connection,
    invitation_id: i64,
    proposal: &MyProposal,
) -> rusqlite::Result<()> {
    let json = serde_json::json!(SentProposal {
        start_utc: proposal.start_utc,
        end_utc: proposal.end_utc,
        at: proposal.at,
        comment: proposal.comment.clone(),
    });
    db.execute(
        "INSERT INTO cal_invite_state (invitation_id, proposal) VALUES (?1, ?2)
         ON CONFLICT(invitation_id) DO UPDATE SET proposal = excluded.proposal",
        params![invitation_id, json.to_string()],
    )?;
    Ok(())
}

/// The time the user proposed, while it is open: the invitation is current
/// and its organizer has not written since that the time stays.
pub(super) fn my_proposal(
    db: &Connection,
    invitation: &StoredInvitation,
    outdated: bool,
) -> ferripost_db::Result<Option<MyProposal>> {
    if invitation.method != Some(ItipMethod::Request) || outdated {
        return Ok(None);
    }
    let json: Option<String> = db
        .query_row(
            "SELECT proposal FROM cal_invite_state WHERE invitation_id = ?1",
            [invitation.id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(sent) = sent_proposal(json.as_deref()) else {
        return Ok(None);
    };
    let answers: Vec<i64> = db
        .prepare(
            "SELECT message_id FROM invitations
             WHERE uid = ?1 AND recurrence_id IS ?2 AND method = 'DECLINECOUNTER'
               AND sequence >= ?3 AND created_at >= ?4",
        )?
        .query_map(
            params![
                invitation.uid,
                invitation.recurrence_id,
                invitation.sequence,
                sent.at
            ],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    let organizer = invitation.organizer.as_deref().unwrap_or_default();
    for answer in answers {
        if MailSender::of(db, answer)?.is(organizer) {
            return Ok(None);
        }
    }
    Ok(Some(sent))
}

/// Whether the user can propose another time: an event of hours, one event or
/// one meeting (never a whole series), and answered by mail; a calendar
/// server that answers would not carry a proposal.
pub(super) fn can_propose(
    invitation: &StoredInvitation,
    outdated: bool,
    server_handles_reply: bool,
    organizer_is_me: bool,
) -> bool {
    invitation.method == Some(ItipMethod::Request)
        && !outdated
        && !server_handles_reply
        && !organizer_is_me
        && invitation.organizer.is_some()
        && !invitation.all_day
        && invitation.start_utc.is_some()
        && (invitation.rrule.is_none() || invitation.recurrence_id.is_some())
}

/// The latest invitation for the same event or meeting.
fn latest_request(
    db: &Connection,
    answer: &StoredInvitation,
) -> rusqlite::Result<Option<StoredInvitation>> {
    db.query_row(
        "SELECT * FROM invitations
         WHERE uid = ?1 AND recurrence_id IS ?2 AND method = 'REQUEST'
         ORDER BY sequence DESC, dtstamp DESC, id DESC LIMIT 1",
        params![answer.uid, answer.recurrence_id],
        StoredInvitation::from_row,
    )
    .optional()
}

/// The DECLINECOUNTER card: the organizer keeps the time, and which
/// invitation to answer. It counts only when it verifiably comes from the organizer of
/// the event in the calendar; without that event (declined until the
/// organizer decides), of the invitation the user proposed a time for.
pub(super) fn kept_of(
    db: &Connection,
    answer: &StoredInvitation,
    event: Option<&CalObjectRow>,
    sender: &MailSender,
) -> rusqlite::Result<Option<KeptInvitation>> {
    if answer.method != Some(ItipMethod::DeclineCounter) {
        return Ok(None);
    }
    let latest = latest_request(db, answer)?;
    let organizer = match (event, &latest) {
        (Some(event), _) => organizer_of(&event.ics),
        (None, Some(latest)) => {
            let proposed: Option<String> = db
                .query_row(
                    "SELECT proposal FROM cal_invite_state WHERE invitation_id = ?1",
                    [latest.id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            sent_proposal(proposed.as_deref())
                .and(latest.organizer.as_deref())
                .map(str::to_ascii_lowercase)
        }
        (None, None) => None,
    };
    let trusted = organizer.as_deref().is_some_and(|organizer| {
        sender.is(organizer)
            && answer
                .organizer
                .as_deref()
                .is_some_and(|named| named.eq_ignore_ascii_case(organizer))
    });
    Ok(Some(KeptInvitation {
        trusted,
        comment: comment_of(&answer.ics),
        invitation_id: latest.as_ref().filter(|_| trusted).map(|latest| latest.id),
        my_partstat: latest.and_then(|latest| latest.responded_partstat),
    }))
}

/// A DECLINECOUNTER need not carry title or time, and a COUNTER need not
/// carry a title: they are shown with those of the latest invitation.
pub(super) fn with_event_details(
    db: &Connection,
    mut answer: StoredInvitation,
) -> rusqlite::Result<StoredInvitation> {
    let needs_time = match answer.method {
        Some(ItipMethod::DeclineCounter) => answer.start_utc.is_none(),
        Some(ItipMethod::Counter) => false,
        _ => return Ok(answer),
    };
    if answer.summary.is_some() && !needs_time {
        return Ok(answer);
    }
    let Some(base) = latest_request(db, &answer)? else {
        return Ok(answer);
    };
    answer.summary = answer.summary.or(base.summary);
    answer.location = answer.location.or(base.location);
    if needs_time {
        answer.start_utc = base.start_utc;
        answer.end_utc = base.end_utc;
        answer.all_day = base.all_day;
        answer.start_day = base.start_day;
        answer.end_day = base.end_day;
        answer.tzid = base.tzid;
    }
    Ok(answer)
}
