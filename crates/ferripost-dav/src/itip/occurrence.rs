//! One meeting of a series: finding it, and answering it on its own ("Only
//! this one"). The series keeps the answer it has.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::mailer::{SchedulingError, refuse};
use super::{
    NextOccurrence, OccurrenceAnswer, RsvpPartstat, component_recurrence_id, find_my_attendee,
    set_attendee_partstat, user_confirmed,
};
use crate::calendar::ics::{
    Component, event_times, parse_calendar, read_attendees, recurrence_id_to_utc_ms,
    serialize_calendar, split_components,
};
use crate::calendar::recurrence::{ExpandOptions, Occurrence, expand_resource};
use crate::calendar::tz::DAY_MS;

/// How far ahead the next meeting of a series is looked for.
const LOOK_AHEAD_MS: i64 = 400 * DAY_MS;
const MAX_EXCEPTIONS: usize = 3;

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

fn occurrences_from(root: &Component, from: i64, max_count: usize) -> Vec<Occurrence> {
    expand_resource(
        root,
        &ExpandOptions {
            window_start: from,
            window_end: from + LOOK_AHEAD_MS,
            max_count: Some(max_count),
            ..ExpandOptions::default()
        },
    )
}

/// The next meeting of the stored series, for "Only this one".
pub(super) fn next_occurrence(root: &Component, now_ms: i64) -> Option<NextOccurrence> {
    let next = occurrences_from(root, now_ms, 1).into_iter().next()?;
    Some(NextOccurrence {
        recurrence_id: next.recurrence_id?,
        start_utc: next.start_utc,
        end_utc: next.end_utc,
        all_day: next.all_day,
        start_day: next.start_day.and_then(|day| day.parse().ok()),
    })
}

/// Coming meetings the user answered differently from the series itself.
/// Declined ones are no longer in the stored series but in the Declined list.
pub(super) fn occurrence_answers(
    db: &Connection,
    uid: &str,
    root: &Component,
    mine: &HashSet<String>,
    now_ms: i64,
) -> rusqlite::Result<Vec<OccurrenceAnswer>> {
    let answer_in = |event: &Component| {
        Some(
            find_my_attendee(&read_attendees(event), mine)?
                .partstat
                .clone(),
        )
    };
    let series = split_components(root, "VEVENT").0.and_then(answer_in);
    let mut out: Vec<OccurrenceAnswer> = occurrences_from(root, now_ms, 60)
        .into_iter()
        .filter(|occurrence| occurrence.is_override)
        .filter_map(|occurrence| {
            let own = answer_in(&root.children[occurrence.comp_index])?;
            let partstat = RsvpPartstat::parse(&own)?;
            (Some(own) != series && partstat != RsvpPartstat::Declined).then_some(
                OccurrenceAnswer {
                    recurrence_id: occurrence.recurrence_id?,
                    start_utc: occurrence.start_utc,
                    partstat,
                },
            )
        })
        .collect();
    let mut declined = db.prepare(
        "SELECT recurrence_id, start_utc FROM cal_declined
         WHERE uid = ?1 AND recurrence_id != '' AND start_utc >= ?2 AND pending_until IS NULL",
    )?;
    for row in declined.query_map(params![uid, now_ms], |row| {
        Ok(OccurrenceAnswer {
            recurrence_id: row.get(0)?,
            start_utc: row.get(1)?,
            partstat: RsvpPartstat::Declined,
        })
    })? {
        out.push(row?);
    }
    out.sort_by_key(|answer| answer.start_utc);
    out.truncate(MAX_EXCEPTIONS);
    Ok(out)
}

/// A series with the user's answer on one meeting.
pub(super) struct AnsweredMeeting {
    pub series_ics: String,
    /// The meeting alone as an invitation: for the reply, and for the
    /// Declined list to restore from.
    pub meeting_ics: String,
    pub occurrence: Occurrence,
}

pub(super) fn answer_one_meeting(
    ics: &str,
    mine: &HashSet<String>,
    partstat: RsvpPartstat,
    recurrence_id: &str,
) -> Result<AnsweredMeeting, SchedulingError> {
    let Some(occurrence) = occurrence_of(ics, recurrence_id) else {
        return refuse(
            "Diesen Termin gibt es in der Serie nicht (mehr)",
            "The series does not have this meeting (any more)",
        );
    };
    let answered = set_attendee_partstat(
        ics,
        mine,
        partstat.as_str(),
        Some(recurrence_id),
        &user_confirmed(),
    );
    if !answered.matched {
        return refuse(
            "Deine Adresse wurde in der Einladung nicht gefunden",
            "Your address is not in the invitation",
        );
    }
    let mut meeting = parse_calendar(&answered.ics)?;
    meeting.children.retain(|part| {
        part.name != "VEVENT" || component_recurrence_id(part).as_deref() == Some(recurrence_id)
    });
    meeting.set_prop("METHOD", "REQUEST");
    Ok(AnsweredMeeting {
        series_ics: answered.ics,
        meeting_ics: serialize_calendar(&meeting),
        occurrence,
    })
}

/// Whether the last mail to the organizer about this meeting said the same.
pub(super) fn last_reply_was(
    db: &Connection,
    uid: &str,
    recurrence_id: &str,
    partstat: RsvpPartstat,
) -> rusqlite::Result<bool> {
    let last: Option<(String, bool)> = db
        .query_row(
            "SELECT partstat, silent FROM cal_occurrence_reply
             WHERE uid = ?1 AND recurrence_id = ?2",
            [uid, recurrence_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(last.is_some_and(|(last, silent)| last == partstat.as_str() && !silent))
}

pub(super) fn record_occurrence_reply(
    db: &Connection,
    uid: &str,
    recurrence_id: &str,
    partstat: RsvpPartstat,
    silent: bool,
    now_ms: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO cal_occurrence_reply (uid, recurrence_id, partstat, silent, answered_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(uid, recurrence_id) DO UPDATE SET
           partstat = excluded.partstat, silent = excluded.silent,
           answered_at = excluded.answered_at",
        params![uid, recurrence_id, partstat.as_str(), silent, now_ms],
    )?;
    Ok(())
}
