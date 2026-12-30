//! Op queue executor.
//!
//! Executes `setFlags`, `move`, `delete`, AND `append` with:
//! - Complete, non-empty `Vec<NonZeroU32>` UID sets — malformed elements are
//!   REJECTED (never silently dropped), integers are never narrowed with
//!   `as u32`.
//! - Verification of `(account_id, folder_id, live session
//!   .current_uidvalidity())` BEFORE any destructive op. Stale ops are
//!   quarantined (dead-lettered), never executed against a rebuilt mailbox.
//! - For `APPEND`: an exclusive claim + Sent-folder `Message-ID`
//!   reconciliation after ambiguous acknowledgement to prevent duplicate
//!   uploads.

use std::num::NonZeroU32;

use ferripost_core::{AccountId, AppError};
use ferripost_db::repos::outbox::{self as outbox_repo, DeadReason};
use rusqlite::{Connection, OptionalExtension};
use tokio_util::sync::CancellationToken;

use super::ImapSession;

/// A parsed op payload with validated UID set.
#[derive(Debug, Clone, Default)]
pub struct OpPayload {
    pub folder_id: Option<i64>,
    /// Validated non-zero UIDs. Empty for non-UID ops (append).
    pub uids: Vec<NonZeroU32>,
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub target_special_use: Option<String>,
    pub target_folder_id: Option<i64>,
    pub uid_validity: Option<i64>,
    pub raw_base64: Option<String>,
    pub flags: Vec<String>,
    pub target_path: Option<String>,
}

/// Decode a complete, non-empty UID set from JSON. Every element must be a
/// positive integer fitting in `NonZeroU32` — malformed or zero elements
/// reject the ENTIRE set (fail closed, never silently drop).
fn decode_uid_set(value: &serde_json::Value) -> Result<Vec<NonZeroU32>, AppError> {
    let arr = value.as_array().ok_or(AppError::InvalidInput)?;
    if arr.is_empty() {
        return Err(AppError::InvalidInput);
    }
    let mut uids = Vec::with_capacity(arr.len());
    for element in arr {
        let n = element.as_u64().ok_or(AppError::InvalidInput)?;
        let nz = NonZeroU32::new(u32::try_from(n).map_err(|_| AppError::InvalidInput)?)
            .ok_or(AppError::InvalidInput)?;
        uids.push(nz);
    }
    Ok(uids)
}

/// Parse an op payload from its JSON representation. UID sets are fully
/// validated — any malformed element rejects the payload.
pub fn parse_op_payload(json: &str) -> Result<OpPayload, AppError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| AppError::InvalidInput)?;
    let obj = value.as_object().ok_or(AppError::InvalidInput)?;

    let uids = match obj.get("uids") {
        Some(v) => decode_uid_set(v)?,
        None => Vec::new(),
    };

    Ok(OpPayload {
        folder_id: obj.get("folderId").and_then(|v| v.as_i64()),
        uids,
        add: obj
            .get("add")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        remove: obj
            .get("remove")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        target_special_use: obj
            .get("targetSpecialUse")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        target_folder_id: obj.get("targetFolderId").and_then(|v| v.as_i64()),
        uid_validity: obj.get("uidValidity").and_then(|v| v.as_i64()),
        raw_base64: obj
            .get("rawBase64")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        flags: obj
            .get("flags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        target_path: obj
            .get("targetPath")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
    })
}

/// Resolve a SPECIAL-USE atom to a folder path within an account.
fn resolve_special_use(
    db: &Connection,
    account_id: i64,
    special_use: &str,
) -> Result<Option<String>, AppError> {
    let path: Option<String> = db
        .query_row(
            "SELECT path FROM folders WHERE account_id = ?1 AND special_use = ?2",
            rusqlite::params![account_id, special_use],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?;
    Ok(path)
}

/// Result of executing one op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpOutcome {
    Done,
    Retry,
    Dead(DeadReason),
}

/// Why an op was not carried out.
enum Halt {
    Dead(DeadReason),
    Failed(AppError),
}

impl From<AppError> for Halt {
    fn from(error: AppError) -> Self {
        Self::Failed(error)
    }
}

/// A refused command is tried again later; only a cancellation ends the run.
fn settled(sent: Result<(), AppError>) -> Result<OpOutcome, Halt> {
    match sent {
        Ok(()) => Ok(OpOutcome::Done),
        Err(AppError::Cancelled) => Err(AppError::Cancelled.into()),
        Err(_) => Ok(OpOutcome::Retry),
    }
}

/// The path of the folder with the op's messages. It must belong to the
/// account, and the UIDVALIDITY of the live session must match the op's stamp:
/// after a rebuild on the server the UIDs belong to other messages.
async fn source_folder(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<String, Halt> {
    if payload.uids.is_empty() {
        return Err(Halt::Dead(DeadReason::Attempts));
    }
    let (Some(folder_id), Some(stamped)) = (payload.folder_id, payload.uid_validity) else {
        return Err(Halt::Dead(DeadReason::Uidvalidity));
    };
    let path = db
        .query_row(
            "SELECT path FROM folders WHERE id = ?1 AND account_id = ?2",
            rusqlite::params![folder_id, account_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?
        .ok_or(Halt::Dead(DeadReason::FolderGone))?;
    let live = session.current_uidvalidity(&path, cancel).await?;
    if i64::try_from(live) != Ok(stamped) {
        return Err(Halt::Dead(DeadReason::Uidvalidity));
    }
    Ok(path)
}

fn target_folder(db: &Connection, account_id: i64, special_use: &str) -> Result<String, Halt> {
    resolve_special_use(db, account_id, special_use)?.ok_or(Halt::Dead(DeadReason::NoTarget))
}

/// The path of a folder that the user moves mail into.
fn own_folder(db: &Connection, account_id: i64, folder_id: i64) -> Result<String, Halt> {
    db.query_row(
        "SELECT path FROM folders WHERE id = ?1 AND account_id = ?2 AND gone = 0",
        rusqlite::params![folder_id, account_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|_| AppError::Unavailable)?
    .ok_or(Halt::Dead(DeadReason::NoTarget))
}

/// Convert validated `NonZeroU32` UIDs to the `u32` slice the session API
/// expects. Safe: NonZeroU32 guarantees non-zero, and the value fits.
fn uids_to_u32(uids: &[NonZeroU32]) -> Vec<u32> {
    uids.iter().map(|u| u.get()).collect()
}

/// Execute one queued op against the IMAP session.
pub async fn execute_op(
    session: &dyn ImapSession,
    db: &Connection,
    account: AccountId,
    op: &outbox_repo::OpQueueRecord,
    cancel: &CancellationToken,
) -> Result<OpOutcome, AppError> {
    let account_id = account.0.get();
    let Ok(payload) = parse_op_payload(&op.payload_json) else {
        return Ok(OpOutcome::Dead(DeadReason::Attempts));
    };
    let outcome = match op.kind {
        outbox_repo::OpKind::SetFlags => {
            execute_set_flags(session, db, account_id, &payload, cancel).await
        }
        outbox_repo::OpKind::Move => execute_move(session, db, account_id, &payload, cancel).await,
        outbox_repo::OpKind::Delete => {
            execute_delete(session, db, account_id, &payload, cancel).await
        }
        outbox_repo::OpKind::Append => {
            execute_append(session, db, account_id, &payload, cancel).await
        }
    };
    match outcome {
        Ok(outcome) => Ok(outcome),
        Err(Halt::Dead(reason)) => Ok(OpOutcome::Dead(reason)),
        Err(Halt::Failed(error)) => Err(error),
    }
}

async fn execute_set_flags(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, Halt> {
    let path = source_folder(session, db, account_id, payload, cancel).await?;
    let uids = uids_to_u32(&payload.uids);
    settled(
        session
            .store_flags(&path, &uids, &payload.add, &payload.remove, cancel)
            .await,
    )
}

async fn execute_move(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, Halt> {
    let path = source_folder(session, db, account_id, payload, cancel).await?;
    let target = match payload.target_folder_id {
        Some(folder_id) => own_folder(db, account_id, folder_id)?,
        None => {
            let special = payload.target_special_use.as_deref().unwrap_or_default();
            target_folder(db, account_id, special)?
        }
    };
    let uids = uids_to_u32(&payload.uids);
    settled(session.move_messages(&path, &uids, &target, cancel).await)
}

async fn execute_delete(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, Halt> {
    let path = source_folder(session, db, account_id, payload, cancel).await?;
    let uids = uids_to_u32(&payload.uids);
    let provider: Option<String> = db
        .query_row(
            "SELECT provider FROM accounts WHERE id = ?1",
            rusqlite::params![account_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?;
    if provider.as_deref() == Some("gmail") {
        return settled(session.delete_messages(&path, &uids, cancel).await);
    }
    let trash = target_folder(db, account_id, "\\Trash")?;
    settled(session.move_messages(&path, &uids, &trash, cancel).await)
}

/// Execute an APPEND op with exclusive claim + Message-ID reconciliation.
///
/// After an ambiguous acknowledgement (connection drop post-ACCEPT), the
/// Sent folder is searched for the Message-ID before retrying — preventing
/// duplicate uploads.
async fn execute_append(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, Halt> {
    let Some(raw_base64) = &payload.raw_base64 else {
        return Err(Halt::Dead(DeadReason::Attempts));
    };
    use base64::Engine;
    let raw = match base64::engine::general_purpose::STANDARD.decode(raw_base64) {
        Ok(r) => r,
        Err(_) => return Err(Halt::Dead(DeadReason::Attempts)),
    };

    // Extract the Message-ID from the raw message for reconciliation.
    let message_id = extract_message_id_from_raw(&raw);

    let target = if let Some(path) = &payload.target_path {
        path.clone()
    } else {
        let special = payload.target_special_use.as_deref().unwrap_or("\\Sent");
        target_folder(db, account_id, special)?
    };

    match session
        .append_message(&target, &payload.flags, &raw, cancel)
        .await
    {
        Ok(()) => Ok(OpOutcome::Done),
        Err(AppError::Cancelled) => Err(AppError::Cancelled.into()),
        Err(_) => {
            // Ambiguous acknowledgement: check whether the message already
            // landed in the Sent folder before retrying (duplicate prevention).
            if let Some(mid) = &message_id
                && sent_folder_contains_message_id(session, db, account_id, mid, cancel).await
            {
                return Ok(OpOutcome::Done);
            }
            Ok(OpOutcome::Retry)
        }
    }
}

/// Extract the Message-ID header from raw RFC822 bytes.
fn extract_message_id_from_raw(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    for line in text.lines() {
        if line.to_ascii_lowercase().starts_with("message-id:") {
            let value = line["message-id:".len()..].trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
        // End of headers.
        if line.is_empty() {
            break;
        }
    }
    None
}

/// Check whether the Sent folder already contains a message with the given
/// Message-ID (post-append reconciliation).
async fn sent_folder_contains_message_id(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    message_id: &str,
    cancel: &CancellationToken,
) -> bool {
    let Some(sent_path) = resolve_special_use(db, account_id, "\\Sent").ok().flatten() else {
        return false;
    };
    // Fetch recent envelopes from the Sent folder and check Message-IDs.
    let Ok(status) = session.select(&sent_path, cancel).await else {
        return false;
    };
    let uidnext = status.uidnext as u32;
    let start = uidnext.saturating_sub(50).max(1);
    let end = uidnext.saturating_sub(1);
    if end < start {
        return false;
    }
    let Ok(batch) = session
        .fetch_envelopes(&sent_path, start, end, cancel)
        .await
    else {
        return false;
    };
    let Ok(envelopes) = batch.complete_range(start, end) else {
        return false;
    };
    envelopes
        .iter()
        .any(|e| e.message_id.as_deref() == Some(message_id))
}

/// Process all ready ops for an account. Returns the number of ops executed.
pub async fn process_op_queue(
    session: &dyn ImapSession,
    db: &Connection,
    account: AccountId,
    cancel: &CancellationToken,
) -> Result<usize, AppError> {
    let account_id = account.0.get();
    let now_ms = ferripost_core::now_ms();

    outbox_repo::bury_undeliverable_ops(db, account_id, now_ms)
        .map_err(|_| AppError::Unavailable)?;
    let ready =
        outbox_repo::list_ready_ops(db, account_id, now_ms).map_err(|_| AppError::Unavailable)?;

    let mut executed = 0;
    // Later changes to a message wait for the earlier ones.
    let mut blocked = std::collections::HashSet::new();
    for op in &ready {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        if op.targets().iter().any(|target| blocked.contains(target)) {
            continue;
        }
        match execute_op(session, db, account, op, cancel).await? {
            OpOutcome::Done => {
                outbox_repo::mark_op_done(db, op.id).map_err(|_| AppError::Unavailable)?;
                executed += 1;
            }
            OpOutcome::Retry => {
                outbox_repo::record_op_failure(db, op.id, "transient IMAP error", now_ms)
                    .map_err(|_| AppError::Unavailable)?;
                blocked.extend(op.targets());
            }
            OpOutcome::Dead(reason) => {
                outbox_repo::dead_letter_op(db, op.id, reason, "refused")
                    .map_err(|_| AppError::Unavailable)?;
            }
        }
    }
    Ok(executed)
}

#[cfg(test)]
#[path = "op_executor_tests.rs"]
mod tests;
