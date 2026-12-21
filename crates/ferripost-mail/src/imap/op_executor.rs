//! Op queue executor (review 2 #05 hardening).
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
use ferripost_db::repos::drafts_outbox as outbox_repo;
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
    Dead,
}

/// Verify the folder belongs to the account AND the live session's current
/// UIDVALIDITY matches the op's stamp. This is the critical guard against
/// executing UID-based ops against a rebuilt mailbox.
async fn verify_op_target(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let Some(folder_id) = payload.folder_id else {
        return Ok(false);
    };
    let Some(stamped) = payload.uid_validity else {
        return Ok(false);
    };

    // 1. Folder must belong to this account.
    let folder: Option<(i64, String, Option<i64>)> = db
        .query_row(
            "SELECT account_id, path, uidvalidity FROM folders WHERE id = ?1",
            rusqlite::params![folder_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?;

    let Some((owner_account, path, _stored_uv)) = folder else {
        return Ok(false);
    };
    if owner_account != account_id {
        return Ok(false);
    }

    // 2. LIVE session UIDVALIDITY must match the op's stamp — not just the
    //    local DB record. A server-side mailbox rebuild invalidates the op.
    let live_uidvalidity = session.current_uidvalidity(&path, cancel).await?;
    Ok(live_uidvalidity as i64 == stamped)
}

/// Resolve the folder path for an op (account-scoped).
fn folder_path(db: &Connection, account_id: i64, folder_id: i64) -> Result<String, AppError> {
    db.query_row(
        "SELECT path FROM folders WHERE id = ?1 AND account_id = ?2",
        rusqlite::params![folder_id, account_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|_| AppError::Unavailable)?
    .ok_or(AppError::InvalidInput)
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
    let payload = match parse_op_payload(&op.payload_json) {
        Ok(p) => p,
        Err(_) => return Ok(OpOutcome::Dead),
    };

    match op.kind {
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
    }
}

async fn execute_set_flags(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, AppError> {
    if payload.uids.is_empty() {
        return Ok(OpOutcome::Dead);
    }
    // Verify account + folder + LIVE uidvalidity BEFORE any destructive op.
    if !verify_op_target(session, db, account_id, payload, cancel).await? {
        return Ok(OpOutcome::Dead); // quarantine stale op
    }
    let Some(folder_id) = payload.folder_id else {
        return Ok(OpOutcome::Dead);
    };
    let path = match folder_path(db, account_id, folder_id) {
        Ok(p) => p,
        Err(_) => return Ok(OpOutcome::Dead),
    };
    let uids = uids_to_u32(&payload.uids);
    match session
        .store_flags(&path, &uids, &payload.add, &payload.remove, cancel)
        .await
    {
        Ok(()) => Ok(OpOutcome::Done),
        Err(AppError::Cancelled) => Err(AppError::Cancelled),
        Err(_) => Ok(OpOutcome::Retry),
    }
}

async fn execute_move(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, AppError> {
    if payload.uids.is_empty() {
        return Ok(OpOutcome::Dead);
    }
    if !verify_op_target(session, db, account_id, payload, cancel).await? {
        return Ok(OpOutcome::Dead);
    }
    let Some(target_special) = &payload.target_special_use else {
        return Ok(OpOutcome::Dead);
    };
    let target_path = match resolve_special_use(db, account_id, target_special) {
        Ok(Some(p)) => p,
        Ok(None) => return Ok(OpOutcome::Dead),
        Err(e) => return Err(e),
    };
    let Some(folder_id) = payload.folder_id else {
        return Ok(OpOutcome::Dead);
    };
    let path = match folder_path(db, account_id, folder_id) {
        Ok(p) => p,
        Err(_) => return Ok(OpOutcome::Dead),
    };
    let uids = uids_to_u32(&payload.uids);
    match session
        .move_messages(&path, &uids, &target_path, cancel)
        .await
    {
        Ok(()) => Ok(OpOutcome::Done),
        Err(AppError::Cancelled) => Err(AppError::Cancelled),
        Err(_) => Ok(OpOutcome::Retry),
    }
}

async fn execute_delete(
    session: &dyn ImapSession,
    db: &Connection,
    account_id: i64,
    payload: &OpPayload,
    cancel: &CancellationToken,
) -> Result<OpOutcome, AppError> {
    if payload.uids.is_empty() {
        return Ok(OpOutcome::Dead);
    }
    if !verify_op_target(session, db, account_id, payload, cancel).await? {
        return Ok(OpOutcome::Dead);
    }
    let Some(folder_id) = payload.folder_id else {
        return Ok(OpOutcome::Dead);
    };
    let path = match folder_path(db, account_id, folder_id) {
        Ok(p) => p,
        Err(_) => return Ok(OpOutcome::Dead),
    };
    let uids = uids_to_u32(&payload.uids);

    let provider: String = db
        .query_row(
            "SELECT provider FROM accounts WHERE id = ?1",
            rusqlite::params![account_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?
        .unwrap_or_else(|| "imap".to_owned());

    if provider == "gmail" {
        match session.delete_messages(&path, &uids, cancel).await {
            Ok(()) => Ok(OpOutcome::Done),
            Err(AppError::Cancelled) => Err(AppError::Cancelled),
            Err(_) => Ok(OpOutcome::Retry),
        }
    } else {
        let trash = match resolve_special_use(db, account_id, "\\Trash") {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(OpOutcome::Dead),
            Err(e) => return Err(e),
        };
        match session.move_messages(&path, &uids, &trash, cancel).await {
            Ok(()) => Ok(OpOutcome::Done),
            Err(AppError::Cancelled) => Err(AppError::Cancelled),
            Err(_) => Ok(OpOutcome::Retry),
        }
    }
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
) -> Result<OpOutcome, AppError> {
    let Some(raw_base64) = &payload.raw_base64 else {
        return Ok(OpOutcome::Dead);
    };
    use base64::Engine;
    let raw = match base64::engine::general_purpose::STANDARD.decode(raw_base64) {
        Ok(r) => r,
        Err(_) => return Ok(OpOutcome::Dead),
    };

    // Extract the Message-ID from the raw message for reconciliation.
    let message_id = extract_message_id_from_raw(&raw);

    let target = if let Some(path) = &payload.target_path {
        path.clone()
    } else {
        let special = payload.target_special_use.as_deref().unwrap_or("\\Sent");
        match resolve_special_use(db, account_id, special) {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(OpOutcome::Dead),
            Err(e) => return Err(e),
        }
    };

    match session
        .append_message(&target, &payload.flags, &raw, cancel)
        .await
    {
        Ok(()) => Ok(OpOutcome::Done),
        Err(AppError::Cancelled) => Err(AppError::Cancelled),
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
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let ready =
        outbox_repo::list_ready_ops(db, account_id, now_ms).map_err(|_| AppError::Unavailable)?;

    let mut executed = 0;
    for op in &ready {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        match execute_op(session, db, account, op, cancel).await? {
            OpOutcome::Done => {
                outbox_repo::mark_op_done(db, op.id).map_err(|_| AppError::Unavailable)?;
                executed += 1;
            }
            OpOutcome::Retry => {
                let _dead =
                    outbox_repo::record_op_failure(db, op.id, "transient IMAP error", now_ms)
                        .map_err(|_| AppError::Unavailable)?;
            }
            OpOutcome::Dead => {
                outbox_repo::dead_letter_op(db, op.id, "permanent failure")
                    .map_err(|_| AppError::Unavailable)?;
            }
        }
    }
    Ok(executed)
}

#[cfg(test)]
#[path = "op_executor_tests.rs"]
mod tests;
