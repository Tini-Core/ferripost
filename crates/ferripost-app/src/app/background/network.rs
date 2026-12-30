//! The Network stage's IMAP side: folder discovery, op-queue drain,
//! body backfill, loopback TLS greeting probe, and a
//! supervised loop that never dies on a transient error.
//!
//! Sync up to four accounts concurrently on the local Tokio runtime.
//! Each account has its own connection and serializes its folder operations.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AccountId, AppError, AppEvent, FolderId};
use ferripost_db::repos;
use ferripost_mail::imap::{
    IMAP_CONNECT_TIMEOUT, IMAP_IO_TIMEOUT, ImapAuth, ImapSession, ImapSyncEngineHandle,
    ImapTlsMode, LoopbackPinning, PriorityScheduler, SyncPriority, WireImapConfig,
};
use ferripost_mail::loopback_tls::{PinStore, PinningLoopbackVerifier};
use ferripost_mail::smtp::SmtpConfig;
use futures_util::{FutureExt as _, StreamExt, stream::FuturesUnordered};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::super::accounts::password_label;
use super::super::intake::store_raw_mail;
use super::super::services::LiveAppServices;
use super::{
    IMAP_SYNC_INTERVAL, SUPERVISE_MAX_BACKOFF, SUPERVISE_MIN_BACKOFF, is_oauth, supervise,
    vault_string,
};

/// Mail texts fetched in one request.
const BODY_BATCH: usize = 10;
const BODY_BATCH_BYTES: i64 = 16 * 1024 * 1024;
/// How long one IDLE lasts. Short enough to notice a dead connection soon.
const WATCH_LIMIT: Duration = Duration::from_secs(300);
const WATCH_MAX_BACKOFF: Duration = Duration::from_secs(600);
/// How often an inbox without IDLE is read.
const POLL_INTERVAL: Duration = Duration::from_secs(120);

fn oauth_access(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
) -> Result<Zeroizing<String>, AppError> {
    if let Some(client) = services.oauth.for_type(account.credential_type) {
        return client
            .cached_access_token(&format!("account:{}", account.login_id()))
            .ok_or(AppError::Unavailable);
    }
    vault_string(
        services,
        &super::super::accounts::oauth_access_label(account.login_id()),
    )
    .map(Zeroizing::new)
}

/// Resolves one account's wire IMAP configuration. For loopback hosts
/// (Proton Bridge) the TLS mode comes from the greeting probe cache
/// — the port alone cannot distinguish STARTTLS from implicit TLS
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
            user: account.login_name().to_owned(),
            access_token: oauth_access(services, account)?,
        }
    } else {
        ImapAuth::Password {
            user: account.login_name().to_owned(),
            password: Zeroizing::new(vault_string(services, &password_label(account.login_id()))?),
        }
    };
    let loopback_pinning = if loopback {
        let pin_store: Arc<dyn PinStore> = services.pin_store().clone();
        Some(LoopbackPinning {
            pin_store,
            account_id: account.login_id(),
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
/// by the caller), vault credentials, loopback pin verifier for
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
        vault_string(services, &password_label(account.login_id()))?
    };
    let loopback = ferripost_core::is_loopback_host(&account.smtp_host);
    let implicit_tls = if loopback {
        probed_implicit_tls.unwrap_or(port == 465)
    } else {
        port == 465
    };
    let loopback_verifier = if loopback {
        let account_id = AccountId::try_from(account.login_id())?;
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
        username: Some(account.login_name().to_owned()),
        credential: Some(Zeroizing::new(credential)),
        xoauth2: is_oauth(account),
        loopback_verifier,
    })
}

/// Background connections, one per account. They stay open between passes.
#[derive(Default)]
struct Connections(HashMap<i64, Arc<dyn ImapSession>>);

impl Connections {
    async fn get(
        &mut self,
        services: &LiveAppServices,
        account: &repos::AccountRecord,
        cancel: &CancellationToken,
    ) -> Result<Arc<dyn ImapSession>, AppError> {
        if let Some(session) = self.0.get(&account.id) {
            return Ok(Arc::clone(session));
        }
        let session = services
            .mail_sessions()
            .connect(services, account, cancel)
            .await?;
        self.0.insert(account.id, Arc::clone(&session));
        Ok(session)
    }
}

/// How much of an account a pass covers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Everything,
    Inbox,
}

/// The start of the period an account keeps, or `None` for all mail. Folders
/// the search covers go back further by default.
fn sync_since(account: &repos::AccountRecord, searchable: bool) -> Option<i64> {
    const DAY_MS: i64 = 24 * 3_600 * 1_000;
    let days = match account.sync_days {
        Some(0) => return None,
        Some(days) => days,
        None if searchable => 183,
        None => 90,
    };
    Some(chrono::Utc::now().timestamp_millis() - days * DAY_MS)
}

/// Whether mail in this folder is read completely, not only listed. That holds
/// for the user's own folders too: who files a mail wants to find it again.
fn is_searchable(folder: &repos::FolderRecord) -> bool {
    folder.sync_mode == repos::SyncMode::Full
        && matches!(
            folder.role.as_deref(),
            None | Some("\\Inbox" | "\\Sent" | "\\Archive")
        )
}

fn folders_of(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<Vec<repos::FolderRecord>, AppError> {
    Ok(services
        .db()
        .read_err::<_, ferripost_db::DbError>(|conn| repos::list_folders(conn, account_id))?)
}

/// Sends queued changes, then reads the folders in `scope`.
async fn sync_account(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    session: &Arc<dyn ImapSession>,
    scope: Scope,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let account_id = AccountId::try_from(account.id)?;
    if scope == Scope::Everything {
        // A new account has no folders yet; discovery comes first.
        let db = services.db().dedicated_connection()?;
        ferripost_mail::imap::sync_folder_list(session.as_ref(), &db, account_id, cancel).await?;
    }
    send_changes(services, account, session, cancel).await?;

    let mut folders = folders_of(services, account.id)?;
    folders
        .retain(|folder| scope == Scope::Everything || folder.role.as_deref() == Some("\\Inbox"));
    // The inbox is what the user looks at first.
    folders.sort_by_key(|folder| folder.role.as_deref() != Some("\\Inbox"));
    let mut result = Err(AppError::Unavailable);
    for folder in &folders {
        if read_folder(services, account, session, folder, cancel).await? {
            result = Ok(());
        }
    }
    result
}

/// Reads what is new in one folder. A failure is reported and does not hold up
/// the others. Returns whether it worked.
async fn read_folder(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    session: &Arc<dyn ImapSession>,
    folder: &repos::FolderRecord,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let folder_id = FolderId::try_from(folder.id)?;
    let engine = ImapSyncEngineHandle::new(
        AccountId::try_from(account.id)?,
        Arc::clone(session),
        PriorityScheduler::new(cancel.clone()),
        services.db().clone(),
    )
    .with_cancellation(cancel.clone())
    .since(sync_since(account, is_searchable(folder)));
    match engine
        .sync_with_priority(folder_id, SyncPriority::Background, cancel)
        .await
    {
        Ok(()) => {
            services
                .events()
                .publish(AppEvent::FolderChanged(folder_id));
            Ok(true)
        }
        Err(AppError::Cancelled) => Err(AppError::Cancelled),
        Err(error) => {
            services.report("folder sync", &error);
            Ok(false)
        }
    }
}

/// Carries out queued moves and flag changes on the server, and reads the
/// folders that mail was moved into, so that it shows up there.
async fn send_changes(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    session: &Arc<dyn ImapSession>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let account_id = AccountId::try_from(account.id)?;
    let targets = services.db().read_err::<_, ferripost_db::DbError>(|conn| {
        repos::waiting_move_targets(conn, account.id)
    })?;
    let mut folders = folders_of(services, account.id)?;
    folders.retain(|folder| targets.contains(&folder.id));
    // The first look at a folder leaves out mail from before the chosen period.
    // After it, whatever arrives is read. So it comes before the move, or an
    // old mail would be gone from the app.
    for folder in folders.iter().filter(|folder| folder.uidnext.is_none()) {
        read_folder(services, account, session, folder, cancel).await?;
    }
    let sent = {
        let db = services.db().dedicated_connection()?;
        ferripost_mail::imap::process_op_queue(session.as_ref(), &db, account_id, cancel).await?
    };
    if sent > 0 {
        for folder in &folders {
            read_folder(services, account, session, folder, cancel).await?;
        }
    }
    Ok(())
}

/// Runs `sync_account` and tries once more on a new connection: servers close
/// idle connections, and access tokens expire.
async fn sync_with_retry(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    connections: &mut Connections,
    scope: Scope,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let _work = ferripost_core::work("mail.sync");
    let reused = connections.0.contains_key(&account.id);
    let session = connections.get(services, account, cancel).await?;
    let mut result = sync_account(services, account, &session, scope, cancel).await;
    if reused && matches!(result, Err(ref error) if *error != AppError::Cancelled) {
        connections.0.remove(&account.id);
        let session = connections.get(services, account, cancel).await?;
        result = sync_account(services, account, &session, scope, cancel).await;
    }
    if result.is_err() {
        connections.0.remove(&account.id);
    }
    result
}

/// Fetches the next few missing mail texts of an account, newest first.
/// Returns whether there may be more.
async fn load_bodies(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    session: &dyn ImapSession,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let _work = ferripost_core::work("mail.bodies");
    let mut more = false;
    for folder in folders_of(services, account.id)?
        .iter()
        .filter(|folder| is_searchable(folder))
    {
        let since = sync_since(account, true).unwrap_or(0);
        let mut pending = services.db().read_err::<_, ferripost_db::DbError>(|conn| {
            repos::list_pending_body_backfill(conn, folder.id, since, BODY_BATCH)
        })?;
        if pending.is_empty() {
            continue;
        }
        more = true;
        let mut bytes = 0;
        let fitting = pending
            .iter()
            .take_while(|mail| {
                bytes += mail.size;
                bytes <= BODY_BATCH_BYTES
            })
            .count();
        pending.truncate(fitting.max(1));
        let uids: Vec<u32> = pending
            .iter()
            .filter_map(|mail| u32::try_from(mail.uid).ok())
            .collect();
        let sources = session.fetch_raw_batch(&folder.path, &uids, cancel).await?;
        for mail in &pending {
            let source = sources
                .iter()
                .find(|(uid, _)| i64::from(*uid) == mail.uid)
                .map(|(_, source)| source);
            let stored =
                source.is_some_and(|source| store_raw_mail(services, mail.id, source).is_ok());
            if !stored && services.db().disk_full() {
                // Not the fault of the mail, so it keeps its attempts.
                return Err(AppError::Unavailable);
            }
            if !stored {
                services.db().write_err::<_, ferripost_db::DbError>(|tx| {
                    repos::record_body_attempt(tx, mail.id)
                })?;
            }
        }
        services
            .events()
            .publish(AppEvent::FolderChanged(FolderId::try_from(folder.id)?));
    }
    Ok(more)
}

/// Reports new mail in one inbox as it arrives (IMAP IDLE), or asks for a look
/// every two minutes when the server does not offer that.
async fn watch_inbox(
    services: Arc<LiveAppServices>,
    account: repos::AccountRecord,
    changed: mpsc::Sender<i64>,
    cancel: CancellationToken,
) {
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        let result = watch_until_error(&services, &account, &changed, &mut backoff, &cancel).await;
        match &result {
            AppError::Cancelled => return,
            AppError::PolicyDenied => backoff = POLL_INTERVAL,
            // The next full pass reports this.
            error if *error == ferripost_mail::imap::sign_in_rejected() => return,
            _ => {}
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(backoff) => {}
        }
        if result == AppError::PolicyDenied && changed.send(account.id).await.is_err() {
            return;
        }
        backoff = (backoff * 2).min(WATCH_MAX_BACKOFF);
    }
}

async fn watch_until_error(
    services: &LiveAppServices,
    account: &repos::AccountRecord,
    changed: &mpsc::Sender<i64>,
    backoff: &mut Duration,
    cancel: &CancellationToken,
) -> AppError {
    let inbox = match folders_of(services, account.id) {
        Ok(folders) => folders
            .into_iter()
            .find(|folder| folder.role.as_deref() == Some("\\Inbox")),
        Err(error) => return error,
    };
    let Some(inbox) = inbox else {
        return AppError::Unavailable;
    };
    let session = match services
        .mail_sessions()
        .connect(services, account, cancel)
        .await
    {
        Ok(session) => session,
        Err(error) => return error,
    };
    loop {
        match session
            .wait_for_change(&inbox.path, WATCH_LIMIT, cancel)
            .await
        {
            Ok(news) => {
                *backoff = SUPERVISE_MIN_BACKOFF;
                if news && changed.send(account.id).await.is_err() {
                    return AppError::Cancelled;
                }
            }
            Err(error) => return error,
        }
    }
}

/// One full pass over every account. The AI queue announces new mail once it
/// knows how important it is.
async fn sync_everything(
    services: &LiveAppServices,
    accounts: &[repos::AccountRecord],
    connections: &mut Connections,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let mut passes: FuturesUnordered<_> = accounts
        .iter()
        .map(|account| {
            let mut own = Connections::default();
            if let Some(session) = connections.0.remove(&account.id) {
                own.0.insert(account.id, session);
            }
            async move {
                if services.mail_sync.sign_in_needed(account.id) {
                    let rejected = Err(ferripost_mail::imap::sign_in_rejected());
                    return (account.id, own, rejected);
                }
                services.mail_sync.started(account.id, services.events());
                // A crash over one account leaves the others in sync.
                let pass = sync_with_retry(services, account, &mut own, Scope::Everything, cancel);
                let pass = std::panic::AssertUnwindSafe(pass).catch_unwind().await;
                let result = pass.unwrap_or(Err(AppError::Unavailable));
                services
                    .mail_sync
                    .ended(account.id, &result, services.events());
                (account.id, own, result)
            }
        })
        .collect();
    let mut any_synced = accounts.is_empty();
    let mut failed = Vec::new();
    while let Some((id, own, result)) = passes.next().await {
        connections.0.extend(own.0);
        match result {
            Ok(()) => any_synced = true,
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(error) => {
                services.report("mail sync", &error);
                // A rejected sign-in has a notice of its own.
                if !services.mail_sync.sign_in_needed(id) {
                    failed.push(id);
                }
            }
        }
    }
    if services.mail_sync.take_asked() && !failed.is_empty() {
        let events = services.events();
        events.publish(AppEvent::SyncRequestFailed(failed));
    }
    if any_synced {
        Ok(())
    } else {
        Err(AppError::Unavailable)
    }
}

/// Why the loop goes on.
enum Wake {
    Stop,
    /// The time for a full pass has come.
    Everything,
    /// The user asked for one.
    Requested,
    AccountsChanged,
    Inbox(i64),
    /// The user moved or marked mail.
    Changes,
}

async fn next_wake(
    events: &mut broadcast::Receiver<AppEvent>,
    inboxes: &mut mpsc::Receiver<i64>,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Wake {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return Wake::Stop,
            Some(account) = inboxes.recv() => return Wake::Inbox(account),
            event = events.recv() => match event {
                Ok(AppEvent::AccountChanged(_)) => return Wake::AccountsChanged,
                Ok(AppEvent::MessageChanged(_)) => return Wake::Changes,
                Ok(AppEvent::SyncRequested) => return Wake::Requested,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => return Wake::Changes,
                Err(broadcast::error::RecvError::Closed) => return Wake::Stop,
            },
            _ = tokio::time::sleep_until(deadline) => return Wake::Everything,
        }
    }
}

/// Keeps all accounts in sync: a full pass at the start and every
/// [`IMAP_SYNC_INTERVAL`], the inbox as soon as the server reports news, and
/// the user's changes right away. In between it loads missing mail texts.
pub(crate) async fn run_network_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut events = services.events().subscribe();
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    while !cancel.is_cancelled() {
        // Ends the watchers of the previous round.
        let round = cancel.child_token();
        let _end_round = round.clone().drop_guard();
        services.mail_sessions().reset();
        let mut connections = Connections::default();
        let Ok(accounts) = services.account_records() else {
            if !supervise(
                &services,
                &cancel,
                &mut backoff,
                "network",
                Err(AppError::Unavailable),
            )
            .await
            {
                return;
            }
            continue;
        };
        let (news, mut inboxes) = mpsc::channel(8);
        let mut watching = false;
        loop {
            let result = sync_everything(&services, &accounts, &mut connections, &cancel).await;
            if result.is_err() {
                let deadline = tokio::time::Instant::now() + backoff;
                backoff = (backoff * 2).min(SUPERVISE_MAX_BACKOFF);
                match next_wake(&mut events, &mut inboxes, deadline, &cancel).await {
                    Wake::Stop => return,
                    Wake::AccountsChanged | Wake::Requested => services.mail_sync.retry(),
                    _ => {}
                }
                break;
            }
            backoff = SUPERVISE_MIN_BACKOFF;
            if !watching {
                // Only now every account knows its inbox.
                watching = true;
                for account in &accounts {
                    tokio::spawn(watch_inbox(
                        Arc::clone(&services),
                        account.clone(),
                        news.clone(),
                        round.clone(),
                    ));
                }
            }
            let deadline = tokio::time::Instant::now() + IMAP_SYNC_INTERVAL;
            match serve(
                &services,
                &accounts,
                &mut connections,
                &mut events,
                &mut inboxes,
                deadline,
                &cancel,
            )
            .await
            {
                Wake::Stop => return,
                Wake::AccountsChanged => {
                    services.mail_sync.retry();
                    break;
                }
                Wake::Requested => services.mail_sync.retry(),
                _ => {}
            }
        }
    }
}

/// Between two full passes: answers wakes and works off missing mail texts.
async fn serve(
    services: &LiveAppServices,
    accounts: &[repos::AccountRecord],
    connections: &mut Connections,
    events: &mut broadcast::Receiver<AppEvent>,
    inboxes: &mut mpsc::Receiver<i64>,
    deadline: tokio::time::Instant,
    cancel: &CancellationToken,
) -> Wake {
    let mut missing: Vec<&repos::AccountRecord> = accounts.iter().collect();
    loop {
        let wake = next_wake(events, inboxes, deadline, cancel);
        let wake = if missing.is_empty() {
            wake.await
        } else if let Ok(wake) = tokio::time::timeout(Duration::from_millis(20), wake).await {
            wake
        } else {
            let mut left = Vec::new();
            for account in missing {
                let loaded = match connections.get(services, account, cancel).await {
                    Ok(session) => load_bodies(services, account, session.as_ref(), cancel).await,
                    Err(error) => Err(error),
                };
                match loaded {
                    Ok(true) => left.push(account),
                    Ok(false) => {}
                    Err(AppError::Cancelled) => return Wake::Stop,
                    // The next pass tries again on a new connection.
                    Err(error) => {
                        services.report("mail texts", &error);
                        connections.0.remove(&account.id);
                    }
                }
            }
            missing = left;
            continue;
        };
        match wake {
            Wake::Inbox(id) => {
                let Some(account) = accounts.iter().find(|account| account.id == id) else {
                    continue;
                };
                let scope = Scope::Inbox;
                if let Err(error) =
                    sync_with_retry(services, account, connections, scope, cancel).await
                {
                    services.report("inbox sync", &error);
                }
                if !missing.iter().any(|known| known.id == id) {
                    missing.push(account);
                }
            }
            Wake::Changes => {
                for account in accounts {
                    if !has_ready_changes(services, account.id) {
                        continue;
                    }
                    for _ in 0..2 {
                        let sent = match connections.get(services, account, cancel).await {
                            Ok(session) => send_changes(services, account, &session, cancel).await,
                            Err(error) => Err(error),
                        };
                        if sent.is_ok() {
                            // Moved mail comes back without its text.
                            if !missing.iter().any(|known| known.id == account.id) {
                                missing.push(account);
                            }
                            break;
                        }
                        connections.0.remove(&account.id);
                    }
                }
            }
            other => return other,
        }
    }
}

fn has_ready_changes(services: &LiveAppServices, account_id: i64) -> bool {
    let now = chrono::Utc::now().timestamp_millis();
    services
        .db()
        .read_err::<_, ferripost_db::DbError>(|conn| repos::list_ready_ops(conn, account_id, now))
        .is_ok_and(|ops| !ops.is_empty())
}
