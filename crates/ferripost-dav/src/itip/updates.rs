//! Updates from the organizer of an event that is already in the calendar.
//!
//! A newer version is applied without asking when it provably comes from the
//! organizer: the mail's sender is the organizer of the stored event, and the
//! receiving server authenticated that domain. Anything else stays a card the
//! user decides on.
//!
//! The user's answer is kept, unless the time or the repetition changed: then
//! the event is marked as not answered and the card asks again.

use rusqlite::{Connection, OptionalExtension, params};

use super::invitation_view::{Schedule, schedule_of};
use super::mailer::SchedulingError;
use super::respond::replace_event;
use super::{
    ItipMethod, Partstat, RsvpPartstat, StoredCopyOptions, StoredInvitation, authorize_sender,
    build_stored_copy, compare_revision, component_recurrence_id, find_event_by_uid,
    merge_invitation, my_addresses, my_partstat_in, occurrence_of, organizer_of, pick_component,
    server_sends_invitations,
};
use crate::calendar::ics::{Component, event_times, parse_calendar, read_time};
use crate::calendar::repo;

/// What the calendar holds for the event (or the one meeting) an update is
/// about. `None` when the update does not fit and is left to the user: an
/// older version, or a meeting the series does not have or the user removed.
fn stored_schedule(update: &StoredInvitation, ics: &str) -> Option<Schedule> {
    let root = parse_calendar(ics).ok()?;
    let rid = update.recurrence_id.as_deref();
    let stored = pick_component(&root, rid)?;
    let sequence = stored
        .prop_value("SEQUENCE")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let dtstamp = read_time(stored.prop("DTSTAMP"), None).map(|time| time.utc_ms);
    let newer = compare_revision(update.sequence, update.dtstamp, sequence, dtstamp) > 0;
    let own_rrule = update.rrule.clone().unwrap_or_default();
    if let Some(rid) = rid.filter(|rid| component_recurrence_id(stored).as_deref() != Some(rid)) {
        // Only the series is stored: the update must not be older than it.
        let meeting = occurrence_of(ics, rid).filter(|_| update.sequence >= sequence)?;
        return Some(Schedule {
            start_utc: Some(meeting.start_utc),
            end_utc: Some(meeting.end_utc),
            all_day: meeting.all_day,
            start_day: meeting.start_day,
            end_day: meeting.end_day,
            rrule: own_rrule,
        });
    }
    let times = event_times(stored, None).filter(|_| newer)?;
    let all_day = times.start.all_day;
    Some(Schedule {
        start_utc: Some(times.start.utc_ms),
        end_utc: Some(times.end_utc),
        all_day,
        start_day: all_day.then(|| times.start.wall.to_date_string()),
        end_day: times.end_day,
        rrule: match rid {
            Some(_) => own_rrule,
            None => stored.prop_value("RRULE").unwrap_or_default().to_owned(),
        },
    })
}

/// A mail about one meeting is applied only when it holds that meeting alone.
fn is_one_meeting(ics: &str, rid: &str) -> bool {
    parse_calendar(ics).is_ok_and(|root| {
        let events: Vec<&Component> = root.children_named("VEVENT").collect();
        matches!(events[..], [event] if component_recurrence_id(event).as_deref() == Some(rid))
    })
}

/// Applies a stored REQUEST when it is a verified update.
pub(super) fn apply_organizer_update(
    db: &Connection,
    update: &StoredInvitation,
    sender: &str,
    sender_verified: bool,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let rid = update.recurrence_id.as_deref();
    let organizer = update.organizer.as_deref().unwrap_or_default();
    let Ok(proof) = authorize_sender(sender, organizer, sender_verified) else {
        return Ok(());
    };
    if update.method != Some(ItipMethod::Request)
        || rid.is_some_and(|rid| !is_one_meeting(&update.ics, rid))
    {
        return Ok(());
    }
    let mine = my_addresses(db)?;
    let event = find_event_by_uid(db, &update.uid)?.filter(|event| {
        organizer_of(&event.ics).is_some_and(|organizer| organizer.eq_ignore_ascii_case(sender))
    });
    let Some(event) = event.filter(|_| !mine.contains(sender)) else {
        return Ok(());
    };
    let Some(calendar) =
        repo::get_calendar(db, event.calendar_id)?.filter(|calendar| !calendar.read_only)
    else {
        return Ok(());
    };
    // A scheduling server keeps the guest's copy up to date itself.
    if repo::get_cal_account(db, calendar.account_id)?
        .is_none_or(|account| server_sends_invitations(&account))
    {
        return Ok(());
    }
    let (partstat, listed) = my_partstat_in(&event.ics, &mine, rid);
    let Some(stored) = stored_schedule(update, &event.ics).filter(|_| listed) else {
        return Ok(());
    };
    let moved = schedule_of(update) != stored;
    let answer = partstat.as_deref().and_then(RsvpPartstat::parse);
    let copy = build_stored_copy(
        &update.ics,
        &StoredCopyOptions {
            my_addresses: mine,
            partstat: if moved {
                Some(Partstat::NeedsAction)
            } else {
                answer.map(Into::into)
            },
            schedule_agent_client: true,
        },
        &proof,
    )
    .map_err(SchedulingError::Event)?;
    replace_event(db, &event, &merge_invitation(&event.ics, &copy)?, now_ms)?;
    db.execute(
        "INSERT INTO cal_invite_state (invitation_id, auto_applied) VALUES (?1, 1)
         ON CONFLICT(invitation_id) DO UPDATE SET auto_applied = 1",
        [update.id],
    )?;
    if let Some(answer) = answer.filter(|_| !moved) {
        keep_answer(db, update, answer)?;
    }
    Ok(())
}

/// The answer still holds: the new mail shows it instead of asking again.
fn keep_answer(
    db: &Connection,
    update: &StoredInvitation,
    answer: RsvpPartstat,
) -> rusqlite::Result<()> {
    let earlier: Option<(Option<i64>, Option<bool>)> = db
        .query_row(
            "SELECT i.responded_at, s.silent FROM invitations i
             LEFT JOIN cal_invite_state s ON s.invitation_id = i.id
             WHERE i.uid = ?1 AND (i.recurrence_id IS NULL OR i.recurrence_id = ?2)
               AND i.method = 'REQUEST' AND i.state = 'responded' AND i.id != ?3
             ORDER BY i.recurrence_id IS NULL, i.responded_at DESC LIMIT 1",
            params![update.uid, update.recurrence_id, update.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (responded_at, silent) = earlier.unwrap_or_default();
    db.execute(
        "UPDATE invitations SET state = 'responded', responded_partstat = ?1, responded_at = ?2
         WHERE id = ?3",
        params![answer.as_str(), responded_at, update.id],
    )?;
    db.execute(
        "UPDATE cal_invite_state SET silent = ?1 WHERE invitation_id = ?2",
        params![silent.unwrap_or(false), update.id],
    )?;
    Ok(())
}
