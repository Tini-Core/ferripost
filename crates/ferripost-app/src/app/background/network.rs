//! The Network stage's IMAP side: folder discovery (P1-1), op-queue drain
//! (P1-2), body backfill (P1-3), loopback TLS greeting probe (P1-9), and a
//! supervised loop that never dies on a transient error (P1-14).
//!
//! Sync up to four accounts concurrently on the local Tokio runtime.
//! Each account has its own connection and serializes its folder operations.

use std::collections::HashMap;
use std::sync::Arc;

use ferripost_core::{AccountId, AppError, AppEvent, FolderId};
use ferripost_db::repos;
use ferripost_mail::imap::{
    IMAP_CONNECT_TIMEOUT, IMAP_IO_TIMEOUT, ImapAuth, ImapSessionFactory, ImapSyncEngineHandle,
    ImapTlsMode, LoopbackPinning, PriorityScheduler, SyncPriority, WireImapConfig,
    probe_loopback_tls_mode, wire_session_factory,
};
use ferripost_mail::loopback_tls::{PinStore, PinningLoopbackVerifier};
use ferripost_mail::smtp::SmtpConfig;
use futures_util::{StreamExt, stream};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::super::accounts::password_label;
use super::super::services::{LiveAppServices, NotificationKind};
use super::{
    IMAP_SYNC_INTERVAL, SUPERVISE_MIN_BACKOFF, hide_content_setting, is_oauth, supervise,
    vault_string,
};

/// How many recent messages per inbox folder get a body backfill per cycle
/// (P1-3, bounded so background work never starves foreground reads).
const BODY_BACKFILL_BATCH: usize = 25;

fn oauth_access(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
) -> Result<Zeroizing<String>, AppError> {
    if let Some(client) = services.oauth.for_type(account.credential_type) {
        return client
            .cached_access_token(&format!("account:{}", account.id))
            .ok_or(AppError::Unavailable);
    }
    vault_string(
        services,
        &super::super::accounts::oauth_access_label(account.id),
    )
    .map(Zeroizing::new)
}

/// Resolves one account's wire IMAP configuration. For loopback hosts
/// (Proton Bridge) the TLS mode comes from the greeting probe cache
/// (P1-9) — the port alone cannot distinguish STARTTLS from implicit TLS
/// on 1143/1025. Non-loopback keeps the port heuristic (993 → implicit,
/// 143 → STARTTLS). The TOFU pin store pairs with the account id in one
/// [`LoopbackPinning`] so the invalid combination is unrepresentable.
pub fn resolve_imap_config(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    probed_tls_mode: Option<ImapTlsMode>,
) -> Result<WireImapConfig, AppError> {
    let port = u16::try_from(account.imap_port).map_err(|_| AppError::InvalidInput)?;
    let loopback = ferripost_core::is_loopback_host(&account.imap_host);
    let tls_mode = if loopback {
        probed_tls_mode.unwrap_or(if port == 143 {
            ImapTlsMode::StartTls
        } else {
            ImapTlsMode::ImplicitTls
        })
    } else if port == 143 {
        ImapTlsMode::StartTls
    } else {
        ImapTlsMode::ImplicitTls
    };
    let auth = if is_oauth(account) {
        ImapAuth::XOAuth2 {
            user: account.email.clone(),
            access_token: oauth_access(services, account)?,
        }
    } else {
        ImapAuth::Password {
            user: account.email.clone(),
            password: Zeroizing::new(vault_string(services, &password_label(account.id))?),
        }
    };
    let loopback_pinning = if loopback {
        let pin_store: Arc<dyn PinStore> = services.pin_store().clone();
        Some(LoopbackPinning {
            pin_store,
            account_id: account.id,
        })
    } else {
        None
    };
    Ok(WireImapConfig {
        host: account.imap_host.clone(),
        port,
        tls_mode,
        auth,
        loopback_pinning,
        connect_timeout: IMAP_CONNECT_TIMEOUT,
        io_timeout: IMAP_IO_TIMEOUT,
        max_literal_bytes: 64 * 1024 * 1024,
    })
}

/// Builds one account's SMTP configuration: implicit TLS on port 465,
/// STARTTLS elsewhere (loopback hosts use the greeting-probe result passed
/// by the caller, P1-9), vault credentials, loopback pin verifier for
/// bridges.
pub fn build_smtp_config(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    probed_implicit_tls: Option<bool>,
) -> Result<SmtpConfig, AppError> {
    let port = u16::try_from(account.smtp_port).map_err(|_| AppError::InvalidInput)?;
    let credential = if is_oauth(account) {
        oauth_access(services, account)?.to_string()
    } else {
        vault_string(services, &password_label(account.id))?
    };
    let loopback = ferripost_core::is_loopback_host(&account.smtp_host);
    let implicit_tls = if loopback {
        probed_implicit_tls.unwrap_or(port == 465)
    } else {
        port == 465
    };
    let loopback_verifier = if loopback {
        let account_id = AccountId::try_from(account.id)?;
        Some(Arc::new(PinningLoopbackVerifier::new(
            account_id,
            account.smtp_host.clone(),
            port,
            services.pin_store().clone(),
        )))
    } else {
        None
    };
    Ok(SmtpConfig {
        host: account.smtp_host.clone(),
        port,
        implicit_tls,
        username: Some(account.email.clone()),
        credential: Some(Zeroizing::new(credential)),
        xoauth2: is_oauth(account),
        loopback_verifier,
    })
}

/// The session factory resolving each account's wire config on first use.
/// Loopback TLS modes come from the probe cache filled by the sync loop.
fn build_session_factory(
    services: &Arc<LiveAppServices>,
    probe_cache: Arc<tokio::sync::Mutex<HashMap<i64, ImapTlsMode>>>,
) -> ImapSessionFactory {
    let services = Arc::clone(services);
    wire_session_factory(Arc::new(move |account_id: AccountId| {
        let record = services
            .account_records()?
            .into_iter()
            .find(|record| record.id == account_id.0.get())
            .ok_or(AppError::Unavailable)?;
        let probed = probe_cache
            .try_lock()
            .ok()
            .and_then(|cache| cache.get(&record.id).copied());
        resolve_imap_config(&services, &record, probed)
    }))
}

/// Probes the IMAP TLS greeting mode for one loopback account (P1-9) and
/// caches the result for the session factory.
async fn probe_account_tls_mode(
    account: &repos::AccountRecord,
    cache: &Arc<tokio::sync::Mutex<HashMap<i64, ImapTlsMode>>>,
    cancel: &CancellationToken,
) {
    if !ferripost_core::is_loopback_host(&account.imap_host) {
        return;
    }
    let Ok(port) = u16::try_from(account.imap_port) else {
        return;
    };
    let mode =
        probe_loopback_tls_mode(&account.imap_host, port, IMAP_CONNECT_TIMEOUT, cancel).await;
    if let Ok(mut cache) = cache.try_lock() {
        cache.insert(account.id, mode);
    }
}

/// Syncs one account: folder discovery (P1-1), op-queue drain (P1-2),
/// per-folder sync and bounded body backfill (P1-3).
async fn sync_one_account(
    services: &Arc<LiveAppServices>,
    account: &repos::AccountRecord,
    factory: &ImapSessionFactory,
    scheduler: &Arc<PriorityScheduler>,
    dedicated: &rusqlite::Connection,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let account_id = AccountId::try_from(account.id)?;
    let session = factory(account_id);

    // P1-1: discover folders from the server BEFORE listing local ones, so
    // a freshly added account immediately finds INBOX/Sent/Archive/Trash.
    if let Err(error) =
        ferripost_mail::imap::sync_folder_list(session.as_ref(), dedicated, account_id, cancel)
            .await
    {
        eprintln!(
            "ferripost folder discovery failed for account {}: {error:?}",
            account.id
        );
    }

    // P1-2: drain the op queue so queued SetFlags/Move ops actually reach
    // the server (previously zero production callers).
    if let Err(error) =
        ferripost_mail::imap::process_op_queue(session.as_ref(), dedicated, account_id, cancel)
            .await
    {
        eprintln!(
            "ferripost op-queue drain failed for account {}: {error:?}",
            account.id
        );
    }

    let folders = services
        .db()
        .read(|conn| {
            repos::list_folders(conn, account.id).map_err(ferripost_db::DbError::into_rusqlite)
        })
        .map_err(|_| AppError::Unavailable)?;

    let engine = ImapSyncEngineHandle::new(
        account_id,
        session.clone(),
        Arc::clone(scheduler),
        services.db().clone(),
    )
    .with_cancellation(cancel.clone());

    let mut synced_any = false;
    for folder in &folders {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let Ok(folder_id) = FolderId::try_from(folder.id) else {
            continue;
        };
        match engine
            .sync_with_priority(folder_id, SyncPriority::Background, cancel)
            .await
        {
            Ok(()) => {
                synced_any = true;
                if matches!(folder.role.as_deref(), Some("\\Inbox" | "\\Sent")) {
                    backfill_recent_bodies(session.as_ref(), dedicated, folder, cancel).await?;
                }
                services
                    .events()
                    .publish(AppEvent::FolderChanged(folder_id));
            }
            Err(error) => {
                // Log (redacted) and continue with the next folder — one
                // failing folder must not starve the rest (P1-14).
                eprintln!("ferripost sync failed for folder {}: {error:?}", folder.id);
            }
        }
    }

    Ok(synced_any)
}

async fn backfill_recent_bodies(
    session: &dyn ferripost_mail::imap::ImapSession,
    db: &rusqlite::Connection,
    folder: &repos::FolderRecord,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let candidates =
        repos::messages::list_pending_body_backfill(db, folder.id, BODY_BACKFILL_BATCH, 5)
            .map_err(|_| AppError::Unavailable)?;
    for row in candidates {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let uid = u32::try_from(row.uid).map_err(|_| AppError::InvalidInput)?;
        match ferripost_mail::imap::backfill_body(session, db, &folder.path, row.id, uid, cancel)
            .await
        {
            Ok(()) => {}
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(_) => {
                repos::messages::record_body_attempt(db, row.id)
                    .map_err(|_| AppError::Unavailable)?;
            }
        }
    }
    Ok(())
}

/// One full sync pass over every configured account. Returns whether any
/// account synced new mail (detected via max(id) delta, P2 #19).
async fn sync_all_accounts(
    services: &Arc<LiveAppServices>,
    factory: &ImapSessionFactory,
    probe_cache: &Arc<tokio::sync::Mutex<HashMap<i64, ImapTlsMode>>>,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let accounts = services
        .account_records()
        .map_err(|_| AppError::Unavailable)?;
    if accounts.is_empty() {
        return Ok(false);
    }
    let scheduler = Arc::new(PriorityScheduler::new(cancel.clone()));

    let max_id_before = services
        .db()
        .read(|conn| {
            conn.query_row("SELECT coalesce(max(id), 0) FROM messages", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .unwrap_or(0);

    let mut passes = stream::iter(&accounts)
        .map(|account| {
            let scheduler = &scheduler;
            async move {
                services.oauth.refresh(account).await?;
                probe_account_tls_mode(account, probe_cache, cancel).await;
                let dedicated = services
                    .db()
                    .dedicated_connection()
                    .map_err(|_| AppError::Unavailable)?;
                sync_one_account(services, account, factory, scheduler, &dedicated, cancel).await
            }
        })
        .buffer_unordered(4);
    let mut any_synced = false;
    while let Some(result) = passes.next().await {
        match result {
            Ok(synced) => any_synced |= synced,
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(error) => eprintln!("ferripost account sync error: {error:?}"),
        }
    }
    if !any_synced {
        return Err(AppError::Unavailable);
    }

    // P2 #19: detect new mail via max(id) delta, not COUNT(*) (expunges
    // offsetting inserts no longer hide new mail).
    let max_id_after = services
        .db()
        .read(|conn| {
            conn.query_row("SELECT coalesce(max(id), 0) FROM messages", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .unwrap_or(0);
    Ok(max_id_after > max_id_before)
}

/// The Network stage's IMAP loop: sync on startup, on account/folder/message
/// changes and every [`IMAP_SYNC_INTERVAL`]. Supervised (P1-14): a transient
/// error backs off and re-enters instead of killing the loop.
pub(crate) async fn run_network_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let probe_cache = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let factory = build_session_factory(&services, Arc::clone(&probe_cache));
    let mut events = services.events().subscribe();
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let result = sync_all_accounts(&services, &factory, &probe_cache, &cancel).await;
        if let Ok(true) = result {
            // New mail: a generic alert through the lock gate. An unavailable
            // sink (unbundled dev run) is ignored, never fatal.
            let _ = services.deliver_notification(
                "ferripost-new-mail",
                NotificationKind::Mail,
                hide_content_setting(&services),
                "Ferripost",
                "New mail",
            );
        }
        if let Err(error) = result {
            if !supervise(&cancel, &mut backoff, "network", Err(error)).await {
                return;
            }
            continue;
        }
        backoff = SUPERVISE_MIN_BACKOFF;
        let deadline = tokio::time::Instant::now() + IMAP_SYNC_INTERVAL;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep_until(deadline) => break,
                event = events.recv() => match event {
                    Ok(AppEvent::AccountChanged(_))
                    | Ok(AppEvent::MessageChanged(_)) => break,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }
}
