//! Keeps the calendar accounts in sync and shows reminders.

use std::sync::Arc;

use ferripost_core::{AppError, AppEvent};
use futures_util::FutureExt as _;
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::{CALENDAR_SYNC_INTERVAL, REMINDER_TICK_INTERVAL, SUPERVISE_MIN_BACKOFF, notify};

/// Syncs all configured CalDAV accounts: push pending ops, then pull
/// changes. Accounts without stored credentials are skipped
/// cleanly — no network I/O happens for them.
async fn sync_calendar_accounts(
    services: &Arc<LiveAppServices>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let mut failed = false;
    for (id, _) in services.calendar_accounts()? {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        // A crash over one account leaves the others in sync.
        let sync = super::super::caldav::sync_account_now(services, id);
        let sync = std::panic::AssertUnwindSafe(sync).catch_unwind().await;
        if let Err(error) = sync.unwrap_or(Err(AppError::Unavailable)) {
            failed = true;
            services.report("calendar sync", &error);
        }
    }
    if failed {
        return Err(AppError::Unavailable);
    }
    Ok(())
}

/// Moves the dates of all series on with the calendar.
fn refresh_series(services: &LiveAppServices) {
    let now_ms = chrono::Local::now().timestamp_millis();
    let refreshed = services
        .db()
        .write_err(|tx| ferripost_dav::calendar::repo::refresh_series(tx, now_ms));
    match refreshed {
        Ok(true) => services.events().publish(AppEvent::CalendarsRefreshed),
        Ok(false) => {}
        Err(error) => services.report("dates of series", &error),
    }
}

/// Sends local calendar changes and fetches what is new, every few minutes and
/// whenever something asks for it.
pub(crate) async fn run_calendar_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    while !cancel.is_cancelled() {
        refresh_series(&services);
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = sync_calendar_accounts(&services, &cancel) => result,
        };
        let wait = if result.is_ok() {
            backoff = SUPERVISE_MIN_BACKOFF;
            CALENDAR_SYNC_INTERVAL
        } else {
            let wait = backoff;
            backoff = (backoff * 2).min(CALENDAR_SYNC_INTERVAL);
            wait
        };
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(wait) => {}
            _ = services.calendar_sync.requested() => {}
        }
    }
}

/// Calendar reminders and the return of snoozed mail. They do not wait for a
/// slow server.
pub(crate) async fn run_reminder_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    loop {
        let now = chrono::Local::now().timestamp_millis();
        if let Err(error) = notify::remind(&services, now) {
            services.report("reminders", &error);
        }
        if let Err(error) = notify::return_snoozed(&services, now) {
            services.report("snoozed mail", &error);
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(REMINDER_TICK_INTERVAL) => {}
        }
    }
}
