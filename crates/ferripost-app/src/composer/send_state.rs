//! Send pipeline state.
//!
//! [`SendQueueState`] is the undo-send state machine: a countdown window
//! during which the send can be cancelled, optimistic sent echoes for the
//! `Sent` list, deferred reply-thread archiving until the mail actually goes
//! out, undo restoration back into the reply or compose view, and error
//! recovery. Pure and deterministic — time comes in as parameters.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;

/// Composer activity (port of `CompMode`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerPhase {
    Idle,
    Listening,
    Transcribing,
    Drafting,
    Ready,
    Sending,
}

/// Default undo-send window in seconds (setting `compose.undoSeconds`).
pub const UNDO_SEND_DEFAULT_SECS: u64 = 30;
/// The setting is clamped to this maximum (port of `undoSeconds()`).
pub const UNDO_SEND_MAX_SECS: u64 = 120;

/// Port of `undoSeconds()`: default 30 s, clamped to 0..=120 s.
pub fn undo_send_window(setting: Option<u64>) -> Duration {
    Duration::from_secs(
        setting
            .unwrap_or(UNDO_SEND_DEFAULT_SECS)
            .min(UNDO_SEND_MAX_SECS),
    )
}

/// How long a sent echo stays in the list before it is dropped (fallback
/// timer in case the server copy never arrives).
pub const SENT_ECHO_DROP: Duration = Duration::from_secs(90);
pub const ERROR_ECHO_DROP: Duration = Duration::from_secs(10);
pub const UNKNOWN_ECHO_DROP: Duration = Duration::from_secs(60);

/// Lifecycle state of an optimistic sent echo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EchoState {
    Pending,
    Sending,
    Sent,
    Error,
    Unknown,
}

/// Optimistic placeholder in the Sent list until the server copy is synced.
#[derive(Clone, Debug)]
pub struct SentEcho {
    pub outbox_id: i64,
    pub account_id: i64,
    pub subject: String,
    pub to_names: Vec<String>,
    pub date: SystemTime,
    pub state: EchoState,
}

/// A reply thread whose archiving is deferred until the send really goes out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedArchive {
    pub thread_key: String,
    pub message_ids: Vec<i64>,
}

/// A draft handed back on undo or error recovery (port of the outbox draft:
/// always resolved, ready to load back into the reply or compose view).
/// `Debug` is hand-redacted: recipients, Bcc and body text are message
/// content and must never appear in diagnostics (ARCHITECTURE.md).
#[derive(Clone, Default, Eq, PartialEq)]
pub struct RestoredDraft {
    /// Reply context: the thread key to select; `None` for a new message.
    pub thread_key: Option<String>,
    pub account_id: Option<i64>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text_body: String,
    pub html_body: String,
    /// Attachment keys of the session slot to restore.
    pub attachment_keys: Vec<String>,
}

impl std::fmt::Debug for RestoredDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoredDraft")
            .field("thread_key", &self.thread_key)
            .field("account_id", &self.account_id)
            .field("to", &format!("<{} recipients>", self.to.len()))
            .field("cc", &format!("<{} recipients>", self.cc.len()))
            .field("bcc", &format!("<{} recipients>", self.bcc.len()))
            .field("subject", &self.subject)
            .field("text_body", &format!("<{} chars>", self.text_body.len()))
            .field("html_body", &format!("<{} chars>", self.html_body.len()))
            .field("attachment_keys", &self.attachment_keys)
            .finish()
    }
}

/// One queued send with its undo window. `Debug` is hand-redacted: sender,
/// recipients and the draft body are message content.
#[derive(Clone)]
pub struct PendingSend {
    pub outbox_id: i64,
    pub send_at: SystemTime,
    pub account_id: i64,
    /// Sender address — for the countdown toast and send confirmation.
    pub from_addr: String,
    pub subject: String,
    pub to: Vec<String>,
    /// Reply context: archive the thread only after the actual send.
    pub archive: Option<StagedArchive>,
    /// The draft handed back on undo or error recovery. Required: a send
    /// queued without a draft would restore an empty composer on cancel.
    pub draft: RestoredDraft,
}

impl std::fmt::Debug for PendingSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingSend")
            .field("outbox_id", &self.outbox_id)
            .field("send_at", &self.send_at)
            .field("account_id", &self.account_id)
            .field("from_addr", &"<redacted>")
            .field("subject", &self.subject)
            .field("to", &format!("<{} recipients>", self.to.len()))
            .field("archive", &self.archive)
            .field("draft", &self.draft)
            .finish()
    }
}

/// The outcome of cancelling a queued send.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CancelResult {
    /// Undo succeeded inside the window: restore this draft into the reply
    /// or compose view.
    Undone(Box<RestoredDraft>),
    /// The undo window had already expired; the mail goes out.
    TooLate,
    /// No such pending send.
    Unknown,
}

/// What error recovery hands back to the UI.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ErrorRecovery {
    /// The reply thread to show again (draft kept, loads back on open).
    pub thread_key: Option<String>,
    pub draft: Option<RestoredDraft>,
}

/// The undo-send queue: one pending send, optimistic echoes, staged archives.
#[derive(Default)]
pub struct SendQueueState {
    pending: Option<PendingSend>,
    echoes: Vec<SentEcho>,
    staged_archives: HashMap<i64, StagedArchive>,
    hidden_threads: HashSet<String>,
}

impl SendQueueState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pending(&self) -> Option<&PendingSend> {
        self.pending.as_ref()
    }

    pub fn echoes(&self) -> &[SentEcho] {
        &self.echoes
    }

    /// Threads hidden while their reply send is still undoable.
    pub fn is_thread_hidden(&self, thread_key: &str) -> bool {
        self.hidden_threads.contains(thread_key)
    }

    /// Remaining undo window for the pending send (`None` when none is
    /// pending or the window has expired).
    pub fn undo_remaining(&self, now: SystemTime) -> Option<Duration> {
        let send = self.pending.as_ref()?;
        send.send_at.duration_since(now).ok()
    }

    /// Queues a send: stages the deferred archive (the thread is only hidden,
    /// not archived), prepends the optimistic echo and starts the window.
    pub fn begin(&mut self, send: PendingSend, now: SystemTime) {
        if let Some(archive) = &send.archive {
            self.staged_archives.insert(send.outbox_id, archive.clone());
            self.hidden_threads.insert(archive.thread_key.clone());
        }
        self.echoes.insert(
            0,
            SentEcho {
                outbox_id: send.outbox_id,
                account_id: send.account_id,
                subject: send.subject.clone(),
                to_names: send.to.clone(),
                date: now,
                state: EchoState::Pending,
            },
        );
        self.pending = Some(send);
    }

    /// Cancels the pending send inside the undo window: drops the echo,
    /// unstages the deferred archive (the thread reappears) and hands the
    /// draft back for restoration into the reply or compose view.
    pub fn cancel(&mut self, outbox_id: i64, now: SystemTime) -> CancelResult {
        let Some(send) = self.pending.take() else {
            return CancelResult::Unknown;
        };
        if send.outbox_id != outbox_id {
            self.pending = Some(send);
            return CancelResult::Unknown;
        }
        if now >= send.send_at {
            self.pending = Some(send);
            return CancelResult::TooLate;
        }
        self.drop_echo(outbox_id);
        self.unstage_archive(outbox_id);
        CancelResult::Undone(Box::new(send.draft))
    }

    /// The send really went out: marks the echo sent and returns the staged
    /// archive so the caller performs it now (deferred until actual send).
    pub fn mark_sent(&mut self, outbox_id: i64) -> Option<StagedArchive> {
        self.set_echo_state(outbox_id, EchoState::Sent);
        self.staged_archives.remove(&outbox_id).inspect(|staged| {
            self.hidden_threads.remove(&staged.thread_key);
        })
    }

    /// The send failed: shows the thread again and hands back the recovery
    /// info (the saved draft is kept and loads back on open).
    pub fn mark_error(&mut self, outbox_id: i64) -> ErrorRecovery {
        self.set_echo_state(outbox_id, EchoState::Error);
        let staged = self.unstage_archive(outbox_id);
        let draft = self
            .pending
            .as_ref()
            .filter(|send| send.outbox_id == outbox_id)
            .map(|send| send.draft.clone());
        ErrorRecovery {
            thread_key: staged.map(|s| s.thread_key),
            draft,
        }
    }

    /// The outcome is uncertain: shows the thread again but does not
    /// automatically resend anything — the user checks the Sent folder.
    pub fn mark_unknown(&mut self, outbox_id: i64) {
        self.set_echo_state(outbox_id, EchoState::Unknown);
        self.unstage_archive(outbox_id);
    }

    /// Resolves staging without archiving (undo or send error): the thread
    /// becomes visible again.
    fn unstage_archive(&mut self, outbox_id: i64) -> Option<StagedArchive> {
        let staged = self.staged_archives.remove(&outbox_id)?;
        self.hidden_threads.remove(&staged.thread_key);
        Some(staged)
    }

    pub fn set_echo_state(&mut self, outbox_id: i64, state: EchoState) {
        for echo in &mut self.echoes {
            if echo.outbox_id == outbox_id {
                echo.state = state;
            }
        }
    }

    /// The fallback drop delay for an echo state (`None` for transient
    /// states that wait for the server copy).
    pub fn echo_drop_delay(state: EchoState) -> Option<Duration> {
        match state {
            EchoState::Sent => Some(SENT_ECHO_DROP),
            EchoState::Error => Some(ERROR_ECHO_DROP),
            EchoState::Unknown => Some(UNKNOWN_ECHO_DROP),
            EchoState::Pending | EchoState::Sending => None,
        }
    }

    pub fn drop_echo(&mut self, outbox_id: i64) {
        self.echoes.retain(|echo| echo.outbox_id != outbox_id);
    }

    /// Clears the pending marker once the lifecycle finished.
    pub fn clear(&mut self, outbox_id: i64) {
        if self
            .pending
            .as_ref()
            .is_some_and(|send| send.outbox_id == outbox_id)
        {
            self.pending = None;
        }
    }
}

/// A row of the Sent list, for echo confirmation.
#[derive(Clone, Debug)]
pub struct SentListItem {
    pub account_id: i64,
    pub date: SystemTime,
    pub subject: Option<String>,
}

/// Strips leading `Re:`/`Aw:`/`Fwd:`/`WG:` prefixes (any number), trims and
/// lowercases — replies match the aggregated thread subject.
fn normalize_subject(subject: &str) -> String {
    let mut rest = subject.trim().to_lowercase();
    loop {
        let stripped = ["re:", "aw:", "fwd:", "fw:", "wg:"]
            .iter()
            .find_map(|prefix| {
                rest.strip_prefix(prefix)
                    .map(|after| after.trim_start().to_owned())
            });
        match stripped {
            Some(after) => rest = after,
            None => break,
        }
    }
    rest.trim().to_owned()
}

/// Detects the server-synced copy of an echo in the Sent list: same account,
/// date not before sending (60 s slack), same normalized subject.
pub fn echo_confirmed_by(echo: &SentEcho, item: &SentListItem) -> bool {
    if echo.state != EchoState::Sent {
        return false;
    }
    if item.account_id != echo.account_id {
        return false;
    }
    let earliest = echo.date.checked_sub(Duration::from_secs(60));
    if earliest.is_some_and(|earliest| item.date < earliest) {
        return false;
    }
    normalize_subject(item.subject.as_deref().unwrap_or("")) == normalize_subject(&echo.subject)
}

/// Words that announce an attachment (DE+EN). Matched on the user's own
/// lines only (quoted and forwarded history is skipped), so a quoted "see
/// attachment" never triggers the reminder. Port of `mentionsAttachment`.
static ATTACHMENT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(attached|attachment|attachments|enclosed|anbei|angehängt|anhang|anhänge|im anhang|beigefügt)\b")
        .expect("valid attachment words regex")
});

/// A line that starts quoted/forwarded history; the scan stops there.
static QUOTE_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(-{2,}\s*(forwarded message|weitergeleitete nachricht|original message|ursprüngliche nachricht)|on .+ wrote:|am .+ schrieb .+:)")
        .expect("valid quote start regex")
});

/// Does the user's own text mention an attachment? Drives the
/// "you mentioned an attachment — send anyway?" guard before sending.
pub fn mentions_attachment(text: &str) -> bool {
    for raw in text.split('\n') {
        let line = raw.trim();
        if QUOTE_START.is_match(line) {
            break;
        }
        if line.starts_with('>') {
            continue;
        }
        if ATTACHMENT_WORDS.is_match(line) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A representable base time (UNIX_EPOCH minus offsets would panic).
    fn t0() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)
    }

    fn send(outbox_id: i64, with_archive: bool) -> PendingSend {
        PendingSend {
            outbox_id,
            send_at: t0() + Duration::from_secs(30),
            account_id: 1,
            from_addr: "ferris@ferripost.example".to_owned(),
            subject: "Re: Plan".to_owned(),
            to: vec!["lena@ferripost.example".to_owned()],
            archive: with_archive.then(|| StagedArchive {
                thread_key: "thread-1".to_owned(),
                message_ids: vec![11, 12],
            }),
            draft: RestoredDraft {
                thread_key: with_archive.then(|| "thread-1".to_owned()),
                account_id: Some(1),
                to: vec!["lena@ferripost.example".to_owned()],
                subject: "Re: Plan".to_owned(),
                text_body: "Antwort".to_owned(),
                ..RestoredDraft::default()
            },
        }
    }

    #[test]
    fn undo_window_defaults_and_clamps() {
        assert_eq!(undo_send_window(None), Duration::from_secs(30));
        assert_eq!(undo_send_window(Some(5)), Duration::from_secs(5));
        assert_eq!(undo_send_window(Some(0)), Duration::from_secs(0));
        assert_eq!(undo_send_window(Some(500)), Duration::from_secs(120));
    }

    #[test]
    fn undo_restores_draft_and_cancels_deferred_archive() {
        let mut queue = SendQueueState::new();
        queue.begin(send(7, true), t0());
        assert!(queue.is_thread_hidden("thread-1"));
        assert_eq!(queue.echoes().len(), 1);
        assert_eq!(
            queue.undo_remaining(t0() + Duration::from_secs(10)),
            Some(Duration::from_secs(20))
        );

        let result = queue.cancel(7, t0() + Duration::from_secs(10));
        let CancelResult::Undone(draft) = result else {
            panic!("expected Undone");
        };
        assert_eq!(draft.text_body, "Antwort");
        assert_eq!(draft.thread_key.as_deref(), Some("thread-1"));
        // The deferred archive is cancelled: the thread reappears and no
        // archiving happens when the (cancelled) send would have completed.
        assert!(!queue.is_thread_hidden("thread-1"));
        assert!(queue.echoes().is_empty());
        assert_eq!(queue.mark_sent(7), None);
        assert!(queue.pending().is_none());
    }

    #[test]
    fn cancel_after_window_is_too_late() {
        let mut queue = SendQueueState::new();
        queue.begin(send(7, true), t0());
        assert_eq!(
            queue.cancel(7, t0() + Duration::from_secs(30)),
            CancelResult::TooLate
        );
        assert_eq!(queue.cancel(99, t0()), CancelResult::Unknown);
        // Still pending: the mail goes out and archives the thread.
        assert!(queue.is_thread_hidden("thread-1"));
        let staged = queue.mark_sent(7).expect("staged archive");
        assert_eq!(staged.thread_key, "thread-1");
        assert!(!queue.is_thread_hidden("thread-1"));
        assert_eq!(queue.echoes()[0].state, EchoState::Sent);
    }

    #[test]
    fn error_recovers_thread_and_draft() {
        let mut queue = SendQueueState::new();
        queue.begin(send(7, true), t0());
        let recovery = queue.mark_error(7);
        assert_eq!(recovery.thread_key.as_deref(), Some("thread-1"));
        assert_eq!(recovery.draft.expect("draft").text_body, "Antwort");
        assert!(!queue.is_thread_hidden("thread-1"));
        assert_eq!(queue.echoes()[0].state, EchoState::Error);
        assert_eq!(
            SendQueueState::echo_drop_delay(EchoState::Error),
            Some(ERROR_ECHO_DROP)
        );
    }

    #[test]
    fn unknown_shows_thread_without_resend() {
        let mut queue = SendQueueState::new();
        queue.begin(send(7, true), t0());
        queue.mark_unknown(7);
        assert!(!queue.is_thread_hidden("thread-1"));
        assert_eq!(queue.echoes()[0].state, EchoState::Unknown);
        assert_eq!(
            SendQueueState::echo_drop_delay(EchoState::Unknown),
            Some(UNKNOWN_ECHO_DROP)
        );
        assert_eq!(SendQueueState::echo_drop_delay(EchoState::Pending), None);
    }

    #[test]
    fn attachment_mention_detector_de_and_en() {
        assert!(mentions_attachment("Siehe Anhang"));
        assert!(mentions_attachment("Die Datei ist angehängt"));
        assert!(mentions_attachment("I attached the report"));
        assert!(mentions_attachment("see attachment below"));
        assert!(mentions_attachment("im Anhang finden Sie alles"));
        assert!(mentions_attachment("beigefügt ist die Rechnung"));
        assert!(!mentions_attachment("Bis morgen, viele Grüße"));
        // Quoted history never triggers the reminder.
        assert!(!mentions_attachment("> see the attachment\n\nDanke"));
        assert!(!mentions_attachment(
            "---------- Forwarded message ----------\nattachment"
        ));
        assert!(!mentions_attachment("On Mon, Jan 5 wrote:\nattached"));
        assert!(!mentions_attachment("Am Montag schrieb Lena:\nAnhang"));
        // Own text before the quote start still counts.
        assert!(mentions_attachment(
            "Hier der Anhang\n\nOn Mon wrote:\nattached"
        ));
    }

    #[test]
    fn echo_confirmation_matches_normalized_subject() {
        let mut queue = SendQueueState::new();
        queue.begin(send(7, false), t0());
        queue.mark_sent(7);
        let echo = queue.echoes()[0].clone();
        let item = SentListItem {
            account_id: 1,
            date: t0() + Duration::from_secs(5),
            subject: Some("Re: Re: Plan".to_owned()),
        };
        assert!(echo_confirmed_by(&echo, &item));
        // Wrong account or too early never confirms.
        assert!(!echo_confirmed_by(
            &echo,
            &SentListItem {
                account_id: 2,
                ..item.clone()
            }
        ));
        assert!(!echo_confirmed_by(
            &echo,
            &SentListItem {
                date: t0() - Duration::from_secs(120),
                ..item.clone()
            }
        ));
        // A different subject does not confirm.
        assert!(!echo_confirmed_by(
            &echo,
            &SentListItem {
                subject: Some("Other".to_owned()),
                ..item
            }
        ));
        // Only sent echoes confirm.
        let mut pending_echo = echo.clone();
        pending_echo.state = EchoState::Pending;
        assert!(!echo_confirmed_by(
            &pending_echo,
            &SentListItem {
                account_id: 1,
                date: t0(),
                subject: Some("Plan".to_owned()),
            }
        ));
    }

    #[test]
    fn debug_redacts_message_content() {
        // RestoredDraft: no recipients, Bcc or body text in Debug output.
        let draft = RestoredDraft {
            thread_key: Some("thread-1".to_owned()),
            account_id: Some(1),
            to: vec!["lena@ferripost.example".to_owned()],
            cc: vec!["cc@ferripost.example".to_owned()],
            bcc: vec!["secret-bcc@ferripost.example".to_owned()],
            subject: "Re: Plan".to_owned(),
            text_body: "Antwort mit geheimem Text".to_owned(),
            html_body: "<p>geheimer HTML-Text</p>".to_owned(),
            attachment_keys: vec!["att-1".to_owned()],
        };
        let debug = format!("{draft:?}");
        assert!(
            !debug.contains("lena@ferripost.example"),
            "to leaked: {debug}"
        );
        assert!(
            !debug.contains("cc@ferripost.example"),
            "cc leaked: {debug}"
        );
        assert!(
            !debug.contains("secret-bcc@ferripost.example"),
            "bcc leaked: {debug}"
        );
        assert!(
            !debug.contains("geheimem Text"),
            "text_body leaked: {debug}"
        );
        assert!(
            !debug.contains("geheimer HTML-Text"),
            "html_body leaked: {debug}"
        );

        // PendingSend: no sender address, recipients or draft body in Debug.
        let pending = PendingSend {
            outbox_id: 7,
            send_at: t0(),
            account_id: 1,
            from_addr: "ferris@ferripost.example".to_owned(),
            subject: "Re: Plan".to_owned(),
            to: vec!["lena@ferripost.example".to_owned()],
            archive: None,
            draft: RestoredDraft {
                text_body: "Geheimer Antworttext".to_owned(),
                bcc: vec!["hidden@ferripost.example".to_owned()],
                ..RestoredDraft::default()
            },
        };
        let debug = format!("{pending:?}");
        assert!(
            !debug.contains("ferris@ferripost.example"),
            "from_addr leaked: {debug}"
        );
        assert!(
            !debug.contains("lena@ferripost.example"),
            "to leaked: {debug}"
        );
        assert!(
            !debug.contains("Geheimer Antworttext"),
            "draft body leaked: {debug}"
        );
        assert!(
            !debug.contains("hidden@ferripost.example"),
            "draft bcc leaked: {debug}"
        );
    }
}
