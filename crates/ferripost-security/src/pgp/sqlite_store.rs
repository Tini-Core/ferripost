//! Durable SQLite-backed [`PgpKeyStore`] over [`DbHandle`] (keeping
//! `user_version = 56` via idempotent `CREATE TABLE IF NOT EXISTS` tables in
//! [`ferripost_db::aux_tables`]).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferripost_core::{AccountId, AppError};
use ferripost_db::DbHandle;
use ferripost_db::aux_tables;
use rusqlite::{OptionalExtension, params};

use super::{KeyOrigin, OwnKeyEntry, OwnKeyInfo, PeerKeyEntry, PeerKeySource, PgpKeyStore};

fn to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn from_ms(ms: i64) -> SystemTime {
    if ms <= 0 {
        UNIX_EPOCH
    } else {
        UNIX_EPOCH + Duration::from_millis(ms as u64)
    }
}

fn origin_to_str(origin: KeyOrigin) -> &'static str {
    match origin {
        KeyOrigin::Generated => "generated",
        KeyOrigin::Imported => "imported",
    }
}

fn origin_from_str(s: &str) -> KeyOrigin {
    match s {
        "imported" => KeyOrigin::Imported,
        _ => KeyOrigin::Generated,
    }
}

fn source_to_str(source: PeerKeySource) -> &'static str {
    match source {
        PeerKeySource::Autocrypt => "autocrypt",
        PeerKeySource::Manual => "manual",
        PeerKeySource::Wkd => "wkd",
        PeerKeySource::Keyserver => "keyserver",
    }
}

fn source_from_str(s: &str) -> PeerKeySource {
    match s {
        "manual" => PeerKeySource::Manual,
        "wkd" => PeerKeySource::Wkd,
        "keyserver" => PeerKeySource::Keyserver,
        _ => PeerKeySource::Autocrypt,
    }
}

/// Durable SQLite-backed OpenPGP key store. Own private keys remain doubly
/// protected (passphrase-locked + AES-256-GCM sealed with versioned vault keys)
/// inside the SQLCipher-encrypted database.
pub struct SqlitePgpKeyStore {
    db: Arc<DbHandle>,
}

impl std::fmt::Debug for SqlitePgpKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePgpKeyStore").finish_non_exhaustive()
    }
}

impl SqlitePgpKeyStore {
    /// Ensures the auxiliary tables exist and returns a durable store handle.
    pub fn new(db: Arc<DbHandle>) -> Result<Self, AppError> {
        db.write_err(|tx| {
            aux_tables::ensure_pgp_keys_store_tables(tx)?;
            aux_tables::ensure_vault_pending_deletes_table(tx)?;
            Ok::<_, ferripost_db::DbError>(())
        })
        .map_err(AppError::from)?;
        Ok(Self { db })
    }
}

impl PgpKeyStore for SqlitePgpKeyStore {
    fn list_own(&self) -> Vec<OwnKeyInfo> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT fingerprint, account_id, user_ids_json, created_at_ms,
                            backed_up_at_ms, expires_at_ms, armored_public, origin
                       FROM pgp_keys_store_own",
                )?;
                let rows = stmt.query_map([], |r| {
                    let account_raw: Option<i64> = r.get(1)?;
                    let user_ids_json: String = r.get(2)?;
                    let user_ids: Vec<String> =
                        serde_json::from_str(&user_ids_json).unwrap_or_default();
                    let created_at_ms: i64 = r.get(3)?;
                    let backed_up_at_ms: Option<i64> = r.get(4)?;
                    let expires_at_ms: Option<i64> = r.get(5)?;
                    let origin: String = r.get(7)?;
                    Ok(OwnKeyInfo {
                        fingerprint: r.get(0)?,
                        account_id: account_raw.and_then(|id| AccountId::try_from(id).ok()),
                        user_ids,
                        created_at: from_ms(created_at_ms),
                        backed_up_at: backed_up_at_ms.map(from_ms),
                        expires_at: expires_at_ms.map(from_ms),
                        armored_public: r.get(6)?,
                        origin: origin_from_str(&origin),
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    fn reserve_generation(&self, fingerprint: &str, current: u32) -> Result<u32, AppError> {
        aux_tables::reserve_seal_generation(&self.db, "pgp", fingerprint, current)
            .map_err(AppError::from)
    }

    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnKeyEntry>, AppError> {
        self.db
            .read(|conn| {
                conn.query_row(
                    "SELECT fingerprint, account_id, user_ids_json, created_at_ms,
                            backed_up_at_ms, expires_at_ms, armored_public, origin,
                            sealed_private, seal_version
                       FROM pgp_keys_store_own
                      WHERE fingerprint = ?1",
                    params![fingerprint],
                    |r| {
                        let account_raw: Option<i64> = r.get(1)?;
                        let user_ids_json: String = r.get(2)?;
                        let user_ids: Vec<String> =
                            serde_json::from_str(&user_ids_json).unwrap_or_default();
                        let created_at_ms: i64 = r.get(3)?;
                        let backed_up_at_ms: Option<i64> = r.get(4)?;
                        let expires_at_ms: Option<i64> = r.get(5)?;
                        let origin: String = r.get(7)?;
                        let seal_version: u32 = r.get(9)?;
                        Ok(OwnKeyEntry {
                            info: OwnKeyInfo {
                                fingerprint: r.get(0)?,
                                account_id: account_raw.and_then(|id| AccountId::try_from(id).ok()),
                                user_ids,
                                created_at: from_ms(created_at_ms),
                                backed_up_at: backed_up_at_ms.map(from_ms),
                                expires_at: expires_at_ms.map(from_ms),
                                armored_public: r.get(6)?,
                                origin: origin_from_str(&origin),
                            },
                            sealed_private: r.get(8)?,
                            seal_version,
                        })
                    },
                )
                .optional()
            })
            .map_err(|_| AppError::Unavailable)
    }

    fn put_own(&self, entry: OwnKeyEntry) -> Result<(), AppError> {
        let user_ids_json =
            serde_json::to_string(&entry.info.user_ids).map_err(|_| AppError::InvalidInput)?;
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO pgp_keys_store_own (
                    fingerprint, account_id, user_ids_json, created_at_ms,
                    backed_up_at_ms, expires_at_ms, armored_public, origin,
                    sealed_private, seal_version
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(fingerprint) DO UPDATE SET
                    account_id = excluded.account_id,
                    user_ids_json = excluded.user_ids_json,
                    created_at_ms = excluded.created_at_ms,
                    backed_up_at_ms = excluded.backed_up_at_ms,
                    expires_at_ms = excluded.expires_at_ms,
                    armored_public = excluded.armored_public,
                    origin = excluded.origin,
                    sealed_private = excluded.sealed_private,
                    seal_version = excluded.seal_version",
                    params![
                        entry.info.fingerprint,
                        entry.info.account_id.map(|id| id.0.get()),
                        user_ids_json,
                        to_ms(entry.info.created_at),
                        entry.info.backed_up_at.map(to_ms),
                        entry.info.expires_at.map(to_ms),
                        entry.info.armored_public,
                        origin_to_str(entry.info.origin),
                        entry.sealed_private,
                        i64::from(entry.seal_version),
                    ],
                )?;
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)
    }

    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError> {
        self.db
            .write(|tx| {
                tx.execute(
                    "DELETE FROM pgp_keys_store_own WHERE fingerprint = ?1",
                    params![fingerprint],
                )?;
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)
    }

    fn list_peers(&self) -> Vec<PeerKeyEntry> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT address, fingerprint, armored_public, source,
                            prefer_encrypt_mutual, first_seen_ms, last_seen_ms, verified
                       FROM pgp_keys_store_peers",
                )?;
                let rows = stmt.query_map([], |r| {
                    let source: String = r.get(3)?;
                    Ok(PeerKeyEntry {
                        address: r.get(0)?,
                        fingerprint: r.get(1)?,
                        armored_public: r.get(2)?,
                        source: source_from_str(&source),
                        prefer_encrypt_mutual: r.get::<_, i64>(4)? != 0,
                        first_seen: from_ms(r.get(5)?),
                        last_seen: from_ms(r.get(6)?),
                        verified: r.get::<_, i64>(7)? != 0,
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    fn put_peer(&self, entry: PeerKeyEntry) {
        let _ = self.db.write(|tx| {
            tx.execute(
                "INSERT INTO pgp_keys_store_peers (
                    address, fingerprint, armored_public, source,
                    prefer_encrypt_mutual, first_seen_ms, last_seen_ms, verified
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(address, fingerprint) DO UPDATE SET
                    armored_public = excluded.armored_public,
                    prefer_encrypt_mutual = excluded.prefer_encrypt_mutual,
                    last_seen_ms = max(pgp_keys_store_peers.last_seen_ms, excluded.last_seen_ms)",
                params![
                    entry.address,
                    entry.fingerprint,
                    entry.armored_public,
                    source_to_str(entry.source),
                    i64::from(entry.prefer_encrypt_mutual),
                    to_ms(entry.first_seen),
                    to_ms(entry.last_seen),
                    i64::from(entry.verified),
                ],
            )?;
            Ok(())
        });
    }

    fn record_retired_vault_label(&self, label: &str) {
        let _ = self
            .db
            .write_err(|tx| aux_tables::record_pending_vault_delete(tx, label));
    }

    fn sweep_retired_vault_labels(&self, vault: &dyn crate::vault::SecretVault) {
        let _ = self
            .db
            .write_err(|tx| aux_tables::sweep_pending_vault_deletes(tx, vault));
    }
}
