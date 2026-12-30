#![forbid(unsafe_code)]

mod ai_policy;
mod confusables;
mod diagnostics;
mod domain;
mod file_kind;
pub mod i18n;
mod link_check;
mod mail_link;
pub mod mail_request;
mod network_connections;
mod org;
mod outbox_rules;
mod preview_format;
mod priority_gate;
mod recipient_check;
mod services;
mod settings;
mod signature;
pub mod templates;
mod tls;
mod util;
pub mod vault;
pub use ai_policy::*;
pub use confusables::*;
pub use diagnostics::*;
pub use domain::*;
pub use file_kind::FileKind;
pub use link_check::*;
pub use mail_link::{MailLink, is_mail_link};
pub use network_connections::*;
pub use org::*;
pub use outbox_rules::*;
pub use preview_format::PreviewFormat;
pub use priority_gate::*;
pub use recipient_check::*;
pub use services::*;
pub use settings::*;
pub use signature::*;
pub use templates::*;
pub use tls::*;
pub use util::*;
pub use vault::{MemoryVault, Secret, SecretVault, VaultError};

use std::num::NonZeroUsize;
use tokio::sync::broadcast;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppEvent {
    AccountChanged(AccountId),
    FolderChanged(FolderId),
    MessageChanged(MessageId),
    /// Background AI stored a new annotation, suggestion or waiting mail.
    /// Nothing changed on the server, so this never triggers a sync.
    AnnotationsChanged,
    /// Snoozed mail is back in the inbox.
    SnoozedMailReturned,
    /// The user wants older mail to be read for tasks.
    TaskScanRequested,
    /// The scan for tasks began, went on or ended.
    TaskScanChanged,
    /// The mail sync of this account started, worked or failed.
    SyncStateChanged(AccountId),
    /// The user asked to look for new mail now.
    SyncRequested,
    /// The user asked for new mail, but these accounts did not get any.
    SyncRequestFailed(Vec<i64>),
    /// The user clicked the notification of this thread.
    OpenThread(String),
    /// The user clicked a calendar reminder.
    OpenEvent {
        object_id: i64,
        recurrence_id: Option<String>,
        /// The "Join" button, not the reminder itself.
        join: bool,
    },
    CalendarChanged(CalendarId),
    /// A sync may also create or remove entire calendar collections.
    /// One calendar account talks to its server until `CalendarsRefreshed`.
    CalendarsSyncing,
    CalendarsRefreshed,
    /// The tasks were brought in step with the calendar chosen for them.
    TasksSynced {
        /// Titles of tasks that changed here and on the server. Both versions
        /// are tasks now.
        kept_aside: Vec<String>,
    },
    SettingsChanged(SettingsKey),
    LockChanged(bool),
    /// A mail left the outbox or finally failed.
    MailFinished {
        outbox_id: i64,
        outcome: MailOutcome,
        /// A calendar message, not a mail the user wrote.
        invitation: bool,
        /// Recipients that the server refused although the mail went out.
        refused: Vec<String>,
    },
    /// The mail server of an account is out of reach. These mails go out once
    /// it is back. Told again after each look, `news` when a mail is new to it.
    MailWaitsForConnection {
        account_id: i64,
        outbox_ids: Vec<i64>,
        news: bool,
    },
    /// Mails wait that missed their time. They go out only once the user has
    /// seen them.
    MailOverdue,
    /// The database is damaged. The next start repairs it.
    StorageDamaged,
    /// Nothing more can be stored until the user makes room on the disk.
    DiskFull,
    /// The search model was fetched or failed, or the index has grown.
    SearchIndexChanged,
    /// A newer release is available; carries the latest version string.
    UpdateAvailable(String),
}

/// What became of a mail in the outbox.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MailOutcome {
    Sent,
    /// The server may have taken it.
    Unknown,
    Failed,
}

#[derive(Clone)]
pub struct EventBus(broadcast::Sender<AppEvent>);

impl EventBus {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self(broadcast::channel(capacity.get()).0)
    }
    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.0.subscribe()
    }
    /// Events invalidate cached views. No listeners is a normal startup state.
    pub fn publish(&self, event: AppEvent) {
        let _ = self.0.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subscribers_detect_lag_and_resume() {
        let bus = EventBus::new(NonZeroUsize::MIN);
        let mut rx = bus.subscribe();
        bus.publish(AppEvent::LockChanged(true));
        bus.publish(AppEvent::LockChanged(false));
        assert_eq!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(1))
        );
        assert_eq!(rx.try_recv(), Ok(AppEvent::LockChanged(false)));
    }
}
