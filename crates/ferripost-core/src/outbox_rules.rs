//! When a mail may leave the outbox.
//!
//! These are the only rules that decide whether a mail goes out, goes out
//! again or comes back to the user. They have no clock and no database, so
//! every case can be checked: the proofs at the end of this file cover all
//! inputs, and `ferripost-db` tests that its SQL follows [`OutboxState::after`].

use serde::{Deserialize, Serialize};

/// Where a mail in the outbox stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum OutboxState {
    /// Waits: the user can take it back.
    Pending,
    /// The worker has it. Written before the first byte goes out.
    Sending,
    Sent,
    /// The user took it back.
    Canceled,
    /// It did not go out, and its text is a draft again.
    Error,
    /// The server may have taken it. Only the user decides what happens next.
    Unknown,
}

/// What can happen to a mail in the outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum OutboxEvent {
    TakeBack,
    /// Its time to be taken back is set anew or ends now.
    Reschedule,
    Claim,
    /// Not delivered for certain, and there are attempts left.
    TryAgain,
    /// The mail never left this computer, because the server is out of reach.
    WaitForConnection,
    Delivered,
    Failed,
    /// The connection or the app broke off while the server had the mail.
    LostTrack,
    /// The user turned a mail of unknown fate into a draft.
    MakeDraft,
}

impl OutboxState {
    pub const ALL: [Self; 6] = [
        Self::Pending,
        Self::Sending,
        Self::Sent,
        Self::Canceled,
        Self::Error,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Canceled => "canceled",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }

    /// The state after `event`, or `None` when it must have no effect.
    pub fn after(self, event: OutboxEvent) -> Option<Self> {
        use OutboxEvent as Event;
        match (self, event) {
            (Self::Pending, Event::TakeBack) => Some(Self::Canceled),
            (Self::Pending, Event::Reschedule) => Some(Self::Pending),
            (Self::Pending, Event::Claim) => Some(Self::Sending),
            (Self::Sending, Event::TryAgain | Event::WaitForConnection) => Some(Self::Pending),
            (Self::Sending, Event::Failed) => Some(Self::Error),
            (Self::Sending, Event::LostTrack) => Some(Self::Unknown),
            // Also a mail of unknown fate whose copy turns up in Sent.
            (Self::Sending | Self::Unknown, Event::Delivered) => Some(Self::Sent),
            (Self::Unknown, Event::MakeDraft) => Some(Self::Error),
            _ => None,
        }
    }
}

/// How late a mail may go out on its own. One that is later was due while the
/// app was closed or the computer slept, when nobody could take it back, so it
/// waits until the user sees it.
pub const LATEST_START_MS: i64 = 120_000;

/// What a waiting mail does at a given time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// It can still be taken back.
    Waiting,
    Due,
    /// It missed its time and needs a new one.
    Overdue,
}

pub fn readiness(send_at_ms: i64, now_ms: i64) -> Readiness {
    if send_at_ms > now_ms {
        Readiness::Waiting
    } else if send_at_ms > now_ms.saturating_sub(LATEST_START_MS) {
        Readiness::Due
    } else {
        Readiness::Overdue
    }
}

/// Maximum send attempts (incl. the first) on transient errors.
pub const MAX_SEND_ATTEMPTS: i64 = 5;
/// Base retry delay (30 s, doubling per attempt).
pub const RETRY_BASE_MS: i64 = 30_000;

/// Backoff before the next attempt: 30 s, 60 s, 120 s, 240 s.
pub fn retry_delay_ms(attempts: i64) -> i64 {
    RETRY_BASE_MS << attempts.saturating_sub(1).clamp(0, 20)
}

/// How long a mail waits before the server is looked for again.
pub const CONNECTION_RETRY_MS: i64 = 30_000;

/// The delivery phase when a failure occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum DeliveryPhase {
    /// The server does not have the whole mail and must drop what it has.
    PreData,
    /// The end of the mail may have reached the server.
    PostData,
}

/// SMTP error classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum SendErrorKind {
    /// No connection to the server came about, so it has nothing of the mail.
    NoConnection,
    /// Not delivered, worth another try.
    Transient,
    /// Possibly delivered, so never sent again on its own.
    Unknown,
    /// Not delivered, and another try would end the same.
    Permanent,
}

/// Classifies a send error by the server's answer, if there was one.
pub fn classify_send_error(response_code: Option<u16>, phase: DeliveryPhase) -> SendErrorKind {
    match (response_code, phase) {
        (Some(400..=499), _) => SendErrorKind::Transient,
        (Some(500..=599), _) => SendErrorKind::Permanent,
        (_, DeliveryPhase::PostData) => SendErrorKind::Unknown,
        (None, DeliveryPhase::PreData) => SendErrorKind::Transient,
        (Some(_), DeliveryPhase::PreData) => SendErrorKind::Permanent,
    }
}

/// What happens to a mail after an attempt that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterFailure {
    /// It goes out once the server can be reached, however long that takes.
    WaitForConnection,
    TryAgain {
        delay_ms: i64,
    },
    /// It becomes a draft again.
    GiveUp,
    /// Only the user decides what happens next.
    LostTrack,
}

/// `attempts` includes the one that failed.
pub fn after_failure(kind: SendErrorKind, phase: DeliveryPhase, attempts: i64) -> AfterFailure {
    match (kind, phase) {
        (SendErrorKind::NoConnection, DeliveryPhase::PreData) => AfterFailure::WaitForConnection,
        (SendErrorKind::NoConnection, DeliveryPhase::PostData) | (SendErrorKind::Unknown, _) => {
            AfterFailure::LostTrack
        }
        (SendErrorKind::Transient, _) if attempts < MAX_SEND_ATTEMPTS => AfterFailure::TryAgain {
            delay_ms: retry_delay_ms(attempts),
        },
        (SendErrorKind::Transient | SendErrorKind::Permanent, _) => AfterFailure::GiveUp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_unknown_names_are_refused() {
        for state in OutboxState::ALL {
            assert_eq!(OutboxState::parse(state.as_str()), Some(state));
        }
        assert_eq!(OutboxState::parse("queued"), None);
    }

    #[test]
    fn a_mail_that_missed_its_time_waits_for_the_user() {
        let now = 1_000_000;
        assert_eq!(readiness(now + 1, now), Readiness::Waiting);
        assert_eq!(readiness(now, now), Readiness::Due);
        assert_eq!(readiness(now - LATEST_START_MS + 1, now), Readiness::Due);
        assert_eq!(readiness(now - LATEST_START_MS, now), Readiness::Overdue);
        assert_eq!(readiness(0, now), Readiness::Overdue);
    }

    #[test]
    fn retries_wait_longer_each_time() {
        let delays: Vec<i64> = (1..MAX_SEND_ATTEMPTS).map(retry_delay_ms).collect();
        assert_eq!(delays, [30_000, 60_000, 120_000, 240_000]);
    }

    #[test]
    fn only_a_missing_connection_is_waited_out() {
        use DeliveryPhase::{PostData, PreData};
        let last = MAX_SEND_ATTEMPTS;
        for (kind, phase, attempts, then) in [
            (
                SendErrorKind::NoConnection,
                PreData,
                last,
                AfterFailure::WaitForConnection,
            ),
            (
                SendErrorKind::NoConnection,
                PostData,
                1,
                AfterFailure::LostTrack,
            ),
            (
                SendErrorKind::Transient,
                PreData,
                last - 1,
                AfterFailure::TryAgain { delay_ms: 240_000 },
            ),
            (
                SendErrorKind::Transient,
                PreData,
                last,
                AfterFailure::GiveUp,
            ),
            (SendErrorKind::Permanent, PreData, 1, AfterFailure::GiveUp),
            (SendErrorKind::Unknown, PostData, 1, AfterFailure::LostTrack),
        ] {
            assert_eq!(after_failure(kind, phase, attempts), then, "{kind:?}");
        }
    }

    #[test]
    fn a_clear_answer_decides_and_silence_after_the_mail_is_unknown() {
        use DeliveryPhase::{PostData, PreData};
        for (code, phase, kind) in [
            (Some(451), PreData, SendErrorKind::Transient),
            (Some(451), PostData, SendErrorKind::Transient),
            (Some(550), PreData, SendErrorKind::Permanent),
            (Some(554), PostData, SendErrorKind::Permanent),
            (Some(354), PostData, SendErrorKind::Unknown),
            (Some(250), PreData, SendErrorKind::Permanent),
            (None, PreData, SendErrorKind::Transient),
            (None, PostData, SendErrorKind::Unknown),
        ] {
            assert_eq!(classify_send_error(code, phase), kind, "{code:?} {phase:?}");
        }
    }
}

/// Run with `cargo kani -p ferripost-core`. Each proof holds for every input,
/// not only for the ones a test tries.
#[cfg(kani)]
mod proofs {
    use super::*;

    /// Only a waiting mail can start to go out. In particular a mail that was
    /// taken back, sent or lost track of never does.
    #[kani::proof]
    fn only_a_waiting_mail_is_sent() {
        let state: OutboxState = kani::any();
        let event: OutboxEvent = kani::any();
        if state.after(event) == Some(OutboxState::Sending) {
            assert!(state == OutboxState::Pending && event == OutboxEvent::Claim);
        }
    }

    /// A mail that may be with the server never waits to be sent again,
    /// whatever happens and in whatever order.
    #[kani::proof]
    #[kani::unwind(7)]
    fn a_mail_that_may_be_out_never_goes_out_again() {
        let mut state: OutboxState = kani::any();
        kani::assume(matches!(state, OutboxState::Sent | OutboxState::Unknown));
        for _ in 0..6 {
            state = state.after(kani::any()).unwrap_or(state);
            assert!(!matches!(
                state,
                OutboxState::Pending | OutboxState::Sending
            ));
        }
    }

    /// The same for a mail the user took back.
    #[kani::proof]
    #[kani::unwind(7)]
    fn a_mail_taken_back_stays_back() {
        let mut state = OutboxState::Canceled;
        for _ in 0..6 {
            state = state.after(kani::any()).unwrap_or(state);
            assert!(state == OutboxState::Canceled);
        }
    }

    /// No clock value makes a mail go out early or unseen, or overflows.
    #[kani::proof]
    fn a_mail_goes_out_only_in_its_window() {
        let send_at: i64 = kani::any();
        let now: i64 = kani::any();
        if readiness(send_at, now) == Readiness::Due {
            assert!(send_at <= now);
            assert!(i128::from(now) - i128::from(send_at) < i128::from(LATEST_START_MS));
        }
    }

    #[kani::proof]
    fn the_retry_delay_is_bounded_and_grows() {
        let attempts: i64 = kani::any();
        let delay = retry_delay_ms(attempts);
        assert!(delay >= RETRY_BASE_MS && delay <= RETRY_BASE_MS << 20);
        if attempts < i64::MAX {
            assert!(retry_delay_ms(attempts + 1) >= delay);
        }
    }

    /// A mail is tried again only when the server refused it for now, or
    /// cannot have all of it.
    #[kani::proof]
    fn no_retry_after_silence_from_the_server() {
        let code: Option<u16> = kani::any();
        let phase: DeliveryPhase = kani::any();
        if classify_send_error(code, phase) == SendErrorKind::Transient {
            assert!(phase == DeliveryPhase::PreData || matches!(code, Some(400..=499)));
        }
    }

    /// Only a mail that the server has nothing of waits for the connection,
    /// and an answer of the server never counts as a missing connection.
    #[kani::proof]
    fn only_a_mail_that_never_left_waits_for_the_connection() {
        let kind: SendErrorKind = kani::any();
        let phase: DeliveryPhase = kani::any();
        if after_failure(kind, phase, kani::any()) == AfterFailure::WaitForConnection {
            assert!(kind == SendErrorKind::NoConnection && phase == DeliveryPhase::PreData);
        }
        assert!(classify_send_error(kani::any(), phase) != SendErrorKind::NoConnection);
    }

    /// A mail of unclear fate is never sent again, and all other tries end.
    #[kani::proof]
    fn tries_end_and_an_unclear_fate_stays_with_the_user() {
        let kind: SendErrorKind = kani::any();
        let phase: DeliveryPhase = kani::any();
        let attempts: i64 = kani::any();
        let then = after_failure(kind, phase, attempts);
        if kind == SendErrorKind::Unknown {
            assert!(then == AfterFailure::LostTrack);
        }
        if let AfterFailure::TryAgain { delay_ms } = then {
            assert!(kind == SendErrorKind::Transient && attempts < MAX_SEND_ATTEMPTS);
            assert!(delay_ms >= RETRY_BASE_MS);
        }
    }
}
