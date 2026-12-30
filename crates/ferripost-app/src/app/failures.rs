//! What happens when something fails: the cause goes to the error log on this
//! device, and the user reads what it means for them.

use std::fmt::Display;
use std::panic::Location;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent, ErrorRecordInput, ErrorSource};
use gpui::Context;

use super::services::LiveAppServices;
use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::settings_ui::SyncState;
use crate::shell::Shell;

const DISK_FULL_TOAST: u64 = 5;
const SIGN_IN_TOAST: u64 = 6;
const SYNC_TOAST: u64 = 7;
const CRASH_TOAST: u64 = 8;

/// Exists while the app runs. After a crash it is still there.
const RUNNING_FILE: &str = "running";

impl LiveAppServices {
    /// A failure in the background. The user is only told when nothing can be
    /// stored any more; everything else is tried again.
    pub(crate) fn report(&self, place: &str, error: &dyn Display) {
        eprintln!("ferripost {place}: {error}");
        self.record_failure(place, error);
        // Loops fail again and again, but one notice is enough.
        let full = self.db().disk_full();
        if !self.disk_full_told.swap(full, Ordering::Relaxed) && full {
            self.events().publish(AppEvent::DiskFull);
        }
    }

    fn record_failure(&self, place: &str, error: &dyn Display) {
        let message = match self.db().last_failure() {
            Some(cause) => format!("{error} ({cause})"),
            None => error.to_string(),
        };
        self.record_error(ErrorRecordInput {
            source: ErrorSource::Main,
            r#where: place,
            name: "Error",
            message: &message,
            stack: None,
            component_stack: None,
        });
    }

    /// Notes that the app runs. Returns whether it crashed the last time: it
    /// did not quit, and it left a crash in the error log.
    pub fn begin_run(&self, root: &Path) -> bool {
        let running = root.join(RUNNING_FILE);
        let started = std::fs::metadata(&running).and_then(|file| file.modified());
        // Without the file there is only no notice after a crash.
        let _ = std::fs::write(&running, []);
        let Some(started) = started
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        else {
            return false;
        };
        let log = self.error_log.lock();
        let log = log.unwrap_or_else(std::sync::PoisonError::into_inner);
        log.list().iter().any(|entry| {
            entry.source == ErrorSource::Process
                && entry.name == "Panic"
                && u128::try_from(entry.last_at_ms).is_ok_and(|at| at >= started.as_millis())
        })
    }

    pub fn end_run(root: &Path) {
        let _ = std::fs::remove_file(root.join(RUNNING_FILE));
    }
}

impl Shell {
    /// Something could not be read.
    #[track_caller]
    pub(crate) fn read_failed(&mut self, cx: &mut Context<Self>) {
        self.failed(StringKey::ToastNotLoaded, &"could not read", cx);
    }

    /// Something the user changed could not be stored.
    #[track_caller]
    pub(crate) fn save_failed(&mut self, cx: &mut Context<Self>) {
        self.failed(StringKey::ToastNotSaved, &"could not save", cx);
    }

    /// The reason the user can act on, otherwise the general notice.
    #[track_caller]
    pub(crate) fn show_error(&mut self, error: &AppError, cx: &mut Context<Self>) {
        match error {
            AppError::User(reason) => {
                let text = reason.localized(self.state.read(cx).language).to_owned();
                self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
            }
            _ => self.failed(StringKey::ToastNotLoaded, error, cx),
        }
    }

    #[track_caller]
    fn failed(&mut self, notice: StringKey, error: &dyn Display, cx: &mut Context<Self>) {
        let place = Location::caller();
        self.services
            .record_failure(&format!("{}:{}", place.file(), place.line()), error);
        if self.services.db().disk_full() {
            self.show_disk_full(cx);
        } else {
            self.toast_key(notice, cx);
        }
    }

    /// Stays until the user closes it.
    fn problem_toast(
        &mut self,
        id: u64,
        text: String,
        button: Option<(StringKey, ToastCommand)>,
        cx: &mut Context<Self>,
    ) {
        let language = self.state.read(cx).language;
        let now = chrono::Local::now().timestamp_millis();
        let mut toast = Toast::info(id, text, now);
        toast.kind = ToastKind::Error;
        toast.dismiss = true;
        toast.action = button.map(|(label, command)| ToastAction {
            label: t(language, label).to_owned(),
            kbd: None,
            command,
        });
        self.toasts.push(toast, now);
        cx.notify();
    }

    pub(crate) fn show_disk_full(&mut self, cx: &mut Context<Self>) {
        let text = t(self.state.read(cx).language, StringKey::DiskFull);
        self.problem_toast(DISK_FULL_TOAST, text.to_owned(), None, cx);
    }

    /// The app closed by itself the last time it ran.
    pub(crate) fn show_crash_notice(&mut self, cx: &mut Context<Self>) {
        if !self.services.crashed.swap(false, Ordering::Relaxed) {
            return;
        }
        self.reading.after_crash = true;
        let text = t(self.state.read(cx).language, StringKey::ClosedUnexpectedly);
        let report = (StringKey::ReportTitle, ToastCommand::ReportProblem);
        self.problem_toast(CRASH_TOAST, text.to_owned(), Some(report), cx);
    }

    /// Says once that a server wants a new sign-in. Until then its account
    /// gets no mail, and only the settings page would show it.
    pub(crate) fn report_rejected_sign_ins(&mut self, cx: &mut Context<Self>) {
        let language = self.state.read(cx).language;
        let rejected: Vec<i64> = self
            .accounts
            .iter()
            // One sign-in, one notice.
            .filter(|account| account.shared.is_none())
            .map(|account| account.id)
            .filter(|id| self.services.mail_sync.shown(*id, language).0 == SyncState::NeedsReauth)
            .collect();
        let news = rejected.iter().any(|id| !self.sign_ins_told.contains(id));
        self.sign_ins_told = rejected;
        if self.sign_ins_told.is_empty() {
            self.toasts
                .dismiss(SIGN_IN_TOAST, chrono::Local::now().timestamp_millis());
        } else if news {
            let name = self.account_names(&self.sign_ins_told);
            let text = fmt(language, StringKey::ToastSignInNeeded, &[("name", &name)]);
            let settings = (StringKey::CredSignInAgain, ToastCommand::OpenAccounts);
            self.problem_toast(SIGN_IN_TOAST, text, Some(settings), cx);
        }
    }

    /// The user asked for new mail and gets an answer when there is none to
    /// be had.
    pub(crate) fn report_failed_sync(&mut self, accounts: &[i64], cx: &mut Context<Self>) {
        let name = self.account_names(accounts);
        let language = self.state.read(cx).language;
        let text = fmt(language, StringKey::ToastSyncFailed, &[("name", &name)]);
        self.problem_toast(SYNC_TOAST, text, None, cx);
    }

    fn account_names(&self, ids: &[i64]) -> String {
        let names: Vec<&str> = self
            .accounts
            .iter()
            .filter(|account| ids.contains(&account.id))
            .map(|account| match account.account_name.as_str() {
                "" => account.email.as_str(),
                name => name,
            })
            .collect();
        names.join(", ")
    }
}

#[cfg(test)]
#[path = "failures_tests.rs"]
mod tests;
