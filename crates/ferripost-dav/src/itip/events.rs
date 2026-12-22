//! Creating, changing and deleting events with everything that belongs to it:
//! the local copy, the upload to the calendar server and the mails to guests.
//! Every function runs inside the caller's transaction.

use rusqlite::Connection;

use super::mailer::{SchedulingError, refuse};
use super::scheduling::{Scheduler, SchedulingOptions, deleted_part, with_default_organizer};
use crate::calendar::edit::{
    self, DeleteResult, EditScope, EventPatch, SplitSeries, UpdateArgs, delete_from_ics, update_ics,
};
use crate::calendar::repo::{self, CalAccountRow, CalObjectRow, CalendarRow, RepoError};

fn edit_error(error: edit::EditError) -> SchedulingError {
    SchedulingError::Event(error.to_string())
}

/// The calendar, when events can be written to it, with its account.
pub(super) fn writable_calendar(
    db: &Connection,
    id: i64,
) -> Result<(CalendarRow, CalAccountRow), SchedulingError> {
    let calendar = repo::get_calendar(db, id)?.ok_or(RepoError::CalendarNotFound)?;
    if calendar.read_only {
        return refuse(
            "Dieser Kalender ist schreibgeschützt",
            "This calendar is read-only",
        );
    }
    if !calendar.components.split(',').any(|c| c == "VEVENT") {
        return refuse(
            "Dieser Kalender unterstützt keine Termine",
            "This calendar does not support events",
        );
    }
    let account =
        repo::get_cal_account(db, calendar.account_id)?.ok_or(RepoError::AccountNotFound)?;
    Ok((calendar, account))
}

/// An event that is in the calendar and not about to be deleted.
pub(super) fn existing_event(
    db: &Connection,
    object_id: i64,
) -> Result<CalObjectRow, SchedulingError> {
    match repo::get_object(db, object_id)? {
        Some(event)
            if event.component == "VEVENT" && event.pending_op.as_deref() != Some("delete") =>
        {
            Ok(event)
        }
        _ => refuse("Termin nicht gefunden", "Event not found"),
    }
}

fn add_event(
    db: &Connection,
    calendar: &CalendarRow,
    uid: &str,
    ics: &str,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    let object_id = repo::enqueue_create(db, calendar, uid, ics, now_ms)?;
    repo::materialize_instances(db, object_id, None)?;
    Ok(object_id)
}

/// Puts a new event into the calendar and invites its guests.
pub fn create_event(
    db: &Connection,
    calendar_id: i64,
    uid: &str,
    patch: EventPatch,
    options: &SchedulingOptions,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    let (calendar, account) = writable_calendar(db, calendar_id)?;
    let patch = with_default_organizer(db, &account, None, patch)?;
    let ics = edit::create_patched_event(&patch, uid, now_ms).map_err(edit_error)?;
    let scheduler = Scheduler::new(db, &account, now_ms)?;
    let stored = scheduler.plan_create(uid, &ics, options)?;
    add_event(db, &calendar, uid, &stored, now_ms)
}

/// Changes an event, or one or all following meetings of a series, and tells
/// the guests. "All following" splits the series; the later part becomes an
/// event of its own with `split_uid`.
pub fn update_event(
    db: &Connection,
    object_id: i64,
    mut args: UpdateArgs,
    split_uid: &str,
    options: &SchedulingOptions,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let event = existing_event(db, object_id)?;
    let (calendar, account) = writable_calendar(db, event.calendar_id)?;
    args.patch = with_default_organizer(db, &account, Some(&event.ics), args.patch)?;
    let updated = update_ics(&event.ics, &args, now_ms, split_uid).map_err(edit_error)?;
    let scheduler = Scheduler::new(db, &account, now_ms)?;
    let occurrence = (args.scope == EditScope::This)
        .then_some(args.recurrence_id.as_deref())
        .flatten();
    let stored =
        scheduler.plan_update(&event.uid, &event.ics, &updated.ics, occurrence, options)?;
    repo::enqueue_update(db, &event, &calendar, &stored, now_ms)?;
    repo::materialize_instances(db, object_id, None)?;
    if let Some(SplitSeries { uid, ics }) = updated.created {
        let stored = scheduler.plan_create(&uid, &ics, options)?;
        add_event(db, &calendar, &uid, &stored, now_ms)?;
    }
    Ok(())
}

/// Deletes an event, or one or all following meetings of a series, and
/// cancels it for the guests. Returns the calendar it was in.
pub fn delete_event(
    db: &Connection,
    object_id: i64,
    scope: EditScope,
    recurrence_id: Option<&str>,
    options: &SchedulingOptions,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    let event = existing_event(db, object_id)?;
    let (calendar, account) = writable_calendar(db, event.calendar_id)?;
    let scheduler = Scheduler::new(db, &account, now_ms)?;
    let result =
        delete_from_ics(&event.ics, scope, recurrence_id, now_ms, false).map_err(edit_error)?;
    match result {
        DeleteResult::Delete => {
            if event.pending_op.as_deref() == Some("create") {
                // Never uploaded, so nobody was invited: cancel nothing.
                scheduler.drop_queued(&event.uid)?;
            } else {
                scheduler.plan_delete(&event.uid, &event.ics, None, options)?;
            }
            repo::enqueue_delete(db, &event, &calendar, now_ms)?;
        }
        DeleteResult::Update(ics) => {
            if let Some(part) = deleted_part(scope, recurrence_id) {
                scheduler.renew_queued(&event.uid, &ics, part)?;
                scheduler.plan_delete(&event.uid, &event.ics, Some(part), options)?;
            }
            repo::enqueue_update(db, &event, &calendar, &ics, now_ms)?;
            repo::materialize_instances(db, object_id, None)?;
        }
    }
    Ok(calendar.id)
}
