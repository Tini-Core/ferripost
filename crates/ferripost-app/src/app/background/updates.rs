//! The Updates stage: a bounded, policy-gated release check. Review 4 fixes:
//! reads the canonical `updates.autoCheck` key (P1-10 — the old
//! `app.autoUpdate` key existed nowhere), and publishes
//! `AppEvent::UpdateAvailable(latest)` so the Shell shows the update banner
//! (previously only `eprintln!`). Supervised (P1-14).

use std::sync::Arc;

use ferripost_core::{AppError, AppEvent};
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::{
    SUPERVISE_MIN_BACKOFF, UPDATE_CHECK_INTERVAL, UPDATE_CHECK_URL, UPDATE_TIMEOUT, setting_flag,
    supervise,
};

/// Parses a `major.minor.patch` version into a comparable tuple.
fn version_tuple(version: &str) -> (u64, u64, u64) {
    let mut parts = version.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

/// One bounded update check against `url`. Returns `Ok(None)` immediately —
/// with ZERO network calls — when `local_only` or `auto_update` is off.
/// Enforces `https://` unless the host is loopback (tests), follows no
/// redirects, and reports `Some(latest)` only for a strictly newer semver.
pub async fn run_update_check_url(
    url: &str,
    local_only: bool,
    auto_update: bool,
    current_version: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, AppError> {
    if local_only || !auto_update {
        return Ok(None);
    }
    let parsed = url::Url::parse(url).map_err(|_| AppError::InvalidInput)?;
    // P2 #4: the canonical `ferripost_core::is_loopback_host` (the old copied
    // `starts_with("127.")` also matched `127.example.com`).
    if parsed.scheme() != "https"
        && !ferripost_core::is_loopback_host(parsed.host_str().unwrap_or_default())
    {
        return Err(AppError::PolicyDenied);
    }
    ferripost_core::ensure_hybrid_tls_provider()?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(UPDATE_TIMEOUT)
        .build()
        .map_err(|_| AppError::Unavailable)?;
    let request = client.get(url).header(
        reqwest::header::USER_AGENT,
        format!("Ferripost/{current_version}"),
    );
    let mut response = tokio::select! {
        _ = cancel.cancelled() => return Err(AppError::Cancelled),
        result = request.send() => result.map_err(|_| AppError::Unavailable)?,
    };
    if !response.status().is_success() {
        return Err(AppError::Unavailable);
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => return Err(AppError::Cancelled),
            result = response.chunk() => result.map_err(|_| AppError::Unavailable)?,
        };
        let Some(chunk) = chunk else { break };
        if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 {
            return Err(AppError::InvalidInput);
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| AppError::InvalidInput)?;
    let tag = body
        .get("tag_name")
        .and_then(|value| value.as_str())
        .ok_or(AppError::InvalidInput)?;
    let latest = tag.strip_prefix('v').unwrap_or(tag);
    if latest.len() > 64
        || latest.split('.').count() != 3
        || !latest
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(AppError::InvalidInput);
    }
    if version_tuple(latest) > version_tuple(current_version) {
        Ok(Some(latest.to_owned()))
    } else {
        Ok(None)
    }
}

/// Outcome of a manual "Check now" update check from Settings › General.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate,
    Available(String),
    Suppressed,
    Error,
}

/// Manual update check triggered by the user ("Check now"): ignores
/// `updates.autoCheck` so users can check on demand, while still enforcing
/// `privacy.localOnly` and organization update suppression.
pub(crate) async fn check_updates_now(
    services: &Arc<LiveAppServices>,
    cancel: &CancellationToken,
) -> UpdateCheckOutcome {
    let local_only = services
        .db()
        .read_err(|conn| ferripost_db::repos::get_setting(conn, "privacy.localOnly"))
        .ok()
        .flatten()
        .is_some_and(|v| v != "0");
    if crate::views::updates_suppressed(&ferripost_core::ORG_CONFIG, local_only) {
        return UpdateCheckOutcome::Suppressed;
    }
    let url: String = match ferripost_core::ORG_CONFIG.updates.as_ref() {
        Some(ferripost_core::Updates::Url { url }) => url.clone(),
        Some(ferripost_core::Updates::Github { repo }) => {
            format!("https://api.github.com/repos/{repo}/releases/latest")
        }
        _ => UPDATE_CHECK_URL.to_owned(),
    };
    match run_update_check_url(&url, local_only, true, env!("CARGO_PKG_VERSION"), cancel).await {
        Ok(Some(latest)) => {
            services
                .events()
                .publish(AppEvent::UpdateAvailable(latest.clone()));
            UpdateCheckOutcome::Available(latest)
        }
        Ok(None) => UpdateCheckOutcome::UpToDate,
        Err(_) => UpdateCheckOutcome::Error,
    }
}

/// One updates pass: reads the canonical `updates.autoCheck` key (P1-10)
/// and publishes `AppEvent::UpdateAvailable` on a newer release.
pub(crate) async fn updates_pass(
    url: &str,
    services: &Arc<LiveAppServices>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let local_only = services
        .db()
        .read_err(|conn| ferripost_db::repos::get_setting(conn, "privacy.localOnly"))
        .map_err(|_| AppError::Unavailable)?
        .is_some_and(|v| v != "0");
    if crate::views::updates_suppressed(&ferripost_core::ORG_CONFIG, local_only) {
        return Ok(());
    }
    // P1-10: the canonical key is `updates.autoCheck` (ferripost-core
    // settings.rs), NOT the nonexistent `app.autoUpdate`.
    let auto_update = setting_flag(services, "updates.autoCheck");
    match run_update_check_url(
        url,
        local_only,
        auto_update,
        env!("CARGO_PKG_VERSION"),
        cancel,
    )
    .await
    {
        Ok(Some(latest)) => {
            // P1-10: surface the update to the UI, not just eprintln!.
            services.events().publish(AppEvent::UpdateAvailable(latest));
        }
        Ok(None) => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

/// The Updates stage loop. Supervised (P1-14).
pub(crate) async fn run_updates_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let result = updates_pass(UPDATE_CHECK_URL, &services, &cancel).await;
        if !supervise(&cancel, &mut backoff, "updates", result).await {
            return;
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(UPDATE_CHECK_INTERVAL) => {}
        }
    }
}
