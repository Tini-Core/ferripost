//! Full JWZ reference-graph threading with exact transactional late-parent
//! merge (review 2 #18).
//!
//! Hardening:
//! - Late-parent matching uses EXACT normalized `<message-id>` tokens parsed
//!   from `in_reply_to` / `refs` — never unescaped SQL `LIKE` substring
//!   matching. Overlapping IDs (`<a@x>` vs `<aa@x>`) and literal `%`/`_`
//!   wildcards in Message-IDs cannot cause false merges.
//! - The ENTIRE affected account-scoped thread group (all messages in every
//!   merged thread key, plus `followups` and `drafts` rows keyed by the old
//!   thread keys, with deterministic draft collision handling) is merged in
//!   ONE transaction.
//! - ALL SQL errors are propagated — nothing is discarded.

use std::collections::HashSet;

use ferripost_core::{AccountId, AppError, ThreadKey};
use ferripost_db::aux_tables;
use ferripost_db::repos::messages::Recipient;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};

use crate::ParsedMessage;
use crate::mime::normalize_subject;

/// Maximum number of reference IDs used for thread lookup (SEC: binds limit).
pub const MAX_THREAD_REFS: usize = 500;

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Normalize a Message-ID to its canonical `<bare@domain>` token form.
/// Returns `None` for empty or malformed input.
pub fn normalize_message_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bare = trimmed.trim_start_matches('<').trim_end_matches('>');
    if bare.is_empty() || bare.contains('<') || bare.contains('>') {
        return None;
    }
    Some(format!("<{bare}>"))
}

/// Parse all `<message-id>` tokens from a raw header value (References or
/// In-Reply-To). Only exact bracketed tokens are extracted.
pub fn parse_message_id_tokens(raw: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else { break };
        let id = &after[..end];
        if !id.is_empty() && !id.contains('<') && !id.contains('>') {
            ids.push(format!("<{id}>"));
        }
        rest = &after[end + 1..];
    }
    ids
}

/// Input for thread key derivation.
#[derive(Debug, Clone, Default)]
pub struct ThreadKeyInput {
    pub gm_thrid: Option<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: Option<String>,
}

impl From<&ParsedMessage> for ThreadKeyInput {
    fn from(msg: &ParsedMessage) -> Self {
        Self {
            gm_thrid: None,
            message_id: msg.message_id.clone(),
            in_reply_to: None,
            references: msg.references.clone(),
            subject: Some(msg.subject.clone()),
        }
    }
}

/// Derive the account-scoped thread key for a message.
pub fn compute_thread_key(
    db: &Connection,
    account_id: i64,
    input: &ThreadKeyInput,
) -> Result<String, AppError> {
    if let Some(gm) = &input.gm_thrid
        && !gm.is_empty()
    {
        return Ok(format!("{account_id}:gm:{gm}"));
    }

    // Reference graph lookup — exact Message-ID token matching via IN clause
    // (bound parameters, never LIKE).
    let mut ref_ids: Vec<&str> = input
        .references
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(irt) = &input.in_reply_to
        && !irt.is_empty()
    {
        ref_ids.push(irt);
    }
    let ref_ids = &ref_ids[ref_ids.len().saturating_sub(MAX_THREAD_REFS)..];
    if !ref_ids.is_empty() {
        let placeholders = ref_ids
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", i + 2))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT thread_key FROM messages
             WHERE account_id = ?1 AND message_id IN ({placeholders})
             ORDER BY date DESC LIMIT 1"
        );
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(account_id)];
        for r in ref_ids {
            params_vec.push(Box::new((*r).to_owned()));
        }
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            params_vec.iter().map(|v| v.as_ref()).collect();
        let found: Option<String> = db
            .query_row(&sql, params_refs.as_slice(), |r| r.get(0))
            .optional()
            .map_err(|_| AppError::Unavailable)?;
        if let Some(key) = found {
            return Ok(key);
        }
    }

    if let Some(subject) = &input.subject {
        let normalized = normalize_subject(subject);
        if !normalized.is_empty() {
            return Ok(format!("{account_id}:sub:{}", sha256_hex(&normalized)));
        }
    }

    if let Some(mid) = &input.message_id
        && !mid.is_empty()
    {
        return Ok(format!("{account_id}:msg:{}", sha256_hex(mid)));
    }

    let random = uuid::Uuid::new_v4().to_string();
    Ok(format!("{account_id}:rnd:{}", sha256_hex(&random)))
}

/// Result of a late-parent merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateParentMerge {
    pub merged_keys: Vec<String>,
    pub surviving_key: String,
    pub updated_messages: usize,
}

/// Ensures the `message_references` index table and its per-account backfill
/// marker exist (keeping `user_version = 56`).
fn ensure_ref_index_tables(conn: &Connection) -> Result<(), AppError> {
    aux_tables::ensure_message_references_table(conn).map_err(|_| AppError::Unavailable)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_references_state (
            account_id INTEGER PRIMARY KEY,
            backfilled_at INTEGER NOT NULL
        );",
    )
    .map_err(|_| AppError::Unavailable)?;
    Ok(())
}

/// Indexes all normalized `<message-id>` reference tokens (`In-Reply-To` and
/// `References`) of one message into `message_references` so late-parent
/// merges run in O(log N) via `idx_message_references_lookup`.
pub fn index_message_references(
    conn: &Connection,
    account_id: i64,
    message_id: i64,
    in_reply_to: Option<&str>,
    references: &[String],
) -> Result<(), AppError> {
    ensure_ref_index_tables(conn)?;
    let mut tokens: HashSet<String> = HashSet::new();
    if let Some(irt) = in_reply_to {
        for tok in parse_message_id_tokens(irt) {
            tokens.insert(tok);
        }
        if let Some(tok) = normalize_message_id(irt) {
            tokens.insert(tok);
        }
    }
    for r in references {
        for tok in parse_message_id_tokens(r) {
            tokens.insert(tok);
        }
        if let Some(tok) = normalize_message_id(r) {
            tokens.insert(tok);
        }
    }
    if tokens.is_empty() {
        return Ok(());
    }
    let mut stmt = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO message_references (account_id, ref_id, message_id)
             VALUES (?1, ?2, ?3)",
        )
        .map_err(|_| AppError::Unavailable)?;
    for tok in tokens {
        stmt.execute(params![account_id, tok, message_id])
            .map_err(|_| AppError::Unavailable)?;
    }
    Ok(())
}

/// One-time per-account backfill of `message_references` for pre-existing rows
/// (e.g. databases opened from schema version 56 or test fixtures seeded
/// directly into `messages`). Once marked in `message_references_state`,
/// subsequent calls return in a single primary-key lookup (O(1)).
fn ensure_account_references_indexed(
    tx: &Transaction<'_>,
    account_id: i64,
) -> Result<(), AppError> {
    ensure_ref_index_tables(tx)?;
    let already_backfilled: Option<i64> = tx
        .query_row(
            "SELECT backfilled_at FROM message_references_state WHERE account_id = ?1",
            params![account_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?;
    if already_backfilled.is_some() {
        return Ok(());
    }
    let rows: Vec<(i64, Option<String>, Option<String>)> = {
        let mut stmt = tx
            .prepare(
                "SELECT id, in_reply_to, refs FROM messages
                  WHERE account_id = ?1
                    AND (in_reply_to IS NOT NULL OR refs IS NOT NULL)",
            )
            .map_err(|_| AppError::Unavailable)?;
        let iter = stmt
            .query_map(params![account_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(|_| AppError::Unavailable)?;
        iter.collect::<Result<Vec<_>, _>>()
            .map_err(|_| AppError::Unavailable)?
    };
    let mut insert = tx
        .prepare_cached(
            "INSERT OR IGNORE INTO message_references (account_id, ref_id, message_id)
             VALUES (?1, ?2, ?3)",
        )
        .map_err(|_| AppError::Unavailable)?;
    for (msg_id, in_reply_to, refs) in rows {
        let mut tokens: HashSet<String> = HashSet::new();
        if let Some(irt) = in_reply_to.as_deref() {
            tokens.extend(parse_message_id_tokens(irt));
            if let Some(tok) = normalize_message_id(irt) {
                tokens.insert(tok);
            }
        }
        if let Some(refs_raw) = refs.as_deref() {
            tokens.extend(parse_message_id_tokens(refs_raw));
        }
        for tok in tokens {
            insert
                .execute(params![account_id, tok, msg_id])
                .map_err(|_| AppError::Unavailable)?;
        }
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    tx.execute(
        "INSERT OR REPLACE INTO message_references_state (account_id, backfilled_at)
         VALUES (?1, ?2)",
        params![account_id, now_ms],
    )
    .map_err(|_| AppError::Unavailable)?;
    Ok(())
}

/// Detect when a newly arrived message is the parent of previously orphaned
/// messages and union their ENTIRE thread groups atomically.
///
/// Lookup uses the indexed `message_references(account_id, ref_id)` table
/// (O(log N), never a full-account scan or SQL `LIKE`). Colliding user drafts
/// are preserved losslessly in `draft_conflicts` (Review 3 P0-3), and every
/// followup row is re-pointed without `OR IGNORE` drops. All SQL errors
/// propagate.
pub fn merge_late_parent(
    tx: &Transaction<'_>,
    account_id: i64,
    new_message_id: &str,
    new_thread_key: &str,
) -> Result<Option<LateParentMerge>, AppError> {
    let Some(target_token) = normalize_message_id(new_message_id) else {
        return Ok(None);
    };

    ensure_account_references_indexed(tx, account_id)?;

    // Indexed O(log N) lookup via `idx_message_references_lookup`.
    let orphan_keys: HashSet<String> = {
        let mut stmt = tx
            .prepare_cached(
                "SELECT DISTINCT m.thread_key
                   FROM message_references r
                   JOIN messages m ON m.id = r.message_id
                  WHERE r.account_id = ?1
                    AND r.ref_id = ?2
                    AND m.thread_key != ?3",
            )
            .map_err(|_| AppError::Unavailable)?;
        let rows = stmt
            .query_map(params![account_id, target_token, new_thread_key], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|_| AppError::Unavailable)?;
        rows.collect::<Result<HashSet<_>, _>>()
            .map_err(|_| AppError::Unavailable)?
    };

    if orphan_keys.is_empty() {
        return Ok(None);
    }

    let surviving_key = new_thread_key.to_owned();
    let merged_keys: Vec<String> = orphan_keys
        .into_iter()
        .filter(|k| k != &surviving_key)
        .collect();

    if merged_keys.is_empty() {
        return Ok(None);
    }

    // Merge the ENTIRE affected group: every message in every merged thread
    // key (not just the directly-matched orphans — grandchildren included).
    let keys_json = serde_json::to_string(&merged_keys).map_err(|_| AppError::InvalidInput)?;
    let updated = tx
        .execute(
            "UPDATE messages SET thread_key = ?1
             WHERE account_id = ?2
               AND thread_key IN (SELECT value FROM json_each(?3))",
            params![surviving_key, account_id, keys_json],
        )
        .map_err(|_| AppError::Unavailable)?;

    // Merge followups rows keyed by the old thread keys. `followups` PK is
    // `message_id` (not `thread_key`), so plain UPDATE preserves every row
    // without silently dropping any collision.
    for old_key in &merged_keys {
        tx.execute(
            "UPDATE followups SET thread_key = ?1 WHERE thread_key = ?2",
            params![surviving_key, old_key],
        )
        .map_err(|_| AppError::Unavailable)?;
    }

    // Non-lossy draft merge (P0-3): NEVER delete a user's draft on collision.
    // If `surviving_key` already has a draft, preserve `old_key`'s draft in
    // `draft_conflicts` under `surviving_key` before clearing the old primary
    // row, and carry forward any pre-existing `draft_conflicts`.
    aux_tables::ensure_draft_conflicts_table(tx).map_err(|_| AppError::Unavailable)?;
    let merged_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    for old_key in &merged_keys {
        tx.execute(
            "UPDATE draft_conflicts SET thread_key = ?1 WHERE thread_key = ?2",
            params![surviving_key, old_key],
        )
        .map_err(|_| AppError::Unavailable)?;

        struct DraftRow {
            display_name: Option<String>,
            subject: Option<String>,
            text: String,
            html: String,
            updated_at: i64,
        }

        let old_draft: Option<DraftRow> = tx
            .query_row(
                "SELECT display_name, subject, text, html, updated_at
                   FROM drafts WHERE thread_key = ?1",
                params![old_key],
                |r| {
                    Ok(DraftRow {
                        display_name: r.get(0)?,
                        subject: r.get(1)?,
                        text: r.get(2)?,
                        html: r.get(3)?,
                        updated_at: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|_| AppError::Unavailable)?;

        let Some(DraftRow {
            display_name,
            subject,
            text,
            html,
            updated_at,
        }) = old_draft
        else {
            continue;
        };

        let surviving_has_draft: Option<i64> = tx
            .query_row(
                "SELECT rowid FROM drafts WHERE thread_key = ?1",
                params![surviving_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| AppError::Unavailable)?;

        if surviving_has_draft.is_some() {
            // Preserve every byte of the colliding draft in `draft_conflicts`.
            tx.execute(
                "INSERT INTO draft_conflicts (
                    thread_key, original_thread_key, display_name, subject,
                    text, html, updated_at, merged_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    surviving_key,
                    old_key,
                    display_name,
                    subject,
                    text,
                    html,
                    updated_at,
                    merged_at
                ],
            )
            .map_err(|_| AppError::Unavailable)?;
            tx.execute("DELETE FROM drafts WHERE thread_key = ?1", params![old_key])
                .map_err(|_| AppError::Unavailable)?;
        } else {
            tx.execute(
                "UPDATE drafts SET thread_key = ?1 WHERE thread_key = ?2",
                params![surviving_key, old_key],
            )
            .map_err(|_| AppError::Unavailable)?;
        }
    }

    Ok(Some(LateParentMerge {
        merged_keys,
        surviving_key,
        updated_messages: updated,
    }))
}

/// JWZ threading engine implementing `crate::ThreadingEngine`.
pub struct JwzThreadingEngine;

impl JwzThreadingEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn thread_with_db(
        &self,
        db: &Connection,
        account: AccountId,
        input: &ThreadKeyInput,
    ) -> Result<ThreadKey, AppError> {
        compute_thread_key(db, account.0.get(), input).map(ThreadKey)
    }

    pub fn merge_late_parent(
        &self,
        tx: &Transaction<'_>,
        account: AccountId,
        new_message_id: &str,
        new_thread_key: &str,
    ) -> Result<Option<LateParentMerge>, AppError> {
        merge_late_parent(tx, account.0.get(), new_message_id, new_thread_key)
    }
}

impl Default for JwzThreadingEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::ThreadingEngine for JwzThreadingEngine {
    fn thread(&self, account: AccountId, message: &ParsedMessage) -> ThreadKey {
        let input = ThreadKeyInput::from(message);
        let account_id = account.0.get();
        if let Some(subject) = &input.subject {
            let normalized = normalize_subject(subject);
            if !normalized.is_empty() {
                return ThreadKey(format!("{account_id}:sub:{}", sha256_hex(&normalized)));
            }
        }
        if let Some(mid) = &input.message_id {
            return ThreadKey(format!("{account_id}:msg:{}", sha256_hex(mid)));
        }
        ThreadKey(format!(
            "{account_id}:rnd:{}",
            sha256_hex(&uuid::Uuid::new_v4().to_string())
        ))
    }
}

/// Build a `ThreadKeyInput` from raw parts (for IMAP envelope ingest where
/// Gmail X-GM-THRID is available).
pub fn thread_input_from_envelope(
    gm_thrid: Option<String>,
    message_id: Option<String>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    subject: Option<String>,
) -> ThreadKeyInput {
    ThreadKeyInput {
        gm_thrid,
        message_id,
        in_reply_to,
        references,
        subject,
    }
}

/// Helper: build a `Recipient` list from parsed addresses for DB storage.
pub fn to_recipients(addrs: &[crate::mime::ParsedAddress]) -> Vec<Recipient> {
    addrs
        .iter()
        .map(|a| Recipient {
            name: a.name.clone(),
            address: a.address.clone(),
        })
        .collect()
}

#[cfg(test)]
#[path = "threading_tests.rs"]
mod tests;
