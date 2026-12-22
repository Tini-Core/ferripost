//! Calendar: RFC 5545 parsing/editing, DST-safe recurrence, storage, sync,
//! and the cached alarm scheduler.

pub mod edit;
mod failed_creates;
pub mod ics;
mod join_link;
pub mod push;
pub mod recurrence;
mod recurrence_expand;
mod reminders;
pub mod repo;
pub mod sync;
pub mod tz;
mod vtimezone;

pub use edit::{
    DeleteResult, EditError, EditScope, EventPatch, EventTimePatch, PatchAttendee, PatchOrganizer,
    UpdateArgs, UpdateResult, create_event_ics, delete_from_ics, https_address, update_ics,
};
pub use ics::{
    CalendarAlarm, CalendarAttendee, Component, EventTimes, IcsError, ObjectFields, PRODID,
    Property, TimeInfo, escape_text, extract_object_fields, mailto_address, parse_calendar,
    read_alarms, read_attendees, read_time, recurrence_id_of, recurrence_id_to_utc_ms,
    serialize_calendar, split_components, unescape_text,
};
pub use join_link::{conference_fields, conference_link, join_link, own_hosts, stored_join_link};
pub use recurrence::{
    ExpandOptions, MAX_ITERATIONS, MAX_OCCURRENCES, Occurrence, Recur, expand_resource,
};
pub use reminders::{ReminderNotice, take_due_reminders};
pub use repo::{CalAccountRow, CalObjectRow, CalendarRow, PendingOpRow, RepoError};
pub use tz::{DAY_MS, Wall, Zone, time_zone_names};
pub use vtimezone::zone_name;
