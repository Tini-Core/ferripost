//! Live Tokio background stages: the real engines
//! behind the four canonical [`BackgroundStageId`]s — `Network` (IMAP sync +
//! folder discovery + op-queue drain + body backfill + event-driven outbox
//! over the wire clients), `Ai` (the sorting queue, the search for mail
//! without an answer, the index for the search by meaning and the text of
//! attached files),
//! `Calendar` (reminder ticks + CalDAV sync through the lock-gated
//! notification sink) and `Updates` (bounded, policy-gated release check
//! surfacing `AppEvent::UpdateAvailable`).
//!
//! Threading model: stages whose futures hold `&rusqlite::Connection` across
//! network awaits (the IMAP loop via ferripost-mail's `sync_folder_list` /
//! `process_op_queue`, and the CalDAV sync via
//! `ferripost_dav::calendar::sync::sync_account`) run on **dedicated OS threads
//! with current-thread Tokio runtimes** — `rusqlite::Connection` is `Send`
//! but not `Sync`, so `&Connection` futures cannot spawn on the shared
//! multi-threaded runtime. The outbox, AI and updates stages run on the
//! shared runtime ([`build_tokio_runtime`]).
//!
//! Every loop selects on the stage's [`CancellationToken`], so `dispose()`
//! stops all in-flight work. Every loop is supervised: a transient
//! error backs off (5 s..60 s capped) and re-enters instead of killing the
//! stage permanently.
//!
//! Fail-closed throughout: missing credentials skip an account cleanly, an
//! unavailable notification sink (unbundled dev binary) never crashes a
//! loop, and the update check makes ZERO network calls when `local_only`
//! or `auto_update` is off.

mod ai;
pub(crate) mod attachment_texts;
mod calendar;
mod model_download;
pub(crate) mod network;
pub(crate) mod notify;
pub(crate) mod outbox;
pub(crate) mod pace;
pub(crate) mod search_index;
pub(crate) mod speech;
pub(crate) mod updates;

pub use network::{build_smtp_config, resolve_imap_config};
pub use updates::run_update_check_url;

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::AppError;
use ferripost_db::repos;

use super::services::LiveAppServices;
use super::startup::{BackgroundStage, BackgroundStageId};

/// How often every folder is read. New mail in the inbox does not wait for it.
pub(crate) const IMAP_SYNC_INTERVAL: Duration = Duration::from_secs(600);
/// How often calendars are read when nothing asks for it.
pub(crate) const CALENDAR_SYNC_INTERVAL: Duration = Duration::from_secs(300);
/// How often due reminders are looked up.
pub(crate) const REMINDER_TICK_INTERVAL: Duration = Duration::from_secs(30);
/// How often the AI queue looks for new mail without being woken.
pub(crate) const AI_POLL_INTERVAL: Duration = Duration::from_secs(20);
/// How often sent mail is checked for missing answers.
pub(crate) const FOLLOWUP_SCAN_INTERVAL: Duration = Duration::from_secs(1_800);
/// How often the update check runs (6 h).
pub(crate) const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(21_600);
/// The bounded update-check HTTP timeout.
pub(crate) const UPDATE_TIMEOUT: Duration = Duration::from_secs(10);
/// The release feed (GitHub `releases/latest` JSON).
pub(crate) const UPDATE_CHECK_URL: &str =
    "https://api.github.com/repos/Tini-Core/ferripost/releases/latest";
/// Supervised-loop backoff bounds: start at 5 s, cap at 60 s.
pub(crate) const SUPERVISE_MIN_BACKOFF: Duration = Duration::from_secs(5);
pub(crate) const SUPERVISE_MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Builds the shared 2-thread Tokio runtime the Send-safe stages spawn onto.
pub fn build_tokio_runtime() -> Result<Arc<tokio::runtime::Runtime>, AppError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ferripost-bg")
        .enable_all()
        .build()
        .map_err(|_| AppError::Unavailable)?;
    Ok(Arc::new(runtime))
}

/// Spawns a future that is NOT `Send` (it holds `&rusqlite::Connection`
/// across awaits) on a dedicated OS thread with its own current-thread
/// Tokio runtime. `block_on` on a current-thread runtime has no `Send`
/// bound, so `&Connection` futures are fine here. The `make_future` closure
/// itself must be `Send` (it carries the `Arc` handles into the thread); the
/// future it builds never leaves the thread.
pub(crate) fn spawn_dedicated<F, Fut>(name: &str, make_future: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + 'static,
{
    let thread_name = name.to_owned();
    let spawn = std::thread::Builder::new().name(thread_name.clone());
    let error_name = thread_name.clone();
    if let Err(error) = spawn.spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                eprintln!("ferripost {error_name} thread: runtime build failed: {error}");
                return;
            }
        };
        runtime.block_on(make_future());
    }) {
        eprintln!("ferripost {thread_name} thread: spawn failed: {error}");
    }
}

/// Reads one UTF-8 secret from the vault. Fail-closed: a missing or
/// malformed secret is an error, never an empty credential.
pub(crate) fn vault_string(services: &LiveAppServices, label: &str) -> Result<String, AppError> {
    let secret = services
        .vault()
        .get(label)
        .map_err(|_| AppError::Unavailable)?
        .ok_or(AppError::Unavailable)?;
    String::from_utf8(secret.to_vec()).map_err(|_| AppError::Unavailable)
}

/// Whether the account authenticates with OAuth (access token) not a password.
pub(crate) fn is_oauth(account: &repos::AccountRecord) -> bool {
    matches!(
        account.credential_type,
        repos::CredentialType::OauthMs | repos::CredentialType::OauthGoogle
    )
}

/// Whether a setting is stored as on. A missing setting counts as off.
pub(crate) fn setting_flag(services: &LiveAppServices, key: &str) -> bool {
    services
        .db()
        .read_err(|conn| repos::get_setting(conn, key))
        .ok()
        .flatten()
        .is_some_and(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
}

/// Runs one supervised loop iteration with capped exponential backoff:
/// a transient error never kills the stage — it backs off from
/// [`SUPERVISE_MIN_BACKOFF`] to [`SUPERVISE_MAX_BACKOFF`] and re-enters,
/// checking `cancel` between retries. Returns `false` when cancelled.
pub(crate) async fn supervise(
    services: &LiveAppServices,
    cancel: &tokio_util::sync::CancellationToken,
    backoff: &mut Duration,
    context: &str,
    result: Result<(), AppError>,
) -> bool {
    match result {
        Ok(()) => {
            *backoff = SUPERVISE_MIN_BACKOFF;
            true
        }
        Err(error) => {
            if cancel.is_cancelled() {
                return false;
            }
            // Redacted: only the stage name and error kind, never content.
            services.report(context, &error);
            tokio::select! {
                _ = cancel.cancelled() => return false,
                _ = tokio::time::sleep(*backoff) => {}
            }
            *backoff = (*backoff * 2).min(SUPERVISE_MAX_BACKOFF);
            true
        }
    }
}

/// Restart a failed stage even if it unwinds or exits unexpectedly.
/// Rebuild all stage-local connections and subscriptions on each attempt.
pub(super) async fn supervise_stage<F, Fut>(
    name: &'static str,
    services: Arc<LiveAppServices>,
    cancel: tokio_util::sync::CancellationToken,
    run: F,
) where
    F: Fn(Arc<LiveAppServices>, tokio_util::sync::CancellationToken) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    use futures_util::FutureExt;
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    while !cancel.is_cancelled() {
        let stage = std::panic::AssertUnwindSafe(async {
            run(services.clone(), cancel.clone()).await;
        });
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = stage.catch_unwind() => {}
        }
        if !supervise(
            &services,
            &cancel,
            &mut backoff,
            name,
            Err(AppError::Unavailable),
        )
        .await
        {
            return;
        }
    }
}

/// The four canonical live stages. Stages whose futures are not `Send`
/// (IMAP loop, CalDAV sync — they hold `&Connection` across awaits) get a
/// dedicated thread; the rest spawn onto the shared runtime.
pub fn live_stages(
    services: Arc<LiveAppServices>,
    runtime: Arc<tokio::runtime::Runtime>,
) -> Vec<BackgroundStage> {
    BackgroundStageId::ALL
        .into_iter()
        .map(|id| {
            let services = Arc::clone(&services);
            let runtime = Arc::clone(&runtime);
            BackgroundStage::new(id, move |cancel| {
                let handle = runtime.handle().clone();
                match id {
                    BackgroundStageId::Network => {
                        // IMAP loop: holds &Connection across awaits → dedicated thread.
                        let imap_services = Arc::clone(&services);
                        let imap_cancel = cancel.clone();
                        spawn_dedicated("ferripost-imap", move || async move {
                            supervise_stage(
                                "network",
                                imap_services,
                                imap_cancel,
                                network::run_network_loop,
                            )
                            .await;
                        });
                        // Outbox loop: Send-safe → shared runtime.
                        handle.spawn(async move {
                            supervise_stage("outbox", services, cancel, outbox::run_outbox_loop)
                                .await;
                        });
                    }
                    BackgroundStageId::Ai => {
                        let file_services = Arc::clone(&services);
                        let file_cancel = cancel.clone();
                        handle.spawn(async move {
                            supervise_stage(
                                "attachment texts",
                                file_services,
                                file_cancel,
                                attachment_texts::run_attachment_loop,
                            )
                            .await;
                        });
                        let index_services = Arc::clone(&services);
                        let index_cancel = cancel.clone();
                        handle.spawn(async move {
                            supervise_stage(
                                "search index",
                                index_services,
                                index_cancel,
                                search_index::run_search_index_loop,
                            )
                            .await;
                        });
                        handle.spawn(async move {
                            supervise_stage("ai", services, cancel, ai::run_ai_loop).await;
                        });
                    }
                    BackgroundStageId::Calendar => {
                        // CalDAV sync holds &Connection across awaits and uses
                        // non-Send internal futures → dedicated thread.
                        let cal_services = Arc::clone(&services);
                        let reminder_cancel = cancel.clone();
                        handle.spawn(async move {
                            supervise_stage(
                                "reminders",
                                services,
                                reminder_cancel,
                                calendar::run_reminder_loop,
                            )
                            .await;
                        });
                        spawn_dedicated("ferripost-calendar", move || async move {
                            supervise_stage(
                                "calendar",
                                cal_services,
                                cancel,
                                calendar::run_calendar_loop,
                            )
                            .await;
                        });
                    }
                    BackgroundStageId::Updates => {
                        let copy_services = Arc::clone(&services);
                        let copy_cancel = cancel.clone();
                        handle.spawn(async move {
                            supervise_stage(
                                "safety copy",
                                copy_services,
                                copy_cancel,
                                super::storage::run_safety_copies,
                            )
                            .await;
                        });
                        handle.spawn(async move {
                            supervise_stage("updates", services, cancel, updates::run_updates_loop)
                                .await;
                        });
                    }
                }
            })
        })
        .collect()
}
