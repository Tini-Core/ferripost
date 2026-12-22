//! Labels of the secrets in the vault: which ones are free, and which ones
//! still have to be deleted.

use ferripost_core::vault::SecretVault;
use rusqlite::{Connection, params};

use crate::Result;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
        Ok(tx.query_row(
            "INSERT INTO vault_seal_generations(namespace, fingerprint, generation)
             VALUES (?1, ?2, ?3 + 1)
             ON CONFLICT(namespace, fingerprint) DO UPDATE SET
                 generation = max(generation + 1, excluded.generation)
             RETURNING generation",
            params![namespace, fingerprint, current],
            |row| row.get(0),
        )?)
    })
}

/// Records a retired vault label that could not be removed immediately.
pub fn record_pending_vault_delete(conn: &Connection, label: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO vault_pending_deletes (label, created_at) VALUES (?1, ?2)",
        params![label, now_ms()],
    )?;
    Ok(())
}

/// Lists all pending vault-delete labels.
pub fn list_pending_vault_deletes(conn: &Connection) -> Result<Vec<String>> {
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
