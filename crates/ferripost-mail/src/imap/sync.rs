//! Folder sync engine.
//!
//! Architecture:
//! - [`sync_folder`] takes `&Arc<DbHandle>` and runs ALL network I/O outside
//!   any SQLite transaction (never nests `BEGIN`, never spawns a nested tokio
//!   runtime, never holds the global SQLite write lock across I/O).
//! - Each envelope chunk is committed in its own short `DbHandle::write_with`
//!   transaction alongside `message_references` indexing and an atomic
//!   `UIDNEXT` advance for durable rows only.
//! - `CONDSTORE` and `QRESYNC` branch explicitly on `status.condstore` and
//!   `status.qresync` via typed [`ImapSyncBatch`]: an empty `fetch_vanished` on
//!   a QRESYNC server means "nothing vanished" (zero envelope window fetches).
//! - Expunge reconciliation for non-QRESYNC servers covers the FULL stored UID
//!   set in chunks, without double-fetching windows.

use ferripost_core::now_ms;
use std::collections::HashSet;
use std::sync::Arc;

use ferripost_core::{AccountId, AppError, FolderId};
use ferripost_db::DbHandle;
use ferripost_db::repos::folders as folder_repo;
use ferripost_db::repos::messages as msg_repo;
use ferripost_db::repos::{AccountRecord, SharedRoot, list_accounts};
use rusqlite::{Connection, Transaction};
use tokio_util::sync::CancellationToken;

use super::shared::is_selectable;
use super::{ImapEnvelope, ImapFolderInfo, ImapSession, ImapSyncBatch, MailboxStatus};
use crate::threading::{
    ThreadKeyInput, compute_thread_key, index_message_references, merge_late_parent,
};

/// Flag resync chunk size when reconciling UIDs without QRESYNC.
pub const FLAG_RESYNC_WINDOW: u32 = 500;
/// Envelope fetch chunk size.
pub const ENVELOPE_CHUNK: u32 = 200;
/// Gmail folders that must never be synced (duplicate trap).
const GMAIL_SKIP_FLAGS: [&str; 2] = ["\\All", "\\Flagged"];

fn check_stop(cancel: &CancellationToken, preempted: &CancellationToken) -> Result<(), AppError> {
    if cancel.is_cancelled() || preempted.is_cancelled() {
        Err(AppError::Cancelled)
    } else {
        Ok(())
    }
}

/// Syncs a single folder against the shared [`DbHandle`].
///
/// Network I/O runs asynchronously outside any SQLite transaction; every chunk
/// commits in a short [`DbHandle::write_with`] transaction so progress is
/// durable per chunk and the global write lock is never held across I/O.
pub async fn sync_folder(
    session: &dyn ImapSession,
    db: &Arc<DbHandle>,
    account: AccountId,
    folder: FolderId,
    since_ms: Option<i64>,
    cancel: &CancellationToken,
    preempted: &CancellationToken,
) -> Result<(), AppError> {
    check_stop(cancel, preempted)?;
    let account_id = account.0.get();
    let folder_id = folder.0.get();

    let (folder_record, had_prior_local_uids) = db
        .read_with(move |conn| -> Result<_, AppError> {
            let rec = folder_repo::get_folder(conn, folder_id)
                .map_err(|_| AppError::Unavailable)?
                .ok_or(AppError::InvalidInput)?;
            let has_local: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE folder_id = ?1)",
                    [folder_id],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|_| AppError::Unavailable)?
                != 0;
            Ok((rec, has_local))
        })
        .await?;

    if folder_record.account_id != account_id {
        return Err(AppError::InvalidInput);
    }
    if folder_record.sync_mode == folder_repo::SyncMode::Off {
        return Ok(());
    }

    let path = folder_record.path.clone();
    let status = session.select(&path, cancel).await?;
    check_stop(cancel, preempted)?;

    if !(1..=u64::from(u32::MAX)).contains(&status.uidnext)
        || !(1..=u64::from(u32::MAX)).contains(&status.uidvalidity)
    {
        return Err(AppError::InvalidInput);
    }
    let uidvalidity_changed = folder_record
        .uidvalidity
        .is_some_and(|stored| stored != status.uidvalidity as i64);

    if uidvalidity_changed {
        let uv = status.uidvalidity as i64;
        db.write_with(move |tx| -> Result<(), AppError> {
            folder_repo::reset_folder_uidvalidity(tx, folder_id, uv)
                .map_err(|_| AppError::Unavailable)?;
            folder_repo::update_sync_cursors(
                tx,
                folder_id,
                &folder_repo::SyncCursors {
                    uidnext: Some(Some(1)),
                    highest_modseq: Some(None),
                    ..Default::default()
                },
            )
            .map_err(|_| AppError::Unavailable)?;
            Ok(())
        })
        .await?;
    } else if folder_record.uidvalidity.is_none() {
        let uv = status.uidvalidity as i64;
        db.write_with(move |tx| -> Result<(), AppError> {
            folder_repo::update_sync_cursors(
                tx,
                folder_id,
                &folder_repo::SyncCursors {
                    uidvalidity: Some(Some(uv)),
                    ..Default::default()
                },
            )
            .map_err(|_| AppError::Unavailable)?;
            Ok(())
        })
        .await?;
    }

    let server_uidnext = status.uidnext as u32;
    // The first sync starts at the chosen period, not at the oldest message.
    let first_sync = uidvalidity_changed || folder_record.uidnext.is_none();
    let stored_uidnext: u32 = match since_ms.filter(|_| first_sync) {
        Some(since) => match session.first_uid_since(&path, since, cancel).await {
            Ok(first) => first.unwrap_or(server_uidnext).clamp(1, server_uidnext),
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            // Without a usable search everything is read.
            Err(_) => 1,
        },
        None if uidvalidity_changed => 1,
        None => folder_record.uidnext.unwrap_or(1).max(1) as u32,
    };
    let stored_modseq: Option<u64> = if uidvalidity_changed {
        None
    } else {
        folder_record.highest_modseq.map(|m| m as u64)
    };

    // New messages: fetch outside any DB transaction, commit each chunk +
    // UIDNEXT advance atomically in one short write transaction.
    if server_uidnext > stored_uidnext {
        let end = server_uidnext.saturating_sub(1);
        // A long first sync shows the newest mail right away. The cursor
        // stays behind, so an interrupted sync still reads the rest.
        if first_sync && end - stored_uidnext >= ENVELOPE_CHUNK {
            let start = end - (ENVELOPE_CHUNK - 1);
            let batch = session.fetch_envelopes(&path, start, end, cancel).await?;
            check_stop(cancel, preempted)?;
            db.write_with(move |tx| -> Result<(), AppError> {
                let newest = batch.complete_range(start, end)?;
                ingest_envelopes_in_tx(tx, account_id, folder_id, newest)?;
                Ok(())
            })
            .await?;
        }
        let mut uid = stored_uidnext;
        while uid <= end {
            check_stop(cancel, preempted)?;
            let chunk_end = uid.saturating_add(ENVELOPE_CHUNK - 1).min(end);
            let batch = session
                .fetch_envelopes(&path, uid, chunk_end, cancel)
                .await?;
            check_stop(cancel, preempted)?;
            let next_cursor = chunk_end.saturating_add(1) as i64;
            db.write_with(move |tx| -> Result<(), AppError> {
                ingest_envelopes_in_tx(
                    tx,
                    account_id,
                    folder_id,
                    batch.complete_range(uid, chunk_end)?,
                )?;
                folder_repo::update_sync_cursors(
                    tx,
                    folder_id,
                    &folder_repo::SyncCursors {
                        uidnext: Some(Some(next_cursor)),
                        ..Default::default()
                    },
                )
                .map_err(|_| AppError::Unavailable)?;
                Ok(())
            })
            .await?;
            uid = chunk_end.saturating_add(1);
        }
    }

    if uidvalidity_changed {
        db.write_with(move |tx| -> Result<(), AppError> {
            folder_repo::relink_staged_metadata(tx, account_id)
                .map_err(|_| AppError::Unavailable)?;
            Ok(())
        })
        .await?;
    }

    // Flag & expunge sync. On a fresh folder (no prior local UIDs or just
    // reset), every envelope was just fetched with live flags — skip redundant
    // re-fetches.
    let fresh_sync = !had_prior_local_uids || uidvalidity_changed;
    if folder_record.sync_mode == folder_repo::SyncMode::Full
        || folder_record.sync_mode == folder_repo::SyncMode::Flags
    {
        sync_flags_handle(
            session,
            db,
            folder_id,
            &path,
            &status,
            stored_modseq,
            fresh_sync,
            cancel,
            preempted,
        )
        .await?;
    }

    let highest_modseq = status.highest_modseq.map(|m| m as i64);
    let synced_at = now_ms();
    db.write_with(move |tx| -> Result<(), AppError> {
        folder_repo::update_sync_cursors(
            tx,
            folder_id,
            &folder_repo::SyncCursors {
                highest_modseq: Some(highest_modseq),
                last_synced_at: Some(Some(synced_at)),
                ..Default::default()
            },
        )
        .map_err(|_| AppError::Unavailable)?;
        Ok(())
    })
    .await?;

    Ok(())
}

/// Syncs flags and expunges using `Arc<DbHandle>` with typed [`ImapSyncBatch`].
#[allow(clippy::too_many_arguments)]
async fn sync_flags_handle(
    session: &dyn ImapSession,
    db: &Arc<DbHandle>,
    folder_id: i64,
    path: &str,
    status: &MailboxStatus,
    stored_modseq: Option<u64>,
    fresh_sync: bool,
    cancel: &CancellationToken,
    preempted: &CancellationToken,
) -> Result<(), AppError> {
    check_stop(cancel, preempted)?;

    if status.condstore
        && let (Some(stored), Some(_highest)) = (stored_modseq, status.highest_modseq)
    {
        let flag_updates = session.fetch_changed_since(path, stored, cancel).await?;
        check_stop(cancel, preempted)?;

        if status.qresync {
            // QRESYNC is authoritative: an empty vanished list means ZERO
            // expunges (never fall back to fetching envelope windows).
            let vanished = session.fetch_vanished(path, stored, cancel).await?;
            let batch = ImapSyncBatch::Incremental {
                flag_updates,
                vanished,
                qresync_authoritative: true,
            };
            db.write_with(move |tx| apply_sync_batch_in_tx(tx, folder_id, &batch))
                .await?;
            return Ok(());
        }

        // CONDSTORE-only server: apply incremental flag updates first, then
        // reconcile expunges across the FULL stored UID set in chunks.
        let batch = ImapSyncBatch::Incremental {
            flag_updates,
            vanished: Vec::new(),
            qresync_authoritative: false,
        };
        db.write_with(move |tx| apply_sync_batch_in_tx(tx, folder_id, &batch))
            .await?;
        reconcile_full_uid_set_handle(session, db, folder_id, path, cancel, preempted).await?;
        return Ok(());
    }

    // Fresh initial sync already fetched every envelope + live flags.
    if fresh_sync {
        return Ok(());
    }

    // Fallback (no CONDSTORE): reconcile flags AND expunges across the full
    // stored UID set in a SINGLE pass per chunk (zero double-fetching).
    reconcile_full_uid_set_handle(session, db, folder_id, path, cancel, preempted).await
}

/// Partitions sorted stored UIDs into bounded `[start..=end]` fetch spans so
/// every stored UID in the folder is reconciled without a 500-UID cliff.
fn uid_chunks(sorted_uids: &[u32], max_span: u32) -> Vec<(u32, u32)> {
    let mut chunks = Vec::new();
    let mut i = 0;
    while i < sorted_uids.len() {
        let start = sorted_uids[i];
        let limit = start.saturating_add(max_span.saturating_sub(1));
        let mut end = start;
        i += 1;
        while i < sorted_uids.len() && sorted_uids[i] <= limit {
            end = sorted_uids[i];
            i += 1;
        }
        chunks.push((start, end));
    }
    chunks
}

/// Reconciles flags and expunges across ALL stored UIDs of `folder_id` in
/// bounded chunks (network I/O outside transactions, one short write per chunk).
async fn reconcile_full_uid_set_handle(
    session: &dyn ImapSession,
    db: &Arc<DbHandle>,
    folder_id: i64,
    path: &str,
    cancel: &CancellationToken,
    preempted: &CancellationToken,
) -> Result<(), AppError> {
    let local_uids: Vec<u32> = db
        .read_with(move |conn| load_local_uids(conn, folder_id))
        .await?;
    if local_uids.is_empty() {
        return Ok(());
    }
    for (start, end) in uid_chunks(&local_uids, FLAG_RESYNC_WINDOW) {
        check_stop(cancel, preempted)?;
        let batch = session.fetch_envelopes(path, start, end, cancel).await?;
        check_stop(cancel, preempted)?;
        batch.complete_range(start, end)?;
        db.write_with(move |tx| apply_sync_batch_in_tx(tx, folder_id, &batch))
            .await?;
    }
    Ok(())
}

fn load_local_uids(conn: &Connection, folder_id: i64) -> Result<Vec<u32>, AppError> {
    let mut stmt = conn
        .prepare("SELECT uid FROM messages WHERE folder_id = ?1 ORDER BY uid ASC")
        .map_err(|_| AppError::Unavailable)?;
    let rows = stmt
        .query_map([folder_id], |r| r.get::<_, i64>(0))
        .map_err(|_| AppError::Unavailable)?;
    let mut out = Vec::new();
    for row in rows {
        let uid = row.map_err(|_| AppError::Unavailable)?;
        if let Ok(u) = u32::try_from(uid) {
            out.push(u);
        }
    }
    Ok(out)
}

/// Applies a typed [`ImapSyncBatch`] atomically inside an open transaction.
/// Deletions ONLY execute on [`ImapSyncBatch::CompleteSnapshot`] or
/// [`ImapSyncBatch::Incremental`] — never on [`ImapSyncBatch::Incomplete`].
fn apply_sync_batch_in_tx(
    tx: &Transaction<'_>,
    folder_id: i64,
    batch: &ImapSyncBatch,
) -> Result<(), AppError> {
    match batch {
        ImapSyncBatch::CompleteSnapshot {
            uid_start,
            uid_end,
            envelopes,
        } => {
            let updates: Vec<msg_repo::FlagUpdate> = envelopes
                .iter()
                .map(|e| msg_repo::FlagUpdate {
                    uid: i64::from(e.uid),
                    seen: e.seen,
                    flagged: e.flagged,
                    answered: e.answered,
                })
                .collect();
            if !updates.is_empty() {
                msg_repo::apply_flag_updates(tx, folder_id, &updates)
                    .map_err(|_| AppError::Unavailable)?;
            }
            let server_uids: HashSet<i64> = envelopes.iter().map(|e| i64::from(e.uid)).collect();
            let missing_ids: Vec<i64> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, uid FROM messages
                          WHERE folder_id = ?1 AND uid BETWEEN ?2 AND ?3",
                    )
                    .map_err(|_| AppError::Unavailable)?;
                let rows = stmt
                    .query_map(
                        rusqlite::params![folder_id, i64::from(*uid_start), i64::from(*uid_end)],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                    )
                    .map_err(|_| AppError::Unavailable)?;
                let mut ids = Vec::new();
                for row in rows {
                    let (id, uid) = row.map_err(|_| AppError::Unavailable)?;
                    if !server_uids.contains(&uid) {
                        ids.push(id);
                    }
                }
                ids
            };
            if !missing_ids.is_empty() {
                msg_repo::delete_messages_by_ids(tx, &missing_ids)
                    .map_err(|_| AppError::Unavailable)?;
            }
            Ok(())
        }
        ImapSyncBatch::Incremental {
            flag_updates,
            vanished,
            ..
        } => {
            if !flag_updates.is_empty() {
                let updates: Vec<msg_repo::FlagUpdate> = flag_updates
                    .iter()
                    .map(|u| msg_repo::FlagUpdate {
                        uid: i64::from(u.uid),
                        seen: u.seen,
                        flagged: u.flagged,
                        answered: u.answered,
                    })
                    .collect();
                msg_repo::apply_flag_updates(tx, folder_id, &updates)
                    .map_err(|_| AppError::Unavailable)?;
            }
            for range in vanished {
                let ids: Vec<i64> = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT id FROM messages
                              WHERE folder_id = ?1 AND uid BETWEEN ?2 AND ?3",
                        )
                        .map_err(|_| AppError::Unavailable)?;
                    stmt.query_map(
                        rusqlite::params![folder_id, i64::from(range.start), i64::from(range.end)],
                        |r| r.get(0),
                    )
                    .map_err(|_| AppError::Unavailable)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| AppError::Unavailable)?
                };
                if !ids.is_empty() {
                    msg_repo::delete_messages_by_ids(tx, &ids)
                        .map_err(|_| AppError::Unavailable)?;
                }
            }
            Ok(())
        }
        ImapSyncBatch::Incomplete { .. } => Ok(()),
    }
}

/// Ingests a batch of envelopes inside an already-open transaction, indexing
/// `message_references` and running late-parent merges atomically.
pub fn ingest_envelopes_in_tx(
    tx: &Transaction<'_>,
    account_id: i64,
    folder_id: i64,
    envelopes: &[ImapEnvelope],
) -> Result<Vec<String>, AppError> {
    let mut thread_keys = Vec::with_capacity(envelopes.len());
    for env in envelopes {
        if let Some(key) = ingest_one_envelope_in_tx(tx, account_id, folder_id, env)? {
            thread_keys.push(key);
        }
    }
    Ok(thread_keys)
}

fn ingest_one_envelope_in_tx(
    tx: &Transaction<'_>,
    account_id: i64,
    folder_id: i64,
    env: &ImapEnvelope,
) -> Result<Option<String>, AppError> {
    let input = ThreadKeyInput {
        gm_thrid: env.gm_thrid.clone(),
        message_id: env.message_id.clone(),
        in_reply_to: env.in_reply_to.clone(),
        references: env.references.clone(),
        subject: env.subject.clone(),
    };
    let thread_key = compute_thread_key(tx, account_id, &input)?;

    let envelope_input = msg_repo::EnvelopeInput {
        uid: i64::from(env.uid),
        gm_msgid: env.gm_msgid.clone(),
        gm_thrid: env.gm_thrid.clone(),
        message_id: env.message_id.clone(),
        in_reply_to: env.in_reply_to.clone(),
        references: env.references.clone(),
        thread_key: thread_key.clone(),
        subject: env.subject.clone(),
        from_addr: env.from_addr.clone(),
        from_name: env.from_name.clone(),
        to: env.to.clone(),
        cc: env.cc.clone(),
        reply_to: env.reply_to.clone(),
        date: env.date,
        internal_date: env.internal_date,
        size: env.size,
        seen: env.seen,
        flagged: env.flagged,
        answered: env.answered,
        draft: env.draft,
        has_attachments: env.has_attachments,
        list_unsubscribe: env.list_unsubscribe,
        list_unsubscribe_url: env.list_unsubscribe_url.clone(),
        list_unsubscribe_post: env.list_unsubscribe_post,
    };

    let outcome = msg_repo::upsert_envelope(tx, account_id, folder_id, &envelope_input)
        .map_err(|_| AppError::Unavailable)?;

    if let msg_repo::EnvelopeOutcome::Inserted { message_id, .. } = &outcome {
        index_message_references(
            tx,
            account_id,
            *message_id,
            env.in_reply_to.as_deref(),
            &env.references,
        )?;
        if let Some(mid) = &env.message_id {
            merge_late_parent(tx, account_id, mid, &thread_key)?;
        }
    }

    match outcome {
        msg_repo::EnvelopeOutcome::Inserted { thread_key, .. }
        | msg_repo::EnvelopeOutcome::Updated { thread_key, .. } => Ok(Some(thread_key)),
        msg_repo::EnvelopeOutcome::DuplicateGmailMessage => Ok(None),
    }
}

/// The folders of an account with their roles. Mailboxes of others on the same
/// server stay apart: they give no role to an own account, or a mail could end
/// up in the Sent folder of somebody else.
async fn folders_with_roles(
    session: &dyn ImapSession,
    account: &AccountRecord,
    shared: &[SharedRoot],
    cancel: &CancellationToken,
) -> Result<Vec<(ImapFolderInfo, Option<String>)>, AppError> {
    let (own, others): (Vec<_>, Vec<_>) = if let Some(root) = account.shared_root() {
        let mut list = session.list_folders_below(&root.path, cancel).await?;
        list.retain(|folder| root.relative(&folder.path).is_some() && is_selectable(folder));
        // Some servers show the inbox twice: as the mailbox itself and below it.
        let is_inbox = |folder: &ImapFolderInfo| {
            let name = root.relative(&folder.path).unwrap_or_default();
            folder.path != root.path && name.eq_ignore_ascii_case("INBOX")
        };
        if list.iter().any(is_inbox) {
            list.retain(|folder| folder.path != root.path);
        }
        if list.is_empty() {
            // The access may be taken away for a moment only. What was read stays.
            return Err(AppError::Unavailable);
        }
        (list, Vec::new())
    } else {
        let mut list = session.list_folders(cancel).await?;
        list.retain(|folder| {
            let mut added = shared.iter();
            !added.any(|root| root.relative(&folder.path).is_some())
        });
        let places = session.shared_namespaces(cancel).await?;
        list.into_iter()
            .partition(|folder| !places.iter().any(|place| place.holds(&folder.path)))
    };
    let path = |folder: &ImapFolderInfo| {
        let root = account.shared_root();
        let relative = root.and_then(|root| root.relative(&folder.path));
        relative.unwrap_or(&folder.path).to_owned()
    };
    let paths: Vec<String> = own.iter().map(path).collect();
    let boxes: Vec<ferripost_core::FolderBox> = own
        .iter()
        .zip(&paths)
        .map(|(folder, path)| ferripost_core::FolderBox {
            path,
            delimiter: folder.delimiter.as_deref(),
            special_use: folder.special_use.as_deref(),
        })
        .collect();
    let roles = ferripost_core::infer_special_uses(&boxes);
    let others = others.into_iter().map(|folder| (folder, None));
    Ok(own.into_iter().zip(roles).chain(others).collect())
}

/// Sync the folder list for an account: LIST + SPECIAL-USE inference,
/// skipping Gmail `\All`/`\Flagged` to prevent duplicates.
pub async fn sync_folder_list(
    session: &dyn ImapSession,
    db: &Connection,
    account: AccountId,
    cancel: &CancellationToken,
) -> Result<Vec<folder_repo::FolderRecord>, AppError> {
    let account_id = account.0.get();
    let accounts = list_accounts(db).map_err(|_| AppError::Unavailable)?;
    let record = accounts.iter().find(|record| record.id == account_id);
    let record = record.ok_or(AppError::Unavailable)?;
    let shared: Vec<SharedRoot> = accounts
        .iter()
        .filter(|other| other.id != account_id && other.login_id() == account_id)
        .filter_map(|other| other.shared_root().cloned())
        .collect();
    let list = folders_with_roles(session, record, &shared, cancel).await?;

    let tx = db
        .unchecked_transaction()
        .map_err(|_| AppError::Unavailable)?;

    let mut listed = Vec::new();
    for (info, special_use) in &list {
        let skip = info
            .flags
            .iter()
            .any(|f| GMAIL_SKIP_FLAGS.contains(&f.as_str()))
            || special_use
                .as_deref()
                .is_some_and(|s| GMAIL_SKIP_FLAGS.contains(&s));
        if skip || !is_selectable(info) {
            continue;
        }

        let sync_mode = match special_use.as_deref() {
            Some("\\Inbox") | Some("\\Sent") | Some("\\Archive") | Some("\\Junk") => {
                folder_repo::SyncMode::Full
            }
            Some("\\Trash") => folder_repo::SyncMode::Flags,
            // The user's own folders are decided on below.
            _ => folder_repo::SyncMode::Off,
        };

        listed.push(info.path.as_str());
        folder_repo::upsert_folder(
            &tx,
            &folder_repo::UpsertFolder {
                account_id,
                path: info.path.clone(),
                delimiter: info.delimiter.clone(),
                role: special_use.clone(),
                sync_mode,
            },
        )
        .map_err(|_| AppError::Unavailable)?;
    }

    ferripost_db::repos::choose_own_folders(&tx, account_id, &listed)
        .map_err(|_| AppError::Unavailable)?;
    tx.commit().map_err(|_| AppError::Unavailable)?;
    folder_repo::list_folders(db, account_id).map_err(|_| AppError::Unavailable)
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
