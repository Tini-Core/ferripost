//! Answers with an undo window, and Restore from the Declined list.
//!
//! An answer given on a card is held for ten seconds before anything
//! happens: the calendar is not changed and the organizer is not told. Undo
//! within that time has nothing to take back, on the user's devices or
//! anywhere else. When the time is up (or the app starts again after it) the
//! answer is carried out as a whole.

use ferripost_core::{AppError, Language};
use rusqlite::{Connection, OptionalExtension, params};

use super::declined::get_declined;
use super::mailer::{SchedulingError, mail_language, refuse};
use super::proposal_actions::{accept_counter, keep_time, open_counter};
use super::respond::{
    Placement, ReplySource, mark_answered, place_in_calendar, refuse_no_organizer, refuse_outdated,
    send_reply,
};
use super::{
    Answer, DeclinedRow, ItipMessage, ItipMethod, ItipOutbox, Partstat, Revision, RsvpPartstat,
    Span, delete_declined, find_event_by_uid, get_invitation, is_outdated, parse_itip,
    respond_to_invitation,
};

pub const UNDO_WINDOW_MS: i64 = 10_000;

/// Holds an answer for the undo window and returns when it will be carried
/// out. On a guest's proposal (COUNTER) the answer is the organizer's
/// decision: accepting moves the event, declining keeps the time.
pub fn hold_answer(
    db: &Connection,
    invitation_id: i64,
    answer: &Answer,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    let invitation = get_invitation(db, invitation_id)?;
    match invitation.method {
        Some(ItipMethod::Counter) => {
            open_counter(db, invitation_id)?;
            if answer.partstat == RsvpPartstat::Tentative {
                return refuse(
                    "Ein Vorschlag wird angenommen oder nicht",
                    "A proposal is accepted or not",
                );
            }
        }
        Some(ItipMethod::Request) => {
            let event = find_event_by_uid(db, &invitation.uid)?;
            if is_outdated(db, &invitation.revision(), event.as_ref())? {
                return refuse_outdated();
            }
        }
        _ => {
            return refuse(
                "Auf diese Nachricht kann nicht geantwortet werden",
                "This message cannot be answered",
            );
        }
    }
    let sends_at = now_ms + UNDO_WINDOW_MS;
    db.execute(
        "INSERT INTO cal_invite_state (invitation_id, pending_partstat, pending_until, pending_opts)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(invitation_id) DO UPDATE SET
           pending_partstat = excluded.pending_partstat, pending_until = excluded.pending_until,
           pending_opts = excluded.pending_opts, error = NULL",
        params![
            invitation_id,
            answer.partstat.as_str(),
            sends_at,
            serde_json::json!(answer).to_string()
        ],
    )?;
    Ok(sends_at)
}

/// Takes a held answer back: nothing was changed or sent.
pub fn undo_answer(db: &Connection, invitation_id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE cal_invite_state
            SET pending_partstat = NULL, pending_until = NULL, pending_opts = NULL
          WHERE invitation_id = ?1",
        [invitation_id],
    )?;
    Ok(())
}

/// Runs a held action as a whole or not at all. By now nobody waits for a
/// result, so the reason for a failure is returned to be shown later.
fn attempt(
    db: &Connection,
    fallback: (&str, &str),
    action: impl FnOnce() -> Result<(), SchedulingError>,
) -> Result<Option<String>, SchedulingError> {
    let lang = mail_language(db)?;
    db.execute_batch("SAVEPOINT held_action")?;
    let result = action();
    db.execute_batch(match result {
        Ok(()) => "RELEASE held_action",
        Err(_) => "ROLLBACK TO held_action; RELEASE held_action",
    })?;
    Ok(result.err().map(|error| match error {
        SchedulingError::App(AppError::User(reason)) => reason.localized(lang).to_owned(),
        _ => match lang {
            Language::De => fallback.0.to_owned(),
            Language::En => fallback.1.to_owned(),
        },
    }))
}

/// Carries out a held answer now: the window is over, or the user chose
/// "Send now". An answer that fails is not tried again by itself.
pub fn commit_answer(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    invitation_id: i64,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let held: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT pending_partstat, pending_opts FROM cal_invite_state
             WHERE invitation_id = ?1 AND pending_partstat IS NOT NULL",
            [invitation_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((partstat, options)) = held else {
        return Ok(());
    };
    undo_answer(db, invitation_id)?;
    let answer = Answer {
        partstat: RsvpPartstat::parse(&partstat).ok_or(AppError::InvalidInput)?,
        ..options
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    };
    let failure = attempt(
        db,
        (
            "Die Antwort konnte nicht gespeichert werden",
            "The answer could not be saved",
        ),
        || {
            let comment = answer.comment.as_deref();
            match (get_invitation(db, invitation_id)?.method, answer.partstat) {
                (Some(ItipMethod::Counter), RsvpPartstat::Accepted) => {
                    accept_counter(db, invitation_id, comment, now_ms)
                }
                (Some(ItipMethod::Counter), _) => {
                    keep_time(db, outbox, invitation_id, comment, now_ms)
                }
                _ => respond_to_invitation(db, outbox, invitation_id, &answer, now_ms),
            }
        },
    )?;
    if let Some(reason) = failure {
        db.execute(
            "UPDATE cal_invite_state SET error = ?1 WHERE invitation_id = ?2",
            params![reason, invitation_id],
        )?;
    }
    Ok(())
}

/// Carries out every answer and Restore whose window is over, also those from
/// before the last start. Returns how many there were.
pub fn commit_due(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    now_ms: i64,
) -> Result<usize, SchedulingError> {
    let due = |sql: &str| -> rusqlite::Result<Vec<i64>> {
        db.prepare(sql)?
            .query_map([now_ms], |row| row.get(0))?
            .collect()
    };
    let answers = due("SELECT invitation_id FROM cal_invite_state WHERE pending_until <= ?1")?;
    for id in &answers {
        commit_answer(db, outbox, *id, now_ms)?;
    }
    let restores = due("SELECT id FROM cal_declined WHERE pending_until <= ?1")?;
    for id in &restores {
        commit_restore(db, outbox, *id, now_ms)?;
    }
    Ok(answers.len() + restores.len())
}

/// When the next held answer or Restore is due.
pub fn next_due(db: &Connection) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT min(due) FROM (
           SELECT min(pending_until) AS due FROM cal_invite_state
           UNION ALL SELECT min(pending_until) FROM cal_declined)",
        [],
        |row| row.get(0),
    )
}

/// How a declined event comes back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Restore {
    /// The answer the organizer gets, Accepted or Tentative; `None` puts the
    /// event back without telling anyone.
    pub partstat: Option<RsvpPartstat>,
    pub calendar_id: Option<i64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeldRestore {
    partstat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calendar_id: Option<i64>,
}

/// The Restore inside its undo window and when it is carried out.
pub fn held_restore(row: &DeclinedRow) -> Option<(Restore, i64)> {
    let held: HeldRestore = serde_json::from_str(row.pending_restore.as_deref()?).ok()?;
    let restore = Restore {
        partstat: held.partstat.as_deref().and_then(RsvpPartstat::parse),
        calendar_id: held.calendar_id,
    };
    Some((restore, row.pending_until?))
}

/// A declined event that can come back.
struct Restorable {
    declined: DeclinedRow,
    parsed: ItipMessage,
    my_address: String,
    mail_account_id: i64,
}

impl Restorable {
    fn recurrence_id(&self) -> Option<&str> {
        Some(self.declined.recurrence_id.as_str()).filter(|rid| !rid.is_empty())
    }
}

fn restorable(db: &Connection, id: i64, restore: Restore) -> Result<Restorable, SchedulingError> {
    let Some(declined) = get_declined(db, id)? else {
        return refuse("Termin nicht gefunden", "Event not found");
    };
    let found = parse_itip(&declined.ics, Some("REQUEST")).zip(
        declined
            .my_address
            .as_deref()
            .map(str::to_ascii_lowercase)
            .zip(declined.mail_account_id),
    );
    let Some((parsed, (my_address, mail_account_id))) = found else {
        return refuse(
            "Dieser Termin kann nicht wiederhergestellt werden",
            "This event cannot be restored",
        );
    };
    if restore.partstat.is_some() && declined.organizer.is_none() {
        return refuse_no_organizer();
    }
    let restorable = Restorable {
        declined,
        parsed,
        my_address,
        mail_account_id,
    };
    // The original mail may be gone: what counts is the version kept here.
    let revision = Revision {
        uid: &restorable.declined.uid,
        method: Some(ItipMethod::Request),
        recurrence_id: restorable.recurrence_id(),
        sequence: restorable.parsed.sequence,
        dtstamp: restorable.parsed.dtstamp,
    };
    let event = find_event_by_uid(db, revision.uid)?;
    if is_outdated(db, &revision, event.as_ref())? {
        return refuse(
            "Diese Einladung ist nicht mehr aktuell. Öffne die neueste Nachricht zum Termin.",
            "This invitation is out of date. Open the latest message about this event.",
        );
    }
    Ok(restorable)
}

/// Holds a Restore for the undo window: the event is not in the calendar yet
/// and the organizer is not told. Returns when it will be carried out.
pub fn hold_restore(
    db: &Connection,
    id: i64,
    restore: Restore,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    restorable(db, id, restore)?;
    let sends_at = now_ms + UNDO_WINDOW_MS;
    let held = serde_json::json!(HeldRestore {
        partstat: restore
            .partstat
            .map(|partstat| partstat.as_str().to_owned()),
        calendar_id: restore.calendar_id,
    });
    db.execute(
        "UPDATE cal_declined SET pending_restore = ?1, pending_until = ?2, restore_error = NULL
         WHERE id = ?3",
        params![held.to_string(), sends_at, id],
    )?;
    Ok(sends_at)
}

/// Takes a held Restore back: the event stays declined, nothing was sent.
pub fn undo_restore(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE cal_declined SET pending_restore = NULL, pending_until = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// Carries out a held Restore now.
pub fn commit_restore(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    id: i64,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let Some((restore, _)) = get_declined(db, id)?.as_ref().and_then(held_restore) else {
        return Ok(());
    };
    undo_restore(db, id)?;
    let failure = attempt(
        db,
        (
            "Der Termin konnte nicht wiederhergestellt werden",
            "The event could not be restored",
        ),
        || restore_declined(db, outbox, id, restore, now_ms),
    )?;
    if let Some(reason) = failure {
        db.execute(
            "UPDATE cal_declined SET restore_error = ?1 WHERE id = ?2",
            params![reason, id],
        )?;
    }
    Ok(())
}

/// Puts a declined event back into the calendar. With an answer the organizer
/// is told; without one it comes back as not answered.
fn restore_declined(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    id: i64,
    restore: Restore,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let back = restorable(db, id, restore)?;
    let declined = &back.declined;
    let place = Placement {
        uid: &declined.uid,
        ics: &declined.ics,
        mail_account_id: back.mail_account_id,
        my_address: &back.my_address,
        calendar_id: restore.calendar_id,
    };
    let partstat = restore.partstat.map_or(Partstat::NeedsAction, Into::into);
    place_in_calendar(db, &place, partstat, now_ms)?;
    if let (Some(partstat), Some(organizer)) = (restore.partstat, declined.organizer.as_deref()) {
        let source = ReplySource {
            uid: &declined.uid,
            ics: &declined.ics,
            summary: declined.summary.as_deref(),
            span: declined.start_utc.map(|start_utc| Span {
                start_utc,
                end_utc: declined.end_utc.unwrap_or(start_utc),
                all_day: declined.all_day,
                tzid: back.parsed.tzid.clone(),
            }),
            organizer,
            attendees: &back.parsed.attendees,
            my_address: &back.my_address,
            mail_account_id: back.mail_account_id,
            recurrence_id: None,
        };
        send_reply(db, outbox, &source, partstat, None, now_ms)?;
    }
    mark_answered(
        db,
        &declined.uid,
        back.recurrence_id(),
        restore.partstat,
        false,
        now_ms,
    )?;
    delete_declined(db, id)?;
    Ok(())
}

#[cfg(test)]
#[path = "answers_tests.rs"]
mod tests;
