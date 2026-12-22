//! Organizer tools backend: scheduling info aggregation, incoming answer/proposal
//! lookup, and safe CANCEL invitation removal.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::proposals::first_attendee;
use super::scheduling::has_waiting_mail;
use super::{
    GuestDelivery, GuestProposal, comment_of, list_delivery, my_addresses, open_proposals,
    organizer_of, own_address_of,
};
use crate::calendar::edit::{DeleteResult, EditScope, delete_from_ics};
use crate::calendar::repo::{self, CalAccountRow, CalObjectRow, RepoError};

/// What a guest answered with, from their last answer to the current version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestAnswer {
    pub email: String,
    pub comment: Option<String>,
    pub received_at: Option<i64>,
}

/// The invitation an event came from, for the answer buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInvitationLink {
    pub invitation_id: i64,
    pub partstat: Option<String>,
}

/// Who am I for this event, and what is known about its guests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSchedulingInfo {
    pub account_id: i64,
    /// The calendar server sends the invitations, not Ferripost.
    pub server_sends: bool,
    pub server_host: Option<String>,
    /// Address of new events' organizer.
    pub own_address: Option<String>,
    pub my_addresses: HashSet<String>,
    /// New event, no organizer, or the organizer is me.
    pub organizer_is_me: bool,
    /// Invitations wait for the calendar to sync before they go out.
    pub send_waiting: bool,
    pub delivery: Vec<GuestDelivery>,
    pub answers: Vec<GuestAnswer>,
    pub proposals: Vec<GuestProposal>,
    pub invitation: Option<EventInvitationLink>,
}

/// Whether the CalDAV server sends scheduling messages for `account`.
pub fn server_sends_invitations(account: &CalAccountRow) -> bool {
    account.auto_schedule && account.itip_sender.as_deref() != Some("ferripost")
}

/// Loads the scheduling context for a calendar and optional existing object.
pub fn load_scheduling_info(
    db: &Connection,
    calendar_id: i64,
    object_id: Option<i64>,
) -> Result<Option<EventSchedulingInfo>, RepoError> {
    let Some(calendar) = repo::get_calendar(db, calendar_id)? else {
        return Ok(None);
    };
    let Some(account) = repo::get_cal_account(db, calendar.account_id)? else {
        return Ok(None);
    };
    let mut info = EventSchedulingInfo {
        account_id: account.id,
        server_sends: server_sends_invitations(&account),
        server_host: url::Url::parse(&account.server_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned)),
        own_address: own_address_of(db, &account)?,
        my_addresses: my_addresses(db)?,
        organizer_is_me: true,
        send_waiting: false,
        delivery: Vec::new(),
        answers: Vec::new(),
        proposals: Vec::new(),
        invitation: None,
    };
    let event = match object_id {
        Some(id) => repo::get_object(db, id)?,
        None => None,
    };
    let Some(event) = event else {
        return Ok(Some(info));
    };
    info.organizer_is_me =
        organizer_of(&event.ics).is_none_or(|organizer| info.my_addresses.contains(&organizer));
    if info.organizer_is_me {
        // Replies we sent as a guest are not part of what the organizer sees.
        info.delivery = list_delivery(db, &event.uid)?;
        info.delivery.retain(|row| row.method != "REPLY");
        info.answers = guest_answers(db, &event)?;
        info.proposals = open_proposals(db, &event, &info.my_addresses)?;
        info.send_waiting = has_waiting_mail(db, account.id, &event.uid)?;
    } else {
        info.invitation = db
            .query_row(
                "SELECT id, coalesce(responded_partstat, my_partstat) FROM invitations
                 WHERE uid = ?1 AND method = 'REQUEST' ORDER BY created_at DESC, id DESC LIMIT 1",
                [&event.uid],
                |row| {
                    Ok(EventInvitationLink {
                        invitation_id: row.get(0)?,
                        partstat: row.get(1)?,
                    })
                },
            )
            .optional()?;
    }
    Ok(Some(info))
}

/// Time and comment of each guest's last applied answer for the event's
/// current version (an answer to an older time says nothing about the current
/// one). Answers for single meetings of a series are left out.
fn guest_answers(db: &Connection, event: &CalObjectRow) -> rusqlite::Result<Vec<GuestAnswer>> {
    let mut stmt = db.prepare(
        "SELECT i.attendees_json, i.ics, m.date FROM invitations i
         JOIN messages m ON m.id = i.message_id
         WHERE i.uid = ?1 AND i.method = 'REPLY' AND i.state = 'reply-applied'
           AND i.recurrence_id IS NULL AND i.sequence >= ?2
         ORDER BY m.date, i.id",
    )?;
    let rows = stmt.query_map(params![event.uid, event.sequence], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get(2)?,
        ))
    })?;
    let mut out: Vec<GuestAnswer> = Vec::new();
    for row in rows {
        let (attendees, ics, received_at) = row?;
        let Some(guest) = first_attendee(&attendees) else {
            continue;
        };
        let answer = GuestAnswer {
            email: guest.email.to_ascii_lowercase(),
            comment: comment_of(&ics),
            received_at,
        };
        out.retain(|known| known.email != answer.email);
        out.push(answer);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveCancelledOutcome {
    Removed,
    AlreadyGone,
    OrganizerMismatch,
    InvalidMethod,
}

/// Safely removes the local calendar event referenced by a `CANCEL` invitation.
///
/// Security invariant: verifies that the cancellation's organizer matches the
/// stored event's `ORGANIZER` before deleting or modifying the local copy.
pub fn remove_cancelled_event(
    db: &Connection,
    invitation_id: i64,
    now_ms: i64,
) -> Result<RemoveCancelledOutcome, RepoError> {
    let row = db
        .query_row(
            "SELECT uid, method, organizer, recurrence_id FROM invitations WHERE id = ?1",
            [invitation_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((uid, method, cancel_org, recurrence_id)) = row else {
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    if !method.eq_ignore_ascii_case("CANCEL") {
        return Ok(RemoveCancelledOutcome::InvalidMethod);
    }
    let Some(obj) = repo::find_object_by_uid_any_calendar(db, &uid)? else {
        db.execute(
            "UPDATE invitations SET state = 'removed' WHERE uid = ?1 AND method = 'CANCEL'",
            [&uid],
        )?;
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    let stored_org = organizer_of(&obj.ics);
    let cancel_norm = cancel_org.as_deref().map(|s| s.trim().to_ascii_lowercase());
    if stored_org.is_some() && stored_org != cancel_norm {
        return Ok(RemoveCancelledOutcome::OrganizerMismatch);
    }
    let Some(cal) = repo::get_calendar(db, obj.calendar_id)? else {
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    let scope = if recurrence_id.is_some() && obj.has_rrule {
        EditScope::This
    } else {
        EditScope::All
    };
    let deleted = delete_from_ics(&obj.ics, scope, recurrence_id.as_deref(), now_ms, true)
        .map_err(|_| RepoError::ObjectNotFound)?;
    match deleted {
        DeleteResult::Delete => {
            repo::enqueue_delete(db, &obj, &cal, now_ms)?;
        }
        DeleteResult::Update(updated_ics) => {
            repo::enqueue_update(db, &obj, &cal, &updated_ics, now_ms)?;
        }
    }
    db.execute(
        "UPDATE invitations SET state = 'removed' WHERE uid = ?1 AND method = 'CANCEL'",
        [&uid],
    )?;
    Ok(RemoveCancelledOutcome::Removed)
}
