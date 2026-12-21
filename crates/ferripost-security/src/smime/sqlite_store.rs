//! Durable SQLite-backed [`CertStore`] over [`DbHandle`] (keeping
//! `user_version = 56` via idempotent `CREATE TABLE IF NOT EXISTS` tables in
//! [`ferripost_db::aux_tables`]).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use ferripost_core::{AccountId, AppError};
use ferripost_db::DbHandle;
use ferripost_db::aux_tables;
use rusqlite::{OptionalExtension, params};

use super::{CertStore, OwnCertEntry, OwnCertInfo, PeerCertEntry};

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

fn encode_chain(chain: &[Vec<u8>]) -> String {
    let encoded: Vec<String> = chain
        .iter()
        .map(|der| base64::engine::general_purpose::STANDARD.encode(der))
        .collect();
    serde_json::to_string(&encoded).unwrap_or_else(|_| "[]".to_owned())
}

fn decode_chain(raw: &str) -> Vec<Vec<u8>> {
    let encoded: Vec<String> = serde_json::from_str(raw).unwrap_or_default();
    encoded
        .into_iter()
        .filter_map(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
        .collect()
}

/// Durable SQLite-backed S/MIME certificate store. Own private keys remain
/// sealed with AES-256-GCM under versioned vault keys inside SQLCipher.
pub struct SqliteCertStore {
    db: Arc<DbHandle>,
}

impl std::fmt::Debug for SqliteCertStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteCertStore").finish_non_exhaustive()
    }
}

impl SqliteCertStore {
    /// Ensures the auxiliary tables exist and returns a durable store handle.
    pub fn new(db: Arc<DbHandle>) -> Result<Self, AppError> {
        db.write_err(|tx| {
            aux_tables::ensure_smime_certs_store_tables(tx)?;
            aux_tables::ensure_vault_pending_deletes_table(tx)?;
            Ok::<_, ferripost_db::DbError>(())
        })
        .map_err(AppError::from)?;
        Ok(Self { db })
    }
}

impl CertStore for SqliteCertStore {
    fn list_own(&self) -> Vec<OwnCertInfo> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT fingerprint, account_id, addresses_json, subject, issuer, not_after_ms
                       FROM smime_certs_store_own",
                )?;
                let rows = stmt.query_map([], |r| {
                    let account_raw: Option<i64> = r.get(1)?;
                    let addresses_json: String = r.get(2)?;
                    let addresses: Vec<String> =
                        serde_json::from_str(&addresses_json).unwrap_or_default();
                    Ok(OwnCertInfo {
                        fingerprint: r.get(0)?,
                        account_id: account_raw.and_then(|id| AccountId::try_from(id).ok()),
                        addresses,
                        subject: r.get(3)?,
                        issuer: r.get(4)?,
                        not_after: from_ms(r.get(5)?),
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    fn reserve_generation(&self, fingerprint: &str, current: u32) -> Result<u32, AppError> {
        aux_tables::reserve_seal_generation(&self.db, "smime", fingerprint, current)
            .map_err(AppError::from)
    }

    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnCertEntry>, AppError> {
        self.db
            .read(|conn| {
                conn.query_row(
                    "SELECT fingerprint, account_id, addresses_json, subject, issuer,
                            not_after_ms, cert_der, chain_der_json, sealed_key, seal_version
                       FROM smime_certs_store_own
                      WHERE fingerprint = ?1",
                    params![fingerprint],
                    |r| {
                        let account_raw: Option<i64> = r.get(1)?;
                        let addresses_json: String = r.get(2)?;
                        let addresses: Vec<String> =
                            serde_json::from_str(&addresses_json).unwrap_or_default();
                        let chain_json: String = r.get(7)?;
                        let seal_version: u32 = r.get(9)?;
                        Ok(OwnCertEntry {
                            info: OwnCertInfo {
                                fingerprint: r.get(0)?,
                                account_id: account_raw.and_then(|id| AccountId::try_from(id).ok()),
                                addresses,
                                subject: r.get(3)?,
                                issuer: r.get(4)?,
                                not_after: from_ms(r.get(5)?),
                            },
                            cert_der: r.get(6)?,
                            chain_der: decode_chain(&chain_json),
                            sealed_key: r.get(8)?,
                            seal_version,
                        })
                    },
                )
                .optional()
            })
            .map_err(|_| AppError::Unavailable)
    }

    fn put_own(&self, entry: OwnCertEntry) -> Result<(), AppError> {
        let addresses_json =
            serde_json::to_string(&entry.info.addresses).map_err(|_| AppError::InvalidInput)?;
        let chain_json = encode_chain(&entry.chain_der);
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO smime_certs_store_own (
                    fingerprint, account_id, addresses_json, subject, issuer,
                    not_after_ms, cert_der, chain_der_json, sealed_key, seal_version
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(fingerprint) DO UPDATE SET
                    account_id = excluded.account_id,
                    addresses_json = excluded.addresses_json,
                    subject = excluded.subject,
                    issuer = excluded.issuer,
                    not_after_ms = excluded.not_after_ms,
                    cert_der = excluded.cert_der,
                    chain_der_json = excluded.chain_der_json,
                    sealed_key = excluded.sealed_key,
                    seal_version = excluded.seal_version",
                    params![
                        entry.info.fingerprint,
                        entry.info.account_id.map(|id| id.0.get()),
                        addresses_json,
                        entry.info.subject,
                        entry.info.issuer,
                        to_ms(entry.info.not_after),
                        entry.cert_der,
                        chain_json,
                        entry.sealed_key,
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
                    "DELETE FROM smime_certs_store_own WHERE fingerprint = ?1",
                    params![fingerprint],
                )?;
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)
    }

    fn list_peers(&self) -> Vec<PeerCertEntry> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT address, fingerprint, cert_der, not_after_ms, first_seen_ms, last_seen_ms
                       FROM smime_certs_store_peers",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok(PeerCertEntry {
                        address: r.get(0)?,
                        fingerprint: r.get(1)?,
                        cert_der: r.get(2)?,
                        not_after: from_ms(r.get(3)?),
                        first_seen: from_ms(r.get(4)?),
                        last_seen: from_ms(r.get(5)?),
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
    }

    fn put_peer(&self, entry: PeerCertEntry) {
        let _ = self.db.write(|tx| {
            tx.execute(
                "INSERT INTO smime_certs_store_peers (
                    address, fingerprint, cert_der, not_after_ms, first_seen_ms, last_seen_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(address, fingerprint) DO UPDATE SET
                    last_seen_ms = max(smime_certs_store_peers.last_seen_ms, excluded.last_seen_ms)",
                params![
                    entry.address,
                    entry.fingerprint,
                    entry.cert_der,
                    to_ms(entry.not_after),
                    to_ms(entry.first_seen),
                    to_ms(entry.last_seen),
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
