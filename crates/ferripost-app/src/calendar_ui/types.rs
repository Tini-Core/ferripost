//! Calendar and invitation view models.

use chrono::NaiveDate;

/// One calendar account (CalDAV server connection).
#[derive(Clone, Debug, Default)]
pub struct CalendarAccountSummary {
    pub id: i64,
    pub name: String,
    pub state: CalendarAccountState,
    pub auto_schedule: bool,
}

/// Sync state of a calendar account.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CalendarAccountState {
    #[default]
    Idle,
    Connecting,
    Syncing,
    Error,
    NeedsReauth,
    Off,
}

/// One calendar of an account (a CalDAV collection).
#[derive(Clone, Debug, Default)]
pub struct CalendarSummary {
    pub organizer: Option<String>,
    pub id: i64,
    pub account_id: i64,
    pub display_name: String,
    /// `#RRGGBB` (user color over server color) or `None`.
    pub color: Option<String>,
    pub read_only: bool,
    pub visible: bool,
    pub order: i64,
    /// Component types, e.g. `["VEVENT"]`.
    pub components: Vec<String>,
}

impl CalendarSummary {
    /// Whether this calendar holds events (VEVENT).
    pub fn holds_events(&self) -> bool {
        self.components.iter().any(|c| c == "VEVENT")
    }
}

/// One attendee of an event.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarAttendee {
    pub email: String,
    pub name: Option<String>,
    pub role: String,
    pub partstat: String,
    pub rsvp: bool,
}

impl CalendarAttendee {
    /// A newly invited guest.
    pub fn new(email: String, name: Option<String>) -> Self {
        Self {
            email,
            name,
            role: "REQ-PARTICIPANT".to_owned(),
            partstat: "NEEDS-ACTION".to_owned(),
            rsvp: true,
        }
    }
}

/// One occurrence within a time range (list/grid view).
#[derive(Clone, Debug, Default)]
pub struct CalendarInstance {
    /// Stable key: `{object_id}:{recurrence_id ?? ''}`.
    pub key: String,
    pub object_id: i64,
    pub calendar_id: i64,
    /// Original start of this occurrence; `None` = not recurring.
    pub recurrence_id: Option<String>,
    /// UTC milliseconds.
    pub start_utc: i64,
    pub end_utc: i64,
    pub all_day: bool,
    /// All-day span: `start_day` inclusive, `end_day` exclusive.
    pub start_day: Option<NaiveDate>,
    pub end_day: Option<NaiveDate>,
    pub summary: String,
    pub location: Option<String>,
    pub status: Option<String>,
    pub recurring: bool,
    pub is_override: bool,
    /// Local change not yet on the server.
    pub pending: bool,
    pub read_only: bool,
}

impl CalendarInstance {
    /// The instance key (`instanceKey`).
    pub fn instance_key(object_id: i64, recurrence_id: Option<&str>) -> String {
        format!("{object_id}:{}", recurrence_id.unwrap_or(""))
    }

    /// Whether this instance was drawn from the Declined list.
    pub fn is_declined(&self) -> bool {
        self.status.as_deref() == Some("DECLINED")
    }

    /// Whether the event is cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.status.as_deref() == Some("CANCELLED")
    }
}

/// The editable form of an event (port of `EventForm`).
#[derive(Clone, Debug)]
pub struct EventForm {
    pub summary: String,
    pub location: String,
    pub description: String,
    /// Video call address (https), empty for none.
    pub conference: String,
    pub all_day: bool,
    /// `YYYY-MM-DD`.
    pub start_date: NaiveDate,
    /// `HH:mm` (unused for all-day).
    pub start_time: String,
    /// Inclusive for all-day.
    pub end_date: NaiveDate,
    pub end_time: String,
    /// IANA time zone of the wall times; `None` = floating (no zone).
    pub tzid: Option<String>,
    pub calendar_id: Option<i64>,
    pub rec: crate::calendar_ui::rrule::RecurrenceSpec,
    /// Non-representable rule: original text, kept unchanged.
    pub rec_custom: Option<String>,
    pub alarm: crate::calendar_ui::rrule::AlarmChoice,
    pub transparency: Transparency,
}

/// Busy/free representation of an event.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Transparency {
    #[default]
    Opaque,
    Transparent,
}

/// What an edit/delete applies to on a recurring event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarEditScope {
    This,
    Following,
    All,
}

/// The editor target (what the editor shows).
#[derive(Clone, Debug)]
pub enum EditorTarget {
    /// An existing event (object ID + optional recurrence ID).
    Existing {
        object_id: i64,
        recurrence_id: Option<String>,
    },
    /// A new event from a form draft.
    New { form: Box<EventForm>, rev: u64 },
}

/// Quick-create popover: time window plus the slot's screen position.
#[derive(Clone, Debug)]
pub struct QuickSlot {
    pub start_ms: i64,
    pub end_ms: i64,
    pub all_day: bool,
}

/// A pending delete confirmation.
#[derive(Clone, Debug)]
pub struct DeleteTarget {
    pub object_id: i64,
    pub recurrence_id: Option<String>,
    pub recurring: bool,
    pub summary: String,
    /// How many guests a cancellation would tell; `None` when there is nobody
    /// to tell or the server does it.
    pub guests: Option<usize>,
    pub notify: bool,
}

/// An entry of the Declined list.
#[derive(Clone, Debug, Default)]
pub struct DeclinedEvent {
    pub id: i64,
    pub uid: String,
    pub recurrence_id: Option<String>,
    pub summary: Option<String>,
    pub organizer_email: Option<String>,
    pub organizer_name: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<NaiveDate>,
    pub end_day: Option<NaiveDate>,
    pub repeats: bool,
    pub declined_at: i64,
    /// A Restore inside its undo window.
    pub pending: Option<DeclinedPending>,
    pub restore_error: Option<String>,
}

/// A held restore answer (undo window).
#[derive(Clone, Debug)]
pub struct DeclinedPending {
    pub partstat: Option<RsvpPartstat>,
    pub sends_at: i64,
}

// What the invitation cards show comes ready from the invitation tables.
pub use ferripost_dav::itip::{
    CalendarChoice, CounterProposal, CounterStatus, DayStripData, DayStripEvent,
    EventSuggestionView, InvitationChangeField, InvitationConference, InvitationPending,
    InvitationState, InvitationView, ItipMethod as InvitationMethod, KeptInvitation, LocalEventRef,
    MyProposal, NewerInvite, NextOccurrence, OccurrenceAnswer, PreviousValues, ReplyError,
    ReplyInfo, RsvpPartstat, WeekStripData, WeekStripDay, WeekStripEvent,
};
