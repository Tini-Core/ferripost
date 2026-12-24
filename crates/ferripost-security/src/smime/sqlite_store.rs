//! Durable SQLite-backed [`CertStore`] over [`DbHandle`].

use std::sync::Arc;

use base64::Engine;
use ferripost_core::AppError;
use ferripost_db::DbHandle;
use ferripost_db::repos;
use rusqlite::{OptionalExtension, Row, params};

use crate::key_rows::{account, from_ms, strings, to_ms};

use super::{CertStore, OwnCertEntry, OwnCertInfo, PeerCertEntry};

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

/// The first six columns of every query for own certificates.
fn own_info(r: &Row<'_>) -> rusqlite::Result<OwnCertInfo> {
    Ok(OwnCertInfo {
        fingerprint: r.get(0)?,
        account_id: account(r, 1)?,
        addresses: strings(r, 2)?,
        subject: r.get(3)?,
        issuer: r.get(4)?,
        not_after: from_ms(r.get(5)?),
    })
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
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }
}

impl CertStore for SqliteCertStore {
    fn list_own(&self) -> Result<Vec<OwnCertInfo>, AppError> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT fingerprint, account_id, addresses_json, subject, issuer, not_after_ms
                       FROM smime_certs_store_own",
                )?;
                let rows = stmt.query_map([], own_info)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .map_err(AppError::from)
    }

    fn reserve_generation(&self, fingerprint: &str, current: u32) -> Result<u32, AppError> {
        repos::reserve_seal_generation(&self.db, "smime", fingerprint, current)
            .map_err(AppError::from)
    }

    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnCertEntry>, AppError> {
        self.db
            .read(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT fingerprint, account_id, addresses_json, subject, issuer,
                            not_after_ms, cert_der, chain_der_json, sealed_key, seal_version
                       FROM smime_certs_store_own
                      WHERE fingerprint = ?1",
                        params![fingerprint],
                        |r| {
                            Ok(OwnCertEntry {
                                info: own_info(r)?,
                                cert_der: r.get(6)?,
                                chain_der: decode_chain(&r.get::<_, String>(7)?),
                                sealed_key: r.get(8)?,
                                seal_version: r.get(9)?,
                            })
                        },
                    )
                    .optional()?)
            })
            .map_err(AppError::from)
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
            .map_err(AppError::from)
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
            .map_err(AppError::from)
    }

    fn list_peers(&self) -> Result<Vec<PeerCertEntry>, AppError> {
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
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .map_err(AppError::from)
    }

    fn put_peer(&self, entry: PeerCertEntry) -> Result<(), AppError> {
        self.db.write(|tx| {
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
        })
        .map_err(AppError::from)
    }

    fn record_retired_vault_label(&self, label: &str) {
        let _ = self
            .db
            .write_err(|tx| repos::record_pending_vault_delete(tx, label));
    }

    fn sweep_retired_vault_labels(&self, vault: &dyn crate::vault::SecretVault) {
        let _ = self
            .db
            .write_err(|tx| repos::sweep_pending_vault_deletes(tx, vault));
    }
}
