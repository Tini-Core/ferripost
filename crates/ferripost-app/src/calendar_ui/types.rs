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

/// An RSVP answer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RsvpPartstat {
    #[default]
    Accepted,
    Tentative,
    Declined,
}

impl RsvpPartstat {
    /// The wire value (`ACCEPTED`/`TENTATIVE`/`DECLINED`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "ACCEPTED",
            Self::Tentative => "TENTATIVE",
            Self::Declined => "DECLINED",
        }
    }

    /// Parse a wire value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ACCEPTED" => Some(Self::Accepted),
            "TENTATIVE" => Some(Self::Tentative),
            "DECLINED" => Some(Self::Declined),
            _ => None,
        }
    }
}

/// The iMIP method of an invitation mail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InvitationMethod {
    #[default]
    Request,
    Cancel,
    Reply,
    Counter,
    DeclineCounter,
    Add,
    Refresh,
    Publish,
}

impl InvitationMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "REQUEST",
            Self::Cancel => "CANCEL",
            Self::Reply => "REPLY",
            Self::Counter => "COUNTER",
            Self::DeclineCounter => "DECLINECOUNTER",
            Self::Add => "ADD",
            Self::Refresh => "REFRESH",
            Self::Publish => "PUBLISH",
        }
    }
}

/// What changed against the previous invitation version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvitationChangeField {
    Time,
    Repeat,
    Summary,
    Location,
    Description,
    Conference,
}

/// The processing state of an invitation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InvitationState {
    #[default]
    New,
    Responded,
    Removed,
    ReplyApplied,
    ReplyIgnored,
    Ignored,
    CounterAccepted,
    CounterKept,
}

/// A held answer inside its undo window.
#[derive(Clone, Debug)]
pub struct InvitationPending {
    pub partstat: RsvpPartstat,
    pub sends_at: i64,
    /// The answer is for this one meeting of the series only.
    pub occurrence: Option<String>,
}

/// One day of the week strip.
#[derive(Clone, Debug, Default)]
pub struct WeekStripDay {
    pub day: NaiveDate,
    pub in_event: bool,
    pub count: usize,
    pub events: Vec<WeekStripEvent>,
}

/// One event in a week-strip day.
#[derive(Clone, Debug, Default)]
pub struct WeekStripEvent {
    pub summary: String,
    pub start_utc: i64,
    pub all_day: bool,
}

/// The user's hours around a timed event (day strip).
#[derive(Clone, Debug, Default)]
pub struct DayStripData {
    pub start_utc: i64,
    pub end_utc: i64,
    pub events: Vec<DayStripEvent>,
}

/// One event in the day strip.
#[derive(Clone, Debug, Default)]
pub struct DayStripEvent {
    pub summary: String,
    pub start_utc: i64,
    pub end_utc: i64,
    pub clash: bool,
}

/// The user's days around an all-day event (week strip).
#[derive(Clone, Debug, Default)]
pub struct WeekStripData {
    pub days: Vec<WeekStripDay>,
    pub days_beyond: usize,
}

/// A conference (video-call) link of an invitation.
#[derive(Clone, Debug, Default)]
pub struct InvitationConference {
    pub url: String,
    /// The service's name on a known meeting service (only then a Join button).
    pub provider: Option<String>,
    /// Found in the place or notes, not in a field made for it.
    pub from_text: bool,
}

/// A guest's counter-proposal (COUNTER) on an event the user organizes.
#[derive(Clone, Debug, Default)]
pub struct CounterProposal {
    pub status: CounterStatus,
    pub proposer_email: String,
    pub proposer_name: Option<String>,
    pub comment: Option<String>,
    /// The event's time as it stands now.
    pub current: Option<(i64, i64)>,
    pub guest_count: usize,
    pub decided_at: Option<i64>,
}

/// The status of a counter-proposal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CounterStatus {
    #[default]
    Open,
    Outdated,
    Accepted,
    Kept,
    Untrusted,
    Series,
}

/// The organizer keeps the time (DECLINECOUNTER).
#[derive(Clone, Debug, Default)]
pub struct KeptInvitation {
    pub trusted: bool,
    pub comment: Option<String>,
    pub invitation_id: Option<i64>,
    pub my_partstat: Option<String>,
}

/// Everything the invitation card renders (port of `InvitationView`).
#[derive(Clone, Debug, Default)]
pub struct InvitationView {
    pub id: i64,
    pub message_id: i64,
    pub method: InvitationMethod,
    pub uid: String,
    pub sequence: i64,
    pub summary: Option<String>,
    pub location: Option<String>,
    /// Plain text, truncated.
    pub description: Option<String>,
    pub organizer_email: Option<String>,
    pub organizer_name: Option<String>,
    /// Mail sender is not the organizer.
    pub sender_mismatch: bool,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<NaiveDate>,
    pub end_day: Option<NaiveDate>,
    /// False: no usable zone, times assume this computer's zone.
    pub time_zone_known: bool,
    pub rrule: Option<String>,
    pub recurrence_id: Option<String>,
    pub attendee_count: usize,
    /// The first attendees (max. 20).
    pub attendees: Vec<CalendarAttendee>,
    pub my_partstat: Option<String>,
    pub state: InvitationState,
    pub responded_partstat: Option<String>,
    /// A newer invitation/cancellation for the same event exists.
    pub outdated: bool,
    /// Event in the user's calendar (by UID).
    pub local_event: Option<LocalEventRef>,
    /// Suggested target calendar for "Accept".
    pub suggested_calendar_id: Option<i64>,
    /// Server handles the reply itself (auto-schedule).
    pub server_handles_reply: bool,
    /// REPLY: who replied and how.
    pub reply: Option<ReplyInfo>,
    pub conference: Option<InvitationConference>,
    /// What this version changed against the one before it.
    pub changes: Vec<InvitationChangeField>,
    /// The earlier values of what changed.
    pub previous: Option<PreviousValues>,
    /// The time or repetition changed after the user answered.
    pub needs_new_answer: bool,
    /// This update from the verified organizer is already in the calendar.
    pub auto_applied: bool,
    /// The user's hours around the event (timed events only).
    pub day: Option<DayStripData>,
    /// The user's days around an all-day event.
    pub week: Option<WeekStripData>,
    /// An answer inside its undo window.
    pub pending: Option<InvitationPending>,
    /// The held answer could not be carried out.
    pub answer_error: Option<String>,
    /// The reply mail did not reach the organizer.
    pub reply_error: Option<ReplyError>,
    /// The reply mail is still waiting to be sent.
    pub reply_queued: bool,
    pub responded_at: Option<i64>,
    /// The last answer was given without telling the organizer.
    pub responded_silent: bool,
    /// One meeting of a series whose series is not in the calendar.
    pub series_missing: bool,
    /// Entry in the Declined list, when the event is there.
    pub declined_id: Option<i64>,
    /// The next meeting of a series that is in the calendar.
    pub next_occurrence: Option<NextOccurrence>,
    /// Coming meetings answered differently from the series.
    pub occurrence_answers: Vec<OccurrenceAnswer>,
    /// COUNTER for an event the user organizes.
    pub counter: Option<CounterProposal>,
    /// REQUEST: the time the user proposed to the organizer.
    pub my_proposal: Option<MyProposal>,
    /// REQUEST: the user can propose another time.
    pub can_propose: bool,
    /// DECLINECOUNTER: the organizer keeps the time.
    pub kept: Option<KeptInvitation>,
    /// Mail with the newest version, when this one is out of date.
    pub newer: Option<NewerInvite>,
}

/// A reference to the event in the user's calendar.
#[derive(Clone, Debug, Default)]
pub struct LocalEventRef {
    pub object_id: i64,
    pub calendar_id: i64,
    pub calendar_name: String,
    pub my_partstat: Option<String>,
    pub recurrence_id: Option<String>,
}

/// REPLY info: who replied and how.
#[derive(Clone, Debug, Default)]
pub struct ReplyInfo {
    pub email: String,
    pub name: Option<String>,
    pub partstat: String,
}

/// The earlier values of what changed.
#[derive(Clone, Debug, Default)]
pub struct PreviousValues {
    pub summary: Option<String>,
    pub location: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
}

/// A reply delivery failure.
#[derive(Clone, Debug, Default)]
pub struct ReplyError {
    /// The mail server refused the reply; false: it could not be sent at all.
    pub rejected: bool,
    pub code: Option<String>,
    pub reason: Option<String>,
}

/// The next meeting of a series in the calendar.
#[derive(Clone, Debug, Default)]
pub struct NextOccurrence {
    pub recurrence_id: String,
    pub start_utc: i64,
    pub end_utc: i64,
    pub all_day: bool,
    pub start_day: Option<NaiveDate>,
}

/// One meeting of a series answered differently.
#[derive(Clone, Debug, Default)]
pub struct OccurrenceAnswer {
    pub recurrence_id: String,
    pub start_utc: i64,
    pub partstat: RsvpPartstat,
}

/// The user's own proposal to the organizer.
#[derive(Clone, Debug, Default)]
pub struct MyProposal {
    pub start_utc: i64,
    pub end_utc: i64,
    pub at: i64,
    pub comment: Option<String>,
}

/// A newer invitation for the same event.
#[derive(Clone, Debug, Default)]
pub struct NewerInvite {
    pub message_id: i64,
    pub received_at: Option<i64>,
    pub thread_key: String,
}

/// An AI-extracted event suggestion from a mail.
#[derive(Clone, Debug, Default)]
pub struct EventSuggestionView {
    pub id: i64,
    pub message_id: i64,
    pub title: String,
    pub all_day: bool,
    /// Wall time `YYYY-MM-DDTHH:mm:ss`, or `YYYY-MM-DD` for all-day.
    pub start_local: String,
    /// EXCLUSIVE for all-day.
    pub end_local: String,
    pub tzid: Option<String>,
    pub location: Option<String>,
    pub link: Option<String>,
    pub kind: SuggestionKind,
    pub confidence: f64,
    pub state: SuggestionState,
    pub object_id: Option<i64>,
    /// Default calendar for creating (`None` = no writable calendar).
    pub calendar_id: Option<i64>,
}

/// Whether the suggestion was proposed or confirmed in the mail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SuggestionKind {
    #[default]
    Proposed,
    Confirmed,
}

/// The state of an event suggestion.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SuggestionState {
    #[default]
    New,
    Accepted,
}
