//! Outlook calendars, contacts, colleagues and free times over Microsoft
//! Graph. Events are kept as iCalendar text like those of any other server,
//! so the sync engine and its protection against lost edits stay the same.

mod change;
mod client;
mod event;
mod free_busy;
mod people;
mod recurrence;
mod write;
mod zones;

pub use change::Myself;
pub use client::GraphClient;
pub(crate) use people::sync_people;

pub const HOME_URL: &str = "https://graph.microsoft.com/v1.0/me/";
