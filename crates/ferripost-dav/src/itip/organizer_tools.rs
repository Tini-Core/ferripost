//! Organizer tools backend: scheduling info aggregation, incoming answer/proposal
//! lookup, and safe CANCEL invitation removal.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::mailer::{SchedulingError, refuse};
use super::proposals::first_attendee;
use super::respond::leave_event;
use super::scheduling::has_waiting_mail;
use super::{
    GuestDelivery, GuestProposal, ItipMethod, MailSender, comment_of, find_event_by_uid,
    get_invitation, is_outdated, list_delivery, my_addresses, open_proposals, organizer_of,
    own_address_of,
};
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

/// "Remove from calendar" after a cancellation. Only when the organizer of
/// the stored event is the one who cancels (otherwise anyone could cancel
/// other people's events) and the cancellation is not outdated. The text of a
/// cancellation proves nothing about its sender: when the mail server did not
/// confirm that the organizer sent it, the user must have been warned and
/// `accept_unverified` says so.
pub fn remove_cancelled_event(
    db: &Connection,
    invitation_id: i64,
    accept_unverified: bool,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let cancellation = get_invitation(db, invitation_id)?;
    if cancellation.method != Some(ItipMethod::Cancel) {
        return refuse("Keine Absage", "Not a cancellation");
    }
    if let Some(event) = find_event_by_uid(db, &cancellation.uid)? {
        let organizer = organizer_of(&event.ics).filter(|stored| {
            cancellation
                .organizer
                .as_deref()
                .is_some_and(|sent| stored.eq_ignore_ascii_case(sent))
        });
        let Some(organizer) = organizer else {
            return refuse(
                "Der Absender der Absage ist nicht der Organisator des Termins",
                "The cancellation was not sent by the event organizer",
            );
        };
        if !accept_unverified && !MailSender::of(db, cancellation.message_id)?.is(&organizer) {
            return refuse(
                "Der Absender der Absage ließ sich nicht bestätigen",
                "The sender of the cancellation could not be verified",
            );
        }
        if is_outdated(db, &cancellation.revision(), Some(&event))? {
            return refuse(
                "Diese Absage ist nicht mehr aktuell",
                "This cancellation is out of date",
            );
        }
        let meeting = cancellation
            .recurrence_id
            .as_deref()
            .filter(|_| event.has_rrule);
        leave_event(db, event.id, meeting, now_ms)?;
    }
    db.execute(
        "UPDATE invitations SET state = 'removed' WHERE uid = ?1 AND method = 'CANCEL'",
        [&cancellation.uid],
    )?;
    Ok(())
}
