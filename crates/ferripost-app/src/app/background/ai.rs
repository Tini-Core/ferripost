//! The AI stage: works through the job queue, announces important mail and
//! looks for sent mail that still waits for an answer.

use std::sync::Arc;
use std::time::Duration;

use ferripost_ai::queue::{CONCURRENCY, JobReport};
use ferripost_ai::task_scan;
use ferripost_core::{AppError, AppEvent, MessageId, work};
use ferripost_db::repos;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::{AI_POLL_INTERVAL, FOLLOWUP_SCAN_INTERVAL, SUPERVISE_MIN_BACKOFF, notify, supervise};

/// Syncing and showing mail come first after the start.
const FIRST_FOLLOWUP_SCAN: Duration = Duration::from_secs(20);

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

fn ai_enabled(services: &LiveAppServices) -> bool {
    services
        .db()
        .read_err(|conn| repos::get_setting(conn, "ai.enabled"))
        .is_ok_and(|value| value.as_deref() != Some("0"))
}

/// Shows and announces what a finished job changed.
fn publish(services: &LiveAppServices, report: JobReport) {
    if !report.annotated {
        return;
    }
    if report.announce {
        notify::announce_mail(services, report.message_id, now_ms());
    }
    notify::update_badge(services);
    services.events().publish(AppEvent::AnnotationsChanged);
    if report.moved
        && let Ok(id) = MessageId::try_from(report.message_id)
    {
        // Wakes the sync, which carries out the move on the server.
        services.events().publish(AppEvent::MessageChanged(id));
    }
}

/// Ends a scan for tasks when its last mail is read, and otherwise shows how
/// far it is.
fn update_scan(services: &LiveAppServices) -> Result<(), AppError> {
    let Some(progress) = services.db().read_err(task_scan::progress)? else {
        services.pace.set_requested(false);
        return Ok(());
    };
    let finished = progress.done == progress.total;
    if finished
        && services
            .db()
            .write_err(|tx| task_scan::extend(tx, now_ms()))?
            == 0
    {
        services.db().write_err(task_scan::end)?;
        services.pace.set_requested(false);
    }
    services.events().publish(AppEvent::TaskScanChanged);
    Ok(())
}

/// Adds jobs for new mail and works until none is due.
pub(crate) async fn drain_queue(
    services: &LiveAppServices,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let queue = services.ai_queue();
    loop {
        queue.discover(now_ms())?;
        let workers = (0..CONCURRENCY).map(|_| async {
            let mut worked = false;
            while queue.has_work(now_ms())? {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = services.pace.wait_for_pause() => {}
                }
                let started = Instant::now();
                let job = work("ai.job");
                let Some(report) = queue.run_next(now_ms(), cancel).await? else {
                    break;
                };
                drop(job);
                worked = true;
                publish(services, report);
                update_scan(services)?;
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = services.pace.rest(started.elapsed()) => {}
                }
            }
            Ok::<_, AppError>(worked)
        });
        let worked = futures_util::future::try_join_all(workers).await?;
        // Sorted mail can now be searched for appointments.
        if cancel.is_cancelled() || !worked.contains(&true) {
            return Ok(());
        }
    }
}

/// The AI stage loop. A transient error backs off and re-enters.
pub(crate) async fn run_ai_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut events = services.events().subscribe();
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    let mut next_scan = Instant::now() + FIRST_FOLLOWUP_SCAN;
    if let Err(error) = services.ai_queue().recover() {
        eprintln!("ferripost ai: queue recovery failed: {error}");
    }
    // A scan that the last run of the app did not finish goes on.
    let scanning = services.db().read_err(task_scan::progress);
    services
        .pace
        .set_requested(scanning.is_ok_and(|scan| scan.is_some()));
    notify::update_badge(&services);
    while !cancel.is_cancelled() {
        if ai_enabled(&services) {
            let mut result = drain_queue(&services, &cancel).await;
            if result.is_ok() && Instant::now() >= next_scan {
                next_scan = Instant::now() + FOLLOWUP_SCAN_INTERVAL;
                let scan = work("ai.followups");
                let scanned = services.ai_queue().scan_followups(now_ms(), &cancel).await;
                drop(scan);
                result = match scanned {
                    Ok(changed) => {
                        if changed {
                            services.events().publish(AppEvent::AnnotationsChanged);
                        }
                        Ok(())
                    }
                    // The next scan tries again; the queue has its own pause.
                    Err(AppError::Unavailable) => Ok(()),
                    Err(error) => Err(error),
                };
            }
            if !supervise(&cancel, &mut backoff, "ai", result).await {
                return;
            }
        }
        let poll = tokio::time::sleep(AI_POLL_INTERVAL);
        tokio::pin!(poll);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = &mut poll => break,
                event = events.recv() => match event {
                    // New bodies arrive with a folder; a mail read elsewhere
                    // changes the badge.
                    Ok(AppEvent::FolderChanged(_)) => {
                        notify::update_badge(&services);
                        break;
                    }
                    Ok(AppEvent::TaskScanRequested) => break,
                    Ok(AppEvent::MessageChanged(_)) => notify::update_badge(&services),
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                },
            }
        }
    }
}
