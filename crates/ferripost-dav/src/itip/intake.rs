//! Invitations that arrive by mail (iMIP): stored when a mail is read, and
//! attendee answers applied to events the user organizes.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    ItipMessage, ItipMethod, ReplyApplication, authorize_mutation, find_my_attendee,
    may_auto_apply_reply, organizer_of, parse_itip, set_attendee_partstat,
};
use crate::calendar::repo::{self, CalObjectRow, RepoError};

/// More calendar parts than this in one mail are ignored.
const MAX_PARTS_PER_MESSAGE: usize = 4;

/// One `text/calendar` part of a mail.
#[derive(Debug, Clone, Copy)]
pub struct CalendarPart<'a> {
    pub method: Option<&'a str>,
    pub content: &'a str,
}

/// Every address that means "me": the mail accounts, plus user names and
/// addresses of the calendar accounts. All lowercase.
pub fn my_addresses(db: &Connection) -> Result<HashSet<String>, RepoError> {
    let mut stmt = db.prepare("SELECT email FROM accounts")?;
    let mail: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut mine: HashSet<String> = mail
        .iter()
        .map(|email| email.trim().to_ascii_lowercase())
        .filter(|email| email.contains('@'))
        .collect();
    for account in repo::list_cal_accounts(db)? {
        mine.extend(super::collect_my_addresses(&account, &[]).1);
    }
    Ok(mine)
}

/// The event with this UID in any of the user's calendars. Accounts whose
/// server sends the invitations come first.
pub fn find_event_by_uid(db: &Connection, uid: &str) -> Result<Option<CalObjectRow>, RepoError> {
    let id: Option<i64> = db
        .query_row(
            "SELECT o.id FROM cal_objects o
             JOIN calendars c ON c.id = o.calendar_id
             JOIN cal_accounts a ON a.id = c.account_id
             WHERE o.uid = ?1 AND o.component = 'VEVENT' AND o.pending_op IS NOT 'delete'
             ORDER BY a.auto_schedule DESC, o.id LIMIT 1",
            [uid],
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => repo::get_object(db, id),
        None => Ok(None),
    }
}

/// Stores the invitations of a mail and applies attendee answers. Parts that
/// are no valid invitation are skipped, so a broken one never blocks a mail.
///
/// `sender_verified` says whether the receiving server authenticated the
/// sender's domain. Without that an answer waits for the user.
pub fn store_invitations(
    db: &Connection,
    message_id: i64,
    parts: &[CalendarPart<'_>],
    sender_verified: bool,
    now_ms: i64,
) -> Result<(), RepoError> {
    if parts.is_empty() {
        return Ok(());
    }
    let Some((account_email, sender)) = db
        .query_row(
            "SELECT lower(a.email), lower(m.from_addr)
             FROM messages m JOIN accounts a ON a.id = m.account_id WHERE m.id = ?1",
            [message_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let mine = my_addresses(db)?;
    let mut seen = HashSet::new();
    let mut part_index = 0;
    for part in parts.iter().take(MAX_PARTS_PER_MESSAGE) {
        let Some(parsed) = parse_itip(part.content, part.method) else {
            continue;
        };
        // The body part and the attached .ics are the same invitation.
        let key = (
            parsed.method.as_str(),
            parsed.uid.clone(),
            parsed.sequence,
            parsed.recurrence_id.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        let invitation = store_one(
            db,
            message_id,
            part_index,
            &parsed,
            &mine,
            &account_email,
            now_ms,
        )?;
        part_index += 1;
        if parsed.method == ItipMethod::Reply {
            apply_reply(
                db,
                invitation,
                &parsed,
                sender.as_deref(),
                sender_verified,
                &mine,
                now_ms,
            )?;
        }
    }
    Ok(())
}

fn store_one(
    db: &Connection,
    message_id: i64,
    part_index: i64,
    parsed: &ItipMessage,
    mine: &HashSet<String>,
    account_email: &str,
    now_ms: i64,
) -> Result<i64, RepoError> {
    let me = find_my_attendee(&parsed.attendees, mine);
    let my_address = (parsed.method != ItipMethod::Reply)
        .then(|| me.map_or(account_email, |attendee| attendee.email.as_str()));
    let event = find_event_by_uid(db, &parsed.uid)?;
    let (organizer, organizer_name) = match &parsed.organizer {
        Some((email, name)) => (Some(email), name.as_ref()),
        None => (None, None),
    };
    Ok(db.query_row(
        "INSERT INTO invitations (message_id, part_index, uid, method, sequence, dtstamp, organizer,
           organizer_name, summary, location, description, start_utc, end_utc, all_day, start_day,
           end_day, tzid, rrule, recurrence_id, attendees_json, my_address, my_partstat, ics,
           cal_object_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
           ?19, ?20, ?21, ?22, ?23, ?24, ?25)
         ON CONFLICT(message_id, part_index) DO UPDATE SET
           uid = excluded.uid, method = excluded.method, sequence = excluded.sequence,
           dtstamp = excluded.dtstamp, organizer = excluded.organizer,
           organizer_name = excluded.organizer_name, summary = excluded.summary,
           location = excluded.location, description = excluded.description,
           start_utc = excluded.start_utc, end_utc = excluded.end_utc, all_day = excluded.all_day,
           start_day = excluded.start_day, end_day = excluded.end_day, tzid = excluded.tzid,
           rrule = excluded.rrule, recurrence_id = excluded.recurrence_id,
           attendees_json = excluded.attendees_json,
           my_address = coalesce(invitations.my_address, excluded.my_address),
           my_partstat = excluded.my_partstat, ics = excluded.ics,
           cal_object_id = excluded.cal_object_id
         RETURNING id",
        params![
            message_id,
            part_index,
            parsed.uid,
            parsed.method.as_str(),
            parsed.sequence,
            parsed.dtstamp,
            organizer,
            organizer_name,
            parsed.summary,
            parsed.location,
            parsed.description,
            parsed.start_utc,
            parsed.end_utc,
            i64::from(parsed.all_day),
            parsed.start_day,
            parsed.end_day,
            parsed.tzid,
            parsed.rrule,
            parsed.recurrence_id,
            serde_json::to_string(&parsed.attendees).unwrap_or_else(|_| "[]".to_owned()),
            my_address,
            me.map(|attendee| attendee.partstat.as_str()),
            parsed.ics,
            event.map(|event| event.id),
            now_ms,
        ],
        |row| row.get(0),
    )?)
}

/// Applies an attendee's answer when all of this holds: the user organizes
/// the event, the mail comes from that attendee, the attendee is on the guest
/// list, and the answer is not about an older version. Anything else is
/// ignored; an unverified sender leaves the answer for the user to confirm.
fn apply_reply(
    db: &Connection,
    invitation: i64,
    reply: &ItipMessage,
    sender: Option<&str>,
    sender_verified: bool,
    mine: &HashSet<String>,
    now_ms: i64,
) -> Result<(), RepoError> {
    let ignore = || -> Result<(), RepoError> {
        db.execute(
            "UPDATE invitations SET state = 'reply-ignored' WHERE id = ?1",
            [invitation],
        )?;
        Ok(())
    };
    let Some((sender, answer)) = sender.and_then(|sender| {
        let answer = reply
            .attendees
            .iter()
            .find(|attendee| attendee.email.eq_ignore_ascii_case(sender))?;
        matches!(
            answer.partstat.as_str(),
            "ACCEPTED" | "TENTATIVE" | "DECLINED"
        )
        .then_some((sender, answer))
    }) else {
        return ignore();
    };
    let Some(event) = find_event_by_uid(db, &reply.uid)? else {
        return ignore();
    };
    let organized_by_me = organizer_of(&event.ics)
        .is_some_and(|organizer| mine.contains(&organizer.to_ascii_lowercase()));
    let calendar =
        repo::get_calendar(db, event.calendar_id)?.filter(|calendar| !calendar.read_only);
    let (true, Some(calendar)) = (
        organized_by_me && reply.sequence >= event.sequence,
        calendar,
    ) else {
        return ignore();
    };
    let allowed = may_auto_apply_reply(sender, &answer.email, sender_verified);
    let (ReplyApplication::AutoApply, Ok(proof)) =
        (allowed, authorize_mutation(sender_verified, false))
    else {
        return Ok(());
    };
    let updated = set_attendee_partstat(
        &event.ics,
        &HashSet::from([answer.email.to_ascii_lowercase()]),
        &answer.partstat,
        reply.recurrence_id.as_deref(),
        &proof,
    );
    if !updated.matched {
        return ignore();
    }
    if updated.changed {
        repo::enqueue_update(db, &event, &calendar, &updated.ics, now_ms)?;
    }
    db.execute(
        "UPDATE invitations SET state = 'reply-applied', cal_object_id = ?1 WHERE id = ?2",
        params![event.id, invitation],
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "intake_tests.rs"]
mod tests;
