//! Idempotent Rust-only auxiliary tables created via `CREATE TABLE IF NOT EXISTS`.
//!
//! These helpers leave the schema version untouched. They are idempotent inside
//! or outside a transaction.

use std::collections::HashSet;

use ferripost_core::vault::SecretVault;
use rusqlite::{Connection, params};

use crate::Result;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Ensures the indexed `message_references` table exists for O(log N)
/// late-parent thread merge lookups.
pub fn ensure_message_references_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_references (
            account_id INTEGER NOT NULL,
            ref_id TEXT NOT NULL,
            message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
            PRIMARY KEY (account_id, ref_id, message_id)
        );
        CREATE INDEX IF NOT EXISTS idx_message_references_lookup
            ON message_references(account_id, ref_id);
        CREATE INDEX IF NOT EXISTS idx_message_references_msg
            ON message_references(message_id);",
    )?;
    Ok(())
}

/// Ensures the `draft_conflicts` table exists so late-parent thread merges
/// preserve both user drafts instead of deleting colliding text.
pub fn ensure_draft_conflicts_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS draft_conflicts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            thread_key TEXT NOT NULL,
            original_thread_key TEXT NOT NULL,
            display_name TEXT,
            subject TEXT,
            text TEXT NOT NULL,
            html TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            merged_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_draft_conflicts_thread
            ON draft_conflicts(thread_key, updated_at DESC);",
    )?;
    Ok(())
}

/// One preserved secondary draft from a late-parent thread merge collision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftConflictRecord {
    pub id: i64,
    pub thread_key: String,
    pub original_thread_key: String,
    pub display_name: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub html: String,
    pub updated_at: i64,
    pub merged_at: i64,
}

/// Lists preserved secondary drafts attached to `thread_key` after a merge.
pub fn list_draft_conflicts(
    conn: &Connection,
    thread_key: &str,
) -> Result<Vec<DraftConflictRecord>> {
    ensure_draft_conflicts_table(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id, thread_key, original_thread_key, display_name, subject,
                text, html, updated_at, merged_at
           FROM draft_conflicts
          WHERE thread_key = ?1
          ORDER BY updated_at DESC, id DESC",
    )?;
    let rows = stmt
        .query_map(params![thread_key], |r| {
            Ok(DraftConflictRecord {
                id: r.get(0)?,
                thread_key: r.get(1)?,
                original_thread_key: r.get(2)?,
                display_name: r.get(3)?,
                subject: r.get(4)?,
                text: r.get(5)?,
                html: r.get(6)?,
                updated_at: r.get(7)?,
                merged_at: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Deletes a resolved draft conflict by its row ID.
pub fn delete_draft_conflict(conn: &Connection, id: i64) -> Result<bool> {
    ensure_draft_conflicts_table(conn)?;
    let changed = conn.execute("DELETE FROM draft_conflicts WHERE id = ?1", params![id])?;
    Ok(changed > 0)
}

/// Ensures the durable TOFU TLS pin table exists.
pub fn ensure_tofu_pins_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tofu_pins (
            account_id INTEGER NOT NULL,
            host TEXT NOT NULL,
            port INTEGER NOT NULL,
            fingerprint BLOB NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (account_id, host, port)
        );",
    )?;
    Ok(())
}

/// Ensures the durable OpenPGP key store tables exist (own sealed keys with
/// explicit `seal_version` + peer public keys).
pub fn ensure_pgp_keys_store_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pgp_keys_store_own (
            fingerprint TEXT PRIMARY KEY,
            account_id INTEGER,
            user_ids_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            backed_up_at_ms INTEGER,
            expires_at_ms INTEGER,
            armored_public TEXT NOT NULL,
            origin TEXT NOT NULL,
            sealed_private BLOB NOT NULL,
            seal_version INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS pgp_keys_store_peers (
            address TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            armored_public TEXT NOT NULL,
            source TEXT NOT NULL,
            prefer_encrypt_mutual INTEGER NOT NULL,
            first_seen_ms INTEGER NOT NULL,
            last_seen_ms INTEGER NOT NULL,
            verified INTEGER NOT NULL,
            PRIMARY KEY (address, fingerprint)
        );",
    )?;
    Ok(())
}

/// Ensures the durable S/MIME certificate store tables exist (own sealed certs
/// with `seal_version` + learned peer certificates).
pub fn ensure_smime_certs_store_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS smime_certs_store_own (
            fingerprint TEXT PRIMARY KEY,
            account_id INTEGER,
            addresses_json TEXT NOT NULL,
            subject TEXT NOT NULL,
            issuer TEXT NOT NULL,
            not_after_ms INTEGER NOT NULL,
            cert_der BLOB NOT NULL,
            chain_der_json TEXT NOT NULL,
            sealed_key BLOB NOT NULL,
            seal_version INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS smime_certs_store_peers (
            address TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            cert_der BLOB NOT NULL,
            not_after_ms INTEGER NOT NULL,
            first_seen_ms INTEGER NOT NULL,
            last_seen_ms INTEGER NOT NULL,
            PRIMARY KEY (address, fingerprint)
        );",
    )?;
    Ok(())
}

/// Allocate a vault label before writing any secret. Committed reservations
/// survive retries and deletion, so a queued cleanup cannot erase a newly
/// active generation. Existing installations start above their live version.
pub fn reserve_seal_generation(
    db: &crate::DbHandle,
    namespace: &str,
    fingerprint: &str,
    current: u32,
) -> Result<u32> {
    db.write(|tx| {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS vault_seal_generations (
                namespace TEXT NOT NULL, fingerprint TEXT NOT NULL, generation INTEGER NOT NULL,
                PRIMARY KEY (namespace, fingerprint)
            )",
        )?;
        tx.query_row(
            "INSERT INTO vault_seal_generations(namespace, fingerprint, generation)
             VALUES (?1, ?2, ?3 + 1)
             ON CONFLICT(namespace, fingerprint) DO UPDATE SET
                 generation = max(generation + 1, excluded.generation)
             RETURNING generation",
            params![namespace, fingerprint, current],
            |row| row.get(0),
        )
    })
}

/// Ensures the durable queue of retired vault labels pending deletion exists.
/// Used when a keychain removal fails after a store commit so retired secrets
/// are swept cleanly on subsequent operations instead of orphaned permanently.
pub fn ensure_vault_pending_deletes_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS vault_pending_deletes (
            label TEXT PRIMARY KEY,
            created_at INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

/// Records a retired vault label that could not be removed immediately.
pub fn record_pending_vault_delete(conn: &Connection, label: &str) -> Result<()> {
    ensure_vault_pending_deletes_table(conn)?;
    conn.execute(
        "INSERT OR IGNORE INTO vault_pending_deletes (label, created_at) VALUES (?1, ?2)",
        params![label, now_ms()],
    )?;
    Ok(())
}

/// Lists all pending vault-delete labels.
pub fn list_pending_vault_deletes(conn: &Connection) -> Result<Vec<String>> {
    ensure_vault_pending_deletes_table(conn)?;
    let mut stmt =
        conn.prepare("SELECT label FROM vault_pending_deletes ORDER BY created_at, label")?;
    let labels = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(labels)
}

/// Attempts to delete every pending retired label from `vault`, removing each
/// successfully deleted label from the queue. Returns the number swept.
pub fn sweep_pending_vault_deletes(conn: &Connection, vault: &dyn SecretVault) -> Result<usize> {
    let labels = list_pending_vault_deletes(conn)?;
    let mut swept = 0usize;
    for label in labels {
        if vault.remove(&label).is_ok() {
            conn.execute(
                "DELETE FROM vault_pending_deletes WHERE label = ?1",
                params![label],
            )?;
            swept += 1;
        }
    }
    Ok(swept)
}

/// Ensures the `cal_failed_creates` table exists so terminally-failed local
/// CalDAV creates stay preserved locally without poisoning `to_fetch` /
/// `fully_complete` on subsequent syncs.
pub fn ensure_cal_failed_creates_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS cal_failed_creates (
            object_id INTEGER PRIMARY KEY REFERENCES cal_objects(id) ON DELETE CASCADE,
            reason TEXT NOT NULL,
            failed_at INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

/// Marks a never-uploaded CalDAV create as terminally failed.
pub fn mark_cal_create_failed(
    conn: &Connection,
    object_id: i64,
    reason: &str,
    failed_at: i64,
) -> Result<()> {
    ensure_cal_failed_creates_table(conn)?;
    conn.execute(
        "INSERT INTO cal_failed_creates (object_id, reason, failed_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(object_id) DO UPDATE SET reason = excluded.reason, failed_at = excluded.failed_at",
        params![object_id, reason, failed_at],
    )?;
    Ok(())
}

/// Clears the terminally-failed marker (e.g. if the user retries or edits it).
pub fn clear_cal_create_failed(conn: &Connection, object_id: i64) -> Result<()> {
    ensure_cal_failed_creates_table(conn)?;
    conn.execute(
        "DELETE FROM cal_failed_creates WHERE object_id = ?1",
        params![object_id],
    )?;
    Ok(())
}

/// Returns the set of `cal_objects.id` in `calendar_id` that failed initial
/// creation and therefore have never existed on the server.
pub fn list_failed_cal_creates(conn: &Connection, calendar_id: i64) -> Result<HashSet<i64>> {
    ensure_cal_failed_creates_table(conn)?;
    let mut stmt = conn.prepare(
        "SELECT f.object_id
           FROM cal_failed_creates f
           JOIN cal_objects o ON o.id = f.object_id
          WHERE o.calendar_id = ?1",
    )?;
    let ids = stmt
        .query_map(params![calendar_id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(ids)
}
