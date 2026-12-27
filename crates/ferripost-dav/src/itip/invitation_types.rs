//! What the mail view knows about an invitation: plain data for the cards.

use chrono::NaiveDate;

use super::{ItipMethod, Partstat};
use crate::calendar::ics::CalendarAttendee;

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

impl From<RsvpPartstat> for Partstat {
    fn from(answer: RsvpPartstat) -> Self {
        match answer {
            RsvpPartstat::Accepted => Self::Accepted,
            RsvpPartstat::Tentative => Self::Tentative,
            RsvpPartstat::Declined => Self::Declined,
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
    pub current: Option<EventTime>,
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
    /// Not from a guest of an event the user organizes.
    Untrusted,
    /// Names a guest as its sender, but that may be forged.
    Unverified,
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
    pub method: ItipMethod,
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
    /// CANCEL: nothing proves that the organizer sent this mail.
    pub sender_unverified: bool,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<NaiveDate>,
    pub end_day: Option<NaiveDate>,
    pub tzid: Option<String>,
    /// False: no usable zone, times assume this computer's zone.
    pub time_zone_known: bool,
    pub rrule: Option<String>,
    pub recurrence_id: Option<String>,
    pub attendee_count: usize,
    /// The first attendees (max. 20).
    pub attendees: Vec<CalendarAttendee>,
    /// The address the invitation went to, or the one chosen to answer with.
    pub my_address: Option<String>,
    /// Which of the user's addresses answers (REQUEST only).
    pub answer_as: Option<AnswerAs>,
    pub my_partstat: Option<String>,
    pub state: InvitationState,
    pub responded_partstat: Option<String>,
    /// A newer invitation/cancellation for the same event exists.
    pub outdated: bool,
    /// Event in the user's calendar (by UID).
    pub local_event: Option<LocalEventRef>,
    /// Where an event that is in no calendar yet can go. Those the user may
    /// not write to are listed as such.
    pub calendars: Vec<CalendarChoice>,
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
    /// The suggested calendar is the one this account's last answer went into.
    pub calendar_remembered: bool,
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

/// A calendar an invitation can go into.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarChoice {
    pub id: i64,
    pub name: String,
    pub read_only: bool,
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

/// The time an event or one meeting of a series has.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EventTime {
    pub start_utc: i64,
    pub end_utc: i64,
    pub all_day: bool,
}

/// Which of the user's addresses answers an invitation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AnswerAs {
    /// The address the answer goes out under; `None` when none is known.
    pub address: Option<String>,
    /// That address is one of the invitation's guests.
    pub invited: bool,
    /// The guest address this mail was sent to, when no guest is the user (a
    /// list, an alias).
    pub through: Option<String>,
    /// The user's addresses that can answer, the invited ones first.
    pub choices: Vec<String>,
}
