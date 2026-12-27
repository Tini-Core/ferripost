//! How the last sync of each mail account went, for the settings page.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AccountId, AppError, AppEvent, EventBus, Language};
use ferripost_mail::imap::sign_in_rejected;

use crate::settings_ui::SyncState;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Syncing,
    Synced,
    /// The server refuses the sign-in since then.
    SignIn(i64),
    /// It fails since then.
    Failed(i64),
}

#[derive(Default)]
pub(crate) struct MailSyncStates {
    accounts: Mutex<HashMap<i64, Status>>,
    /// The user waits for the next full pass.
    asked: AtomicBool,
}

impl MailSyncStates {
    pub(crate) fn ask(&self) {
        self.asked.store(true, Ordering::Relaxed);
    }

    /// Whether the user asked for the pass that just ended.
    pub(crate) fn take_asked(&self) -> bool {
        self.asked.swap(false, Ordering::Relaxed)
    }

    /// Asking a server again with a password that it refused can lock the
    /// account, so only the user can end this.
    pub(crate) fn sign_in_needed(&self, account: i64) -> bool {
        matches!(self.lock().get(&account), Some(Status::SignIn(_)))
    }

    /// The user wants to try again or changed an account.
    pub(crate) fn retry(&self) {
        self.lock()
            .retain(|_, status| !matches!(status, Status::SignIn(_)));
    }

    pub(crate) fn started(&self, account: i64, events: &EventBus) {
        // A failure stays visible until a sync worked.
        let failing = matches!(
            self.lock().get(&account),
            Some(Status::SignIn(_) | Status::Failed(_))
        );
        if !failing {
            self.set(account, Status::Syncing, events);
        }
    }

    pub(crate) fn ended(&self, account: i64, result: &Result<(), AppError>, events: &EventBus) {
        let since = match self.lock().get(&account) {
            Some(Status::SignIn(at) | Status::Failed(at)) => *at,
            _ => chrono::Utc::now().timestamp_millis(),
        };
        let status = match result {
            Ok(()) => Status::Synced,
            Err(AppError::Cancelled) => return,
            Err(error) if *error == sign_in_rejected() => Status::SignIn(since),
            Err(_) => Status::Failed(since),
        };
        self.set(account, status, events);
    }

    /// What the settings page shows, with a line about the error.
    pub(crate) fn shown(&self, account: i64, language: Language) -> (SyncState, Option<String>) {
        let line = |key, since| {
            let time = crate::settings_ui::short_time(language, since);
            let since = fmt(language, StringKey::SinceTime, &[("time", &time)]);
            Some(format!("{} — {since}", t(language, key)))
        };
        match self.lock().get(&account) {
            None | Some(Status::Synced) => (SyncState::Synced, None),
            Some(Status::Syncing) => (SyncState::Syncing, None),
            Some(Status::SignIn(since)) => (
                SyncState::NeedsReauth,
                line(StringKey::SyncNeedsReauthHint, *since),
            ),
            Some(Status::Failed(since)) => {
                (SyncState::Failed, line(StringKey::SyncUnreachable, *since))
            }
        }
    }

    fn set(&self, account: i64, status: Status, events: &EventBus) {
        let before = self.lock().insert(account, status.clone());
        if before.as_ref() != Some(&status)
            && let Ok(id) = AccountId::try_from(account)
        {
            events.publish(AppEvent::SyncStateChanged(id));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Status>> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;

    #[test]
    fn a_failure_stays_until_a_sync_works() {
        let events = EventBus::new(NonZeroUsize::MIN.saturating_add(15));
        let mut seen = events.subscribe();
        let states = MailSyncStates::default();
        let state = |states: &MailSyncStates| states.shown(1, Language::En).0;

        states.started(1, &events);
        assert_eq!(state(&states), SyncState::Syncing);
        states.ended(1, &Err(AppError::Unavailable), &events);
        assert_eq!(state(&states), SyncState::Failed);
        states.started(1, &events);
        assert_eq!(state(&states), SyncState::Failed);
        states.ended(1, &Err(sign_in_rejected()), &events);
        assert_eq!(state(&states), SyncState::NeedsReauth);
        assert!(states.sign_in_needed(1));
        states.retry();
        assert!(!states.sign_in_needed(1));
        states.ended(1, &Ok(()), &events);
        assert_eq!(states.shown(1, Language::En), (SyncState::Synced, None));

        let mut changes = 0;
        while seen.try_recv().is_ok() {
            changes += 1;
        }
        assert_eq!(changes, 4);
    }
}
