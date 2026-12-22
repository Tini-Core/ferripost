//! The Calendar stage loop: reminder ticks over materialized instances
//! (through the lock-gated notification sink) plus CalDAV sync/push for
//! configured `cal_accounts` (P1-16 — previously zero production callers of
//! `ferripost_dav::calendar::sync::sync_account`). Supervised (P1-14): a
//! transient error backs off and re-enters.

use std::sync::Arc;

use ferripost_core::AppError;
use tokio_util::sync::CancellationToken;

use super::super::services::{LiveAppServices, NotificationKind};
use super::{REMINDER_TICK_INTERVAL, SUPERVISE_MIN_BACKOFF, notify, supervise};
use ferripost_macos::notifications::NativeNotification;

/// Syncs all configured CalDAV accounts: push pending ops, then pull
/// changes (P1-16). Accounts without stored credentials are skipped
/// cleanly — no network I/O happens for them.
async fn sync_calendar_accounts(
    services: &Arc<LiveAppServices>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let mut failed = false;
    for (id, _) in services.calendar_accounts()? {
        let Some(account) = services
            .db()
            .read(|conn| {
                ferripost_dav::calendar::repo::get_cal_account(conn, id)
                    .map_err(super::super::services::dav_sq)
            })
            .map_err(|_| AppError::Unavailable)?
        else {
            continue;
        };
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        // The DAV password lives in the vault under the cal-account label.
        let label = format!("cal-account:{}:password", account.id);
        let Ok(password) = super::vault_string(services, &label) else {
            continue;
        };
        let opts = match ferripost_dav::dav::DavClientOptions::new(
            account.username.clone(),
            password,
            &account.server_url,
        ) {
            Ok(opts) => opts,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        let client = match ferripost_dav::dav::DavHttpClient::new(opts) {
            Ok(client) => client,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        let now_ms = chrono::Local::now().timestamp_millis();
        // sync_account holds &Connection across network awaits — use the
        // dedicated connection (same pattern as the network stage).
        match services.db().dedicated_connection() {
            Ok(conn) => {
                if ferripost_dav::calendar::sync::sync_account(
                    &conn, &client, &account, false, now_ms,
                )
                .await
                .is_err()
                {
                    failed = true;
                    eprintln!("ferripost caldav sync failed for account {}", account.id);
                } else {
                    services
                        .events()
                        .publish(ferripost_core::AppEvent::CalendarsRefreshed);
                }
            }
            Err(_) => {
                failed = true;
            }
        }
    }
    if failed {
        return Err(AppError::Unavailable);
    }
    Ok(())
}

/// Flush held iMIP answers and declined restores whose undo window elapsed:
/// they are finalized into the durable ledger / cleared so the held state
/// does not linger. Returns how many were flushed.
fn flush_held_answers(services: &Arc<LiveAppServices>, now_ms: i64) -> usize {
    services
        .db()
        .write(|conn| {
            let answers = ferripost_dav::itip::answers::resume_expired_answers(conn, now_ms)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let restores = ferripost_dav::itip::declined::resume_expired_restores(conn, now_ms)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok(answers.len() + restores.len())
        })
        .unwrap_or(0)
}

/// The Calendar stage loop: reminder ticks over materialized instances,
/// every due notice routed through the lock-gated delivery, plus a CalDAV
/// sync pass (P1-16). Skips cleanly when no calendar accounts exist.
/// Supervised (P1-14).
pub(crate) async fn run_calendar_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let scheduler = ferripost_dav::calendar::ReminderScheduler::new();

    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let now_ms = chrono::Local::now().timestamp_millis();
        let enabled = services.calendar_accounts().is_ok_and(|a| !a.is_empty());
        // Flush held iMIP answers / declined restores whose undo window elapsed.
        flush_held_answers(&services, now_ms);
        let tick_result = services.db().write(|conn| {
            scheduler.tick(conn, now_ms, enabled).map_err(|e| match e {
                ferripost_dav::calendar::RepoError::Sql(inner) => inner,
                _ => rusqlite::Error::InvalidQuery,
            })
        });
        let tick_failed = tick_result.is_err();
        if let Ok(notices) = tick_result {
            for notice in &notices {
                // Ignore an unavailable sink (unbundled dev run).
                let _ = services.deliver_notification(
                    NotificationKind::Calendar,
                    notify::hides_content(&services),
                    NativeNotification {
                        id: format!("ferripost-reminder-{}", notice.object_id),
                        title: notice.title.clone(),
                        body: notice.body.clone(),
                        sound: true,
                        ..NativeNotification::default()
                    },
                );
            }
        }
        // P1-16: CalDAV sync + push for configured accounts.
        let sync_result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = sync_calendar_accounts(&services, &cancel) => result,
        };
        scheduler.invalidate_all();
        let result = if tick_failed {
            Err(AppError::Unavailable)
        } else {
            sync_result
        };
        let retry = result.is_err();
        if !supervise(&cancel, &mut backoff, "calendar", result).await {
            return;
        }
        if retry {
            continue;
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(REMINDER_TICK_INTERVAL) => {}

        }
    }
}
