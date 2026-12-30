//! Priority IMAP synchronization.
//!
//! `ImapSession` is the async IMAP transport trait; production callers inject a
//! concrete transport implementation and unit tests inject `MockSession`.
//! Supports folder list + SPECIAL-USE inference, CONDSTORE/QRESYNC with
//! independent capability negotiation, typed [`ImapSyncBatch`] completeness,
//! BODYSTRUCTURE part fetching through `mail-parser` (with protected-entity
//! bypass to full raw fetch), per-chunk transactional ingest outside network
//! I/O over `Arc<DbHandle>`, atomic UIDVALIDITY reset + post-ingest metadata
//! relinking, drop-safe priority scheduling, and a hardened op executor.

mod op_executor;
mod scheduler;
mod shared;
mod sync;
mod wire;
mod wire_parse;
mod wire_transport;

pub use op_executor::*;
pub use scheduler::*;
pub use shared::{FoundMailbox, SharedNamespace, find_shared_mailboxes};
pub use sync::*;
pub use wire::*;
pub(crate) use wire_transport::{
    WireError, build_tls_config, imap_io, read_exact_chunked, read_line_bounded, write_all_chunked,
};
pub use wire_transport::{
    probe_loopback_smtp_implicit_tls, probe_loopback_tls_mode, sign_in_rejected,
};

use std::sync::Arc;

use ferripost_core::{AccountId, AppError, FolderId, ServiceFuture};
use ferripost_db::DbHandle;
use tokio_util::sync::CancellationToken;

/// IMAP folder flags from a LIST response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImapFolderInfo {
    pub path: String,
    pub delimiter: Option<String>,
    pub special_use: Option<String>,
    pub flags: Vec<String>,
}

/// IMAP message envelope (headers + flags + metadata, no body).
#[derive(Debug, Clone, Default)]
pub struct ImapEnvelope {
    pub uid: u32,
    pub gm_msgid: Option<String>,
    pub gm_thrid: Option<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: Option<String>,
    pub from_addr: Option<String>,
    pub from_name: Option<String>,
    pub to: Vec<ferripost_db::repos::messages::Recipient>,
    pub cc: Vec<ferripost_db::repos::messages::Recipient>,
    pub reply_to: Vec<ferripost_db::repos::messages::Recipient>,
    pub date: Option<i64>,
    pub internal_date: Option<i64>,
    pub size: Option<i64>,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
    pub has_attachments: bool,
    pub mod_seq: Option<u64>,
    pub list_unsubscribe: bool,
    pub list_unsubscribe_url: Option<String>,
    pub list_unsubscribe_post: bool,
}

/// A BODYSTRUCTURE part descriptor for targeted part fetching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyStructurePart {
    pub part_id: String,
    pub mime_type: String,
    pub filename: Option<String>,
    pub content_id: Option<String>,
    pub size: usize,
    pub encoding: Option<String>,
}

/// Mailbox status from SELECT/EXAMINE.
#[derive(Debug, Clone, Default)]
pub struct MailboxStatus {
    pub uidvalidity: u64,
    pub uidnext: u64,
    pub highest_modseq: Option<u64>,
    pub exists: u64,
    /// True when the server advertised CONDSTORE.
    pub condstore: bool,
    /// True when the server advertised QRESYNC (separate from CONDSTORE).
    pub qresync: bool,
}

/// A vanished UID range from a QRESYNC/CONDSTORE response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VanishedRange {
    pub start: u32,
    pub end: u32,
}

/// Flag update for a single UID (from CONDSTORE FETCH CHANGEDSINCE).
#[derive(Debug, Clone)]
pub struct ImapFlagUpdate {
    pub uid: u32,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub mod_seq: u64,
}

/// Typed IMAP sync batch distinguishing complete authoritative snapshots,
/// incremental CONDSTORE/QRESYNC deltas, and incomplete/interrupted fetches
/// (analogous to `ferripost_dav::dav::sync_collection::SyncBatch`).
#[derive(Debug, Clone)]
pub enum ImapSyncBatch {
    /// Complete authoritative envelope snapshot for the queried UID range.
    CompleteSnapshot {
        uid_start: u32,
        uid_end: u32,
        envelopes: Vec<ImapEnvelope>,
    },
    /// Authoritative incremental delta from CONDSTORE (+ optional QRESYNC).
    Incremental {
        flag_updates: Vec<ImapFlagUpdate>,
        vanished: Vec<VanishedRange>,
        qresync_authoritative: bool,
    },
    /// Incomplete fetch: local rows MUST NOT be deleted and cursors MUST NOT advance.
    Incomplete { envelopes: Vec<ImapEnvelope> },
}

impl ImapSyncBatch {
    /// Only a successfully completed FETCH for this exact range can authorize
    /// either cursor advancement or expunges. UID gaps are valid in IMAP.
    fn complete_range(&self, start: u32, end: u32) -> Result<&[ImapEnvelope], AppError> {
        let Self::CompleteSnapshot {
            uid_start,
            uid_end,
            envelopes,
        } = self
        else {
            return Err(AppError::Unavailable);
        };
        let mut seen = std::collections::HashSet::new();
        if start == 0
            || start > end
            || (*uid_start, *uid_end) != (start, end)
            || envelopes
                .iter()
                .any(|e| !(start..=end).contains(&e.uid) || !seen.insert(e.uid))
        {
            return Err(AppError::InvalidInput);
        }
        Ok(envelopes)
    }

    pub fn is_complete(&self) -> bool {
        !matches!(self, Self::Incomplete { .. })
    }
}

/// Clean async IMAP transport trait.
pub trait ImapSession: Send + Sync {
    fn list_folders(&self, cancel: &CancellationToken) -> ServiceFuture<'_, Vec<ImapFolderInfo>>;

    /// The folders whose path starts with `start`, also those that a server
    /// leaves out of the whole list.
    fn list_folders_below(
        &self,
        start: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<ImapFolderInfo>> {
        let start = start.to_owned();
        let cancel = cancel.clone();
        Box::pin(async move {
            let mut folders = self.list_folders(&cancel).await?;
            folders.retain(|folder| folder.path.starts_with(&start));
            Ok(folders)
        })
    }

    /// Where the server shows folders that are not the user's own. Empty when
    /// it does not say.
    fn shared_namespaces(
        &self,
        _cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<SharedNamespace>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn select(&self, path: &str, cancel: &CancellationToken) -> ServiceFuture<'_, MailboxStatus>;

    fn fetch_envelopes(
        &self,
        path: &str,
        uid_start: u32,
        uid_end: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ImapSyncBatch>;

    fn fetch_raw(
        &self,
        path: &str,
        uid: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<u8>>;

    /// Whole messages in one round trip. Messages that are gone are left out.
    fn fetch_raw_batch(
        &self,
        path: &str,
        uids: &[u32],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<(u32, Vec<u8>)>> {
        let path = path.to_owned();
        let uids = uids.to_vec();
        let cancel = cancel.clone();
        Box::pin(async move {
            let mut messages = Vec::with_capacity(uids.len());
            for uid in uids {
                messages.push((uid, self.fetch_raw(&path, uid, &cancel).await?));
            }
            Ok(messages)
        })
    }

    /// The first UID that arrived on or after `since_ms`, or `None` when no
    /// message is that recent.
    fn first_uid_since(
        &self,
        _path: &str,
        _since_ms: i64,
        _cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Option<u32>> {
        Box::pin(async { Ok(Some(1)) })
    }

    /// Waits up to `limit` for a change in the mailbox and returns whether
    /// there was one. `PolicyDenied` when the server cannot do that.
    fn wait_for_change(
        &self,
        _path: &str,
        _limit: std::time::Duration,
        _cancel: &CancellationToken,
    ) -> ServiceFuture<'_, bool> {
        Box::pin(async { Err(AppError::PolicyDenied) })
    }

    fn fetch_bodystructure(
        &self,
        path: &str,
        uid: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<BodyStructurePart>>;

    fn fetch_part(
        &self,
        path: &str,
        uid: u32,
        part: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<u8>>;

    fn fetch_changed_since(
        &self,
        path: &str,
        mod_seq: u64,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<ImapFlagUpdate>>;

    fn fetch_vanished(
        &self,
        path: &str,
        mod_seq: u64,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<VanishedRange>>;

    fn store_flags(
        &self,
        path: &str,
        uids: &[u32],
        add: &[String],
        remove: &[String],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()>;

    fn move_messages(
        &self,
        path: &str,
        uids: &[u32],
        target: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()>;

    fn delete_messages(
        &self,
        path: &str,
        uids: &[u32],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()>;

    fn append_message(
        &self,
        path: &str,
        flags: &[String],
        raw: &[u8],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()>;

    /// Current UIDVALIDITY of the selected mailbox (for op verification).
    fn current_uidvalidity(&self, path: &str, cancel: &CancellationToken)
    -> ServiceFuture<'_, u64>;
}

/// Folder sync priority: interactive foreground reads and user ops preempt
/// background body backfill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncPriority {
    Background = 0,
    Normal = 1,
    Foreground = 2,
    Interactive = 3,
}

/// Per-account sync engine over `Arc<DbHandle>` and an async [`ImapSession`].
///
/// Network I/O runs asynchronously outside any SQLite transaction; each
/// envelope chunk commits in its own short [`DbHandle::write_with`] alongside
/// its durable `UIDNEXT` advance. Real [`AppError`] variants propagate cleanly,
/// cancellation is wired end-to-end, and background permits observe preemption.
pub struct ImapSyncEngineHandle {
    pub account: AccountId,
    pub session: Arc<dyn ImapSession>,
    pub scheduler: Arc<PriorityScheduler>,
    pub db: Arc<DbHandle>,
    cancel: CancellationToken,
    since_ms: Option<i64>,
}

impl ImapSyncEngineHandle {
    pub fn new(
        account: AccountId,
        session: Arc<dyn ImapSession>,
        scheduler: Arc<PriorityScheduler>,
        db: Arc<DbHandle>,
    ) -> Self {
        Self {
            account,
            session,
            scheduler,
            db,
            cancel: CancellationToken::new(),
            since_ms: None,
        }
    }

    /// The first sync of a folder skips messages older than this.
    pub fn since(mut self, since_ms: Option<i64>) -> Self {
        self.since_ms = since_ms;
        self
    }

    pub fn with_cancellation(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Syncs a folder at an explicit priority and cancellation token.
    pub async fn sync_with_priority(
        &self,
        folder: FolderId,
        priority: SyncPriority,
        cancel: &CancellationToken,
    ) -> Result<(), AppError> {
        let linked = self.cancel.child_token();
        let combined = if cancel.is_cancelled() {
            linked.cancel();
            linked
        } else {
            linked
        };
        if combined.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let permit = self.scheduler.acquire(priority, cancel).await?;
        let active_cancel = if cancel.is_cancelled() || self.cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        } else {
            cancel
        };
        sync::sync_folder(
            self.session.as_ref(),
            &self.db,
            self.account,
            folder,
            self.since_ms,
            active_cancel,
            &permit.preempted,
        )
        .await
    }
}
