//! What the invitation card shows: the invitation as stored, what changed
//! since the version before, the user's hours or days around the event, and
//! where the answer stands. Reading only.

use chrono::{Datelike, Days, NaiveDate};
use ferripost_core::{
    ConferenceLink, ConferenceSource, extract_conference_link, own_meeting_hosts,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::answer_as::answer_as_of;
use super::mailer::{SchedulingError, setting};
use super::occurrence::{next_occurrence, occurrence_answers};
use super::proposals::{can_propose, counter_of, kept_of, my_proposal, with_event_details};
use super::respond::{organizes, reply_failure};
use super::{
    CalendarChoice, DayStripData, DayStripEvent, DeliveryState, InvitationChangeField,
    InvitationConference, InvitationPending, InvitationState, InvitationView, ItipMethod,
    LocalEventRef, NewerInvite, PreviousValues, ReplyInfo, RsvpPartstat, StoredInvitation,
    WeekStripData, WeekStripDay, WeekStripEvent, client_schedules, compare_revision,
    conference_fields, find_event_by_uid, get_invitation, is_outdated, list_delivery, my_addresses,
    my_partstat_in, pick_component, suggest_calendar_id,
};
use crate::calendar::ics::{parse_calendar, recurrence_id_to_utc_ms};
use crate::calendar::repo;
use crate::calendar::tz::{DAY_MS, Wall, Zone, find_zone};

const HOUR_MS: i64 = 60 * 60 * 1000;
/// The day strip shows two hours before the event to five after its start.
const STRIP_BEFORE: i64 = 2 * HOUR_MS;
const STRIP_AFTER: i64 = 5 * HOUR_MS;
const MAX_STRIP_EVENTS: usize = 12;
/// Events named per day of the week strip; the count tells the rest.
const MAX_NAMED: usize = 3;
const MAX_ATTENDEES_SHOWN: usize = 20;

/// The invitation cards of a mail.
pub fn invitations_of_message(
    db: &Connection,
    message_id: i64,
    now_ms: i64,
) -> Result<Vec<InvitationView>, SchedulingError> {
    let Some((mail_account_id, sender)) = db
        .query_row(
            "SELECT account_id, lower(from_addr) FROM messages WHERE id = ?1",
            [message_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?
    else {
        return Ok(Vec::new());
    };
    let stored: Vec<StoredInvitation> = db
        .prepare(
            "SELECT * FROM invitations WHERE message_id = ?1
               AND method IN ('REQUEST', 'CANCEL', 'REPLY', 'COUNTER', 'DECLINECOUNTER')
             ORDER BY part_index",
        )?
        .query_map([message_id], StoredInvitation::from_row)?
        .collect::<Result<_, _>>()?;
    stored
        .into_iter()
        .map(|invitation| view_of(db, invitation, sender.as_deref(), mail_account_id, now_ms))
        .collect()
}

fn day(value: Option<&str>) -> Option<NaiveDate> {
    value?.parse().ok()
}

/// The answer in its undo window and what became of the last one.
#[derive(Default)]
struct HeldState {
    pending: Option<InvitationPending>,
    error: Option<String>,
    silent: bool,
    auto_applied: bool,
}

fn held_state(db: &Connection, invitation_id: i64) -> rusqlite::Result<HeldState> {
    #[derive(serde::Deserialize)]
    struct Options {
        #[serde(default)]
        occurrence: Option<String>,
    }
    Ok(db
        .query_row(
            "SELECT pending_partstat, pending_until, pending_opts, error, silent, auto_applied
             FROM cal_invite_state WHERE invitation_id = ?1",
            [invitation_id],
            |row| {
                let partstat: Option<String> = row.get(0)?;
                let sends_at: Option<i64> = row.get(1)?;
                let options: Option<String> = row.get(2)?;
                Ok(HeldState {
                    pending: partstat
                        .and_then(|partstat| RsvpPartstat::parse(&partstat))
                        .zip(sends_at)
                        .map(|(partstat, sends_at)| InvitationPending {
                            partstat,
                            sends_at,
                            occurrence: options
                                .and_then(|json| serde_json::from_str::<Options>(&json).ok())
                                .and_then(|options| options.occurrence),
                        }),
                    error: row.get(3)?,
                    silent: row.get(4)?,
                    auto_applied: row.get(5)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

fn state_of(state: &str) -> InvitationState {
    match state {
        "responded" => InvitationState::Responded,
        "removed" => InvitationState::Removed,
        "reply-applied" => InvitationState::ReplyApplied,
        "reply-ignored" => InvitationState::ReplyIgnored,
        "ignored" => InvitationState::Ignored,
        "counter-accepted" => InvitationState::CounterAccepted,
        "counter-kept" => InvitationState::CounterKept,
        _ => InvitationState::New,
    }
}

fn view_of(
    db: &Connection,
    stored: StoredInvitation,
    sender: Option<&str>,
    mail_account_id: i64,
    now_ms: i64,
) -> Result<InvitationView, SchedulingError> {
    let invitation = with_event_details(db, stored)?;
    let method = invitation.method.unwrap_or_default();
    let is_request = method == ItipMethod::Request;
    let rid = invitation.recurrence_id.as_deref();
    let mine = my_addresses(db)?;
    let event = find_event_by_uid(db, &invitation.uid)?;
    let calendar = match &event {
        Some(event) => repo::get_calendar(db, event.calendar_id)?,
        None => None,
    };
    let auto_schedule = match &calendar {
        Some(calendar) => repo::get_cal_account(db, calendar.account_id)?
            .is_some_and(|account| account.auto_schedule),
        None => false,
    };
    let (my_stored, listed) = event
        .as_ref()
        .map(|event| my_partstat_in(&event.ics, &mine, rid))
        .unwrap_or_default();
    let organizer_is_me = event.as_ref().is_some_and(|event| organizes(event, &mine));
    let server_handles_reply = auto_schedule
        && listed
        && !organizer_is_me
        && event
            .as_ref()
            .is_some_and(|event| !client_schedules(&event.ics));
    let outdated = is_outdated(db, &invitation.revision(), event.as_ref())?;
    let previous = previous_version(db, &invitation)?;
    let hosts = own_hosts(db)?;
    let changes = previous
        .as_ref()
        .map(|previous| changes_between(previous, &invitation, &hosts))
        .unwrap_or_default();
    let held = held_state(db, invitation.id)?;
    let my_address = invitation.my_address();
    let suggested = suggest_calendar_id(db, mail_account_id, my_address.as_deref())?;
    let answered = is_request && invitation.state == "responded";
    let own_event = event.as_ref().map(|event| event.id);
    // Single meetings can be answered once the series is in the calendar.
    let series = event
        .as_ref()
        .filter(|_| {
            is_request
                && !outdated
                && rid.is_none()
                && invitation.rrule.is_some()
                && listed
                && !organizer_is_me
        })
        .and_then(|event| parse_calendar(&event.ics).ok());
    Ok(InvitationView {
        id: invitation.id,
        message_id: invitation.message_id,
        method,
        sequence: invitation.sequence,
        sender_mismatch: matches!(method, ItipMethod::Request | ItipMethod::Cancel)
            && invitation
                .organizer
                .as_deref()
                .zip(sender)
                .is_some_and(|(organizer, sender)| !organizer.eq_ignore_ascii_case(sender)),
        start_day: day(invitation.start_day.as_deref()),
        end_day: day(invitation.end_day.as_deref()),
        time_zone_known: time_zone_known(&invitation),
        attendee_count: invitation.attendees.len(),
        answer_as: if is_request {
            Some(answer_as_of(db, &invitation, mail_account_id)?)
        } else {
            None
        },
        state: state_of(&invitation.state),
        outdated,
        local_event: event
            .as_ref()
            .zip(calendar)
            .map(|(event, calendar)| LocalEventRef {
                object_id: event.id,
                calendar_id: calendar.id,
                calendar_name: calendar.display_name,
                my_partstat: my_stored,
                recurrence_id: invitation.recurrence_id.clone(),
            }),
        suggested_calendar_id: suggested,
        calendars: if is_request && event.is_none() {
            calendar_choices(db)?
        } else {
            Vec::new()
        },
        calendar_remembered: suggested.is_some() && suggested == remembered(db, mail_account_id)?,
        server_handles_reply,
        reply: invitation
            .attendees
            .first()
            .filter(|_| method == ItipMethod::Reply)
            .map(|guest| ReplyInfo {
                email: guest.email.clone(),
                name: guest.name.clone(),
                partstat: guest.partstat.clone(),
            }),
        conference: conference_link(&invitation.ics, &hosts).map(|link| InvitationConference {
            provider: link
                .provider
                .map(|provider| provider.name().unwrap_or_default().to_owned()),
            from_text: !matches!(
                link.source,
                ConferenceSource::Conference | ConferenceSource::Vendor
            ),
            url: link.url,
        }),
        previous: previous
            .as_ref()
            .filter(|_| !changes.is_empty())
            .map(|previous| PreviousValues {
                summary: previous.summary.clone(),
                location: previous.location.clone(),
                start_utc: previous.start_utc,
                end_utc: previous.end_utc,
                all_day: previous.all_day,
            }),
        needs_new_answer: invitation.state != "responded"
            && previous.as_ref().is_some_and(|previous| {
                previous.state == "responded" && schedule_of(previous) != schedule_of(&invitation)
            }),
        changes,
        auto_applied: held.auto_applied,
        // A proposal shows the user's day around the proposed time.
        day: if is_request || method == ItipMethod::Counter {
            day_around(db, &invitation, own_event)?
        } else {
            None
        },
        week: if is_request {
            days_around(db, &invitation, own_event, &Zone::system())?
        } else {
            None
        },
        pending: held.pending,
        answer_error: held.error,
        reply_error: if answered {
            reply_failure(db, &invitation.uid)?
        } else {
            None
        },
        reply_queued: answered
            && list_delivery(db, &invitation.uid)?.iter().any(|delivery| {
                delivery.method == "REPLY" && delivery.state == DeliveryState::Queued
            }),
        responded_silent: held.silent,
        series_missing: is_request && rid.is_some() && event.is_none(),
        declined_id: db
            .query_row(
                "SELECT id FROM cal_declined WHERE uid = ?1 AND recurrence_id = ?2",
                [&invitation.uid, rid.unwrap_or_default()],
                |row| row.get(0),
            )
            .optional()?,
        next_occurrence: series
            .as_ref()
            .and_then(|root| next_occurrence(root, now_ms)),
        occurrence_answers: match &series {
            Some(root) => occurrence_answers(db, &invitation.uid, root, &mine, now_ms)?,
            None => Vec::new(),
        },
        newer: if outdated {
            newest_version(db, &invitation)?
        } else {
            None
        },
        counter: counter_of(&invitation, event.as_ref(), sender, &mine),
        my_proposal: my_proposal(db, &invitation, outdated)?,
        can_propose: can_propose(&invitation, outdated, server_handles_reply, organizer_is_me),
        kept: kept_of(db, &invitation, event.as_ref(), sender)?,
        attendees: invitation
            .attendees
            .into_iter()
            .take(MAX_ATTENDEES_SHOWN)
            .collect(),
        my_address,
        uid: invitation.uid,
        summary: invitation.summary,
        location: invitation.location,
        description: invitation.description,
        organizer_email: invitation.organizer,
        organizer_name: invitation.organizer_name,
        start_utc: invitation.start_utc,
        end_utc: invitation.end_utc,
        all_day: invitation.all_day,
        tzid: invitation.tzid,
        rrule: invitation.rrule,
        recurrence_id: invitation.recurrence_id,
        my_partstat: invitation.my_partstat,
        responded_partstat: invitation.responded_partstat,
        responded_at: invitation.responded_at,
    })
}

fn calendar_choices(db: &Connection) -> rusqlite::Result<Vec<CalendarChoice>> {
    db.prepare(
        "SELECT id, display_name, read_only FROM calendars
         WHERE components LIKE '%VEVENT%' ORDER BY account_id, sort_order, id",
    )?
    .query_map([], |row| {
        Ok(CalendarChoice {
            id: row.get(0)?,
            name: row.get(1)?,
            read_only: row.get(2)?,
        })
    })?
    .collect()
}

/// The calendar the last answer of this mail account went into.
fn remembered(db: &Connection, mail_account_id: i64) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT calendar_id FROM cal_invite_calendar WHERE mail_account_id = ?1",
        [mail_account_id],
        |row| row.get(0),
    )
    .optional()
}

/// Whether the time is tied to a zone, or only assumed to be in this
/// computer's.
fn time_zone_known(invitation: &StoredInvitation) -> bool {
    invitation.all_day
        || invitation.start_utc.is_none()
        || invitation
            .tzid
            .as_deref()
            .is_some_and(|tzid| find_zone(tzid).is_some())
}

fn own_hosts(db: &Connection) -> rusqlite::Result<Vec<String>> {
    Ok(own_meeting_hosts(
        setting(db, "meetings.jitsiServer")?.as_deref(),
        setting(db, "meetings.rooms")?.as_deref(),
    ))
}

fn conference_link(ics: &str, own_hosts: &[String]) -> Option<ConferenceLink> {
    let root = parse_calendar(ics).ok()?;
    extract_conference_link(&conference_fields(pick_component(&root, None)?), own_hosts)
}

/// The version of this invitation that came before it.
fn previous_version(
    db: &Connection,
    invitation: &StoredInvitation,
) -> rusqlite::Result<Option<StoredInvitation>> {
    if invitation.method != Some(ItipMethod::Request) {
        return Ok(None);
    }
    let older = db
        .query_row(
            "SELECT * FROM invitations
             WHERE uid = ?1 AND recurrence_id IS ?2 AND method = 'REQUEST' AND id != ?3
               AND (sequence < ?4 OR (sequence = ?4 AND coalesce(dtstamp, 0) < ?5))
             ORDER BY sequence DESC, dtstamp DESC LIMIT 1",
            params![
                invitation.uid,
                invitation.recurrence_id,
                invitation.id,
                invitation.sequence,
                invitation.dtstamp.unwrap_or(0)
            ],
            StoredInvitation::from_row,
        )
        .optional()?;
    match (older, invitation.recurrence_id.as_deref()) {
        (Some(older), _) => Ok(Some(older)),
        (None, Some(rid)) => meeting_of_series(db, invitation, rid),
        (None, None) => Ok(None),
    }
}

/// The first mail about one meeting of a series has no older version of its
/// own: what came before is that meeting as the series had it.
fn meeting_of_series(
    db: &Connection,
    invitation: &StoredInvitation,
    rid: &str,
) -> rusqlite::Result<Option<StoredInvitation>> {
    let series = db
        .query_row(
            "SELECT * FROM invitations
             WHERE uid = ?1 AND recurrence_id IS NULL AND method = 'REQUEST' AND sequence <= ?2
             ORDER BY sequence DESC, dtstamp DESC LIMIT 1",
            params![invitation.uid, invitation.sequence],
            StoredInvitation::from_row,
        )
        .optional()?;
    let Some((series, start)) = series.zip(recurrence_id_to_utc_ms(rid)) else {
        return Ok(None);
    };
    let Some(series_start) = series.start_utc else {
        return Ok(None);
    };
    let shift = start - series_start;
    let shift_day = |value: Option<&str>| {
        day(value)?
            .checked_add_signed(chrono::TimeDelta::milliseconds(shift))
            .map(|day| day.to_string())
    };
    Ok(Some(StoredInvitation {
        recurrence_id: Some(rid.to_owned()),
        start_utc: Some(start),
        end_utc: series.end_utc.map(|end| end + shift),
        start_day: shift_day(series.start_day.as_deref()),
        end_day: shift_day(series.end_day.as_deref()),
        // How the series repeats is not what changed for this one meeting.
        rrule: invitation.rrule.clone(),
        ..series
    }))
}

/// When an event takes place, for comparing versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Schedule {
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub rrule: String,
}

pub(super) fn schedule_of(invitation: &StoredInvitation) -> Schedule {
    Schedule {
        start_utc: invitation.start_utc,
        end_utc: invitation.end_utc,
        all_day: invitation.all_day,
        start_day: invitation.start_day.clone(),
        end_day: invitation.end_day.clone(),
        rrule: invitation.rrule.clone().unwrap_or_default(),
    }
}

fn changes_between(
    before: &StoredInvitation,
    after: &StoredInvitation,
    own_hosts: &[String],
) -> Vec<InvitationChangeField> {
    use InvitationChangeField as Field;
    let (old, new) = (schedule_of(before), schedule_of(after));
    let repeat = old.rrule != new.rrule;
    let time = old
        != Schedule {
            rrule: old.rrule.clone(),
            ..new
        };
    let text = |a: &Option<String>, b: &Option<String>| {
        a.as_deref().unwrap_or_default().trim() != b.as_deref().unwrap_or_default().trim()
    };
    let link = |invitation: &StoredInvitation| {
        conference_link(&invitation.ics, own_hosts).map(|link| link.url)
    };
    [
        (Field::Time, time),
        (Field::Repeat, repeat),
        (Field::Summary, text(&before.summary, &after.summary)),
        (Field::Location, text(&before.location, &after.location)),
        (Field::Conference, link(before) != link(after)),
        (
            Field::Description,
            text(&before.description, &after.description),
        ),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect()
}

/// The mail with the newest version of the event.
fn newest_version(
    db: &Connection,
    invitation: &StoredInvitation,
) -> rusqlite::Result<Option<NewerInvite>> {
    let mut others = db.prepare(
        "SELECT i.sequence, i.dtstamp, i.message_id, m.date, m.thread_key FROM invitations i
         JOIN messages m ON m.id = i.message_id
         WHERE i.uid = ?1 AND i.recurrence_id IS ?2 AND i.method IN ('REQUEST', 'CANCEL')
           AND i.id != ?3
         ORDER BY i.sequence DESC, coalesce(i.dtstamp, 0) DESC LIMIT 1",
    )?;
    let newest = others
        .query_row(
            params![invitation.uid, invitation.recurrence_id, invitation.id],
            |row| {
                let newer = compare_revision(
                    row.get(0)?,
                    row.get(1)?,
                    invitation.sequence,
                    invitation.dtstamp,
                ) > 0;
                let invite = NewerInvite {
                    message_id: row.get(2)?,
                    received_at: row.get(3)?,
                    thread_key: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                };
                Ok((newer && invite.message_id != invitation.message_id).then_some(invite))
            },
        )
        .optional()?;
    Ok(newest.flatten())
}

/// One of the user's own events near the invitation.
struct Nearby {
    summary: String,
    start_utc: i64,
    end_utc: i64,
    /// First day and the day after the last, for events of whole days.
    days: Option<(NaiveDate, NaiveDate)>,
}

/// Events in the calendars the user shows, without `own` and cancelled ones.
fn nearby(db: &Connection, from: i64, to: i64, own: Option<i64>) -> rusqlite::Result<Vec<Nearby>> {
    // Whole days are stored in UTC, so they can start a little outside.
    db.prepare(
        "SELECT i.summary, i.start_utc, i.end_utc, i.all_day, i.start_day, i.end_day
         FROM cal_instances i
         JOIN cal_objects o ON o.id = i.object_id
         JOIN calendars c ON c.id = i.calendar_id
         WHERE c.visible = 1 AND o.pending_op IS NOT 'delete' AND i.object_id IS NOT ?3
           AND i.status IS NOT 'CANCELLED'
           AND i.start_utc < ?2 + i.all_day * ?4
           AND (i.end_utc > ?1 - i.all_day * ?4 OR i.start_utc >= ?1)
         ORDER BY i.start_utc, i.end_utc",
    )?
    .query_map(params![from, to, own, DAY_MS], |row| {
        let all_day: bool = row.get(3)?;
        let first: Option<String> = row.get(4)?;
        let after: Option<String> = row.get(5)?;
        Ok(Nearby {
            summary: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            start_utc: row.get(1)?,
            end_utc: row.get(2)?,
            days: day(first.as_deref())
                .zip(day(after.as_deref()))
                .filter(|_| all_day),
        })
    })?
    .collect()
}

/// The user's hours around an event of hours, overlaps marked.
fn day_around(
    db: &Connection,
    invitation: &StoredInvitation,
    own: Option<i64>,
) -> rusqlite::Result<Option<DayStripData>> {
    let Some(start) = invitation.start_utc.filter(|_| !invitation.all_day) else {
        return Ok(None);
    };
    let end = invitation.end_utc.unwrap_or(start).max(start);
    hours_around(db, start, end, own).map(Some)
}

/// The user's hours around another time for the invitation's event.
pub fn day_around_proposal(
    db: &Connection,
    invitation_id: i64,
    start: i64,
    end: i64,
) -> Result<DayStripData, SchedulingError> {
    let invitation = get_invitation(db, invitation_id)?;
    let own = find_event_by_uid(db, &invitation.uid)?.map(|event| event.id);
    Ok(hours_around(db, start, end, own)?)
}

fn hours_around(
    db: &Connection,
    start: i64,
    end: i64,
    own: Option<i64>,
) -> rusqlite::Result<DayStripData> {
    let (from, to) = (start - STRIP_BEFORE, start + STRIP_AFTER);
    let events = nearby(db, from, to, own)?
        .into_iter()
        .filter(|event| event.days.is_none())
        .take(MAX_STRIP_EVENTS)
        .map(|event| DayStripEvent {
            clash: event.start_utc < end && event.end_utc > start,
            summary: event.summary,
            start_utc: event.start_utc,
            end_utc: event.end_utc,
        })
        .collect();
    Ok(DayStripData {
        start_utc: from,
        end_utc: to,
        events,
    })
}

fn local_day(zone: &Zone, utc_ms: i64) -> Option<NaiveDate> {
    zone.utc_to_wall(utc_ms).to_date_string().parse().ok()
}

fn day_start(zone: &Zone, day: NaiveDate) -> i64 {
    zone.wall_to_utc_ms(Wall::date(
        day.year() as i16,
        day.month() as i8,
        day.day() as i8,
    ))
}

/// First and last day of an event that takes whole days; `None` when it is a
/// matter of hours.
fn covered_days(invitation: &StoredInvitation, zone: &Zone) -> Option<(NaiveDate, NaiveDate)> {
    if invitation.all_day {
        let first = day(invitation.start_day.as_deref())?;
        // DTEND of an all-day event is the day after its last day.
        let last = day(invitation.end_day.as_deref())
            .and_then(|end| end.pred_opt())
            .unwrap_or(first);
        return Some((first, last.max(first)));
    }
    let (start, end) = (invitation.start_utc?, invitation.end_utc?);
    if end - start < DAY_MS {
        return None;
    }
    Some((local_day(zone, start)?, local_day(zone, end - 1)?))
}

/// The user's days around an event of whole days: that one day, or up to two
/// weeks from Monday on.
fn days_around(
    db: &Connection,
    invitation: &StoredInvitation,
    own: Option<i64>,
    zone: &Zone,
) -> rusqlite::Result<Option<WeekStripData>> {
    let Some((first, last)) = covered_days(invitation, zone) else {
        return Ok(None);
    };
    let from = if first == last {
        first
    } else {
        first - Days::new(u64::from(first.weekday().num_days_from_monday()))
    };
    let span = (last - from).num_days() + 1;
    let count = if first == last {
        1
    } else {
        // Whole weeks, at most two.
        (span + 6) / 7 * 7
    }
    .clamp(1, 14);
    let days: Vec<NaiveDate> = from.iter_days().take(count as usize).collect();
    let until = from + Days::new(count as u64);
    let events = nearby(db, day_start(zone, from), day_start(zone, until), own)?;
    let days = days
        .into_iter()
        .map(|day| {
            let (starts, ends) = (day_start(zone, day), day_start(zone, day + Days::new(1)));
            let on_day: Vec<&Nearby> = events
                .iter()
                .filter(|event| match event.days {
                    Some((first, after)) => first <= day && after > day,
                    None => {
                        event.start_utc < ends
                            && (event.end_utc > starts || event.start_utc >= starts)
                    }
                })
                .collect();
            WeekStripDay {
                day,
                in_event: (first..=last).contains(&day),
                count: on_day.len(),
                events: on_day
                    .iter()
                    .take(MAX_NAMED)
                    .map(|event| WeekStripEvent {
                        summary: event.summary.clone(),
                        start_utc: event.start_utc,
                        all_day: event.days.is_some(),
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(Some(WeekStripData {
        days,
        days_beyond: (span - count).max(0) as usize,
    }))
}
