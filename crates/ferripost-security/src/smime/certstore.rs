//! Own S/MIME certificates and peer certificate learning.
//!
//! Own private keys are imported from `.p12`/`.pfx` files (password needed
//! once) and then sealed with AES-256-GCM under a random 32-byte key that
//! lives in the [`SecretVault`] — a copied store alone does not reveal the
//! key. Peer certificates are learned only from valid, trusted signatures
//! whose certificate allows encryption (RFC 8550 purpose checks) — the same
//! rule Outlook and Apple Mail apply.

use std::{collections::HashMap, sync::Mutex, time::SystemTime};

use ferripost_core::{AccountId, AppError};
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::vault::SecretVault;

use super::{keys::PrivateKey, pkcs12, verify::VerifiedSmimeSigner, x509};

#[path = "sqlite_store.rs"]
mod sqlite_store;
pub use sqlite_store::SqliteCertStore;

/// Serializes seal-version allocation and commits so concurrent imports for
/// the same fingerprint never race on the same immutable version label.
static CERT_COMMIT_LOCK: Mutex<()> = Mutex::new(());

/// Legacy label prefix for the per-certificate seal key in the vault
/// (read for pre-versioning entries only).
const LEGACY_SEAL_KEY_PREFIX: &str = "smime.key.";
/// Label prefix for versioned per-certificate seal keys.
const SEAL_KEY_PREFIX: &str = "smime.seal.";

/// Vault label for a seal key generation. Version `0` is the legacy
/// unversioned label; every new write uses an immutable
/// `smime.seal.<fpr>.v<gen>` label so replacing private material never
/// overwrites a seal key that existing ciphertext still depends on.
fn seal_key_label(fingerprint: &str, version: u32) -> String {
    if version == 0 {
        format!("{LEGACY_SEAL_KEY_PREFIX}{fingerprint}")
    } else {
        format!("{SEAL_KEY_PREFIX}{fingerprint}.v{version}")
    }
}

/// Public information about an own certificate.
#[derive(Clone, Debug)]
pub struct OwnCertInfo {
    /// SHA-256 fingerprint of the DER certificate, upper-case hex.
    pub fingerprint: String,
    pub account_id: Option<AccountId>,
    pub addresses: Vec<String>,
    pub subject: String,
    pub issuer: String,
    pub not_after: SystemTime,
}

/// A stored own certificate with its sealed private key.
#[derive(Clone)]
pub struct OwnCertEntry {
    pub info: OwnCertInfo,
    pub cert_der: Vec<u8>,
    pub chain_der: Vec<Vec<u8>>,
    /// `iv (12) || tag (16) || ciphertext` — AES-256-GCM sealed PKCS#8.
    pub sealed_key: Vec<u8>,
    /// Generation of the vault seal label this ciphertext is committed to.
    /// `0` reads the legacy unversioned label; new writes commit a fresh
    /// `>= 1` generation atomically with the ciphertext.
    pub seal_version: u32,
}

impl std::fmt::Debug for OwnCertEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnCertEntry")
            .field("info", &self.info)
            .field("sealed_key_len", &self.sealed_key.len())
            .field("seal_version", &self.seal_version)
            .finish_non_exhaustive()
    }
}

/// A learned peer certificate.
#[derive(Clone, Debug)]
pub struct PeerCertEntry {
    pub address: String,
    pub fingerprint: String,
    pub cert_der: Vec<u8>,
    pub not_after: SystemTime,
    pub first_seen: SystemTime,
    pub last_seen: SystemTime,
}

/// Storage for own and peer S/MIME certificates.
pub trait CertStore: Send + Sync {
    fn list_own(&self) -> Vec<OwnCertInfo>;
    /// Durable implementations must reserve independently of the ciphertext write.
    fn reserve_generation(&self, _fingerprint: &str, current: u32) -> Result<u32, AppError> {
        current.checked_add(1).ok_or(AppError::Unavailable)
    }
    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnCertEntry>, AppError>;
    fn put_own(&self, entry: OwnCertEntry) -> Result<(), AppError>;
    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError>;
    fn list_peers(&self) -> Vec<PeerCertEntry>;
    fn put_peer(&self, entry: PeerCertEntry);
    /// Records a retired vault label that could not be removed immediately.
    fn record_retired_vault_label(&self, _label: &str) {}
    /// Sweeps previously recorded retired vault labels.
    fn sweep_retired_vault_labels(&self, _vault: &dyn SecretVault) {}
}

/// In-memory certificate store. Production wiring replaces this with [`SqliteCertStore`].
#[derive(Default)]
pub struct MemoryCertStore {
    own: Mutex<HashMap<String, OwnCertEntry>>,
    peers: Mutex<HashMap<(String, String), PeerCertEntry>>,
    retired_labels: Mutex<Vec<String>>,
}

impl MemoryCertStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for MemoryCertStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryCertStore").finish_non_exhaustive()
    }
}

impl CertStore for MemoryCertStore {
    fn list_own(&self) -> Vec<OwnCertInfo> {
        self.own
            .lock()
            .map(|own| own.values().map(|e| e.info.clone()).collect())
            .unwrap_or_default()
    }

    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnCertEntry>, AppError> {
        Ok(self
            .own
            .lock()
            .map_err(|_| AppError::Unavailable)?
            .get(fingerprint)
            .cloned())
    }

    fn put_own(&self, entry: OwnCertEntry) -> Result<(), AppError> {
        self.own
            .lock()
            .map_err(|_| AppError::Unavailable)?
            .insert(entry.info.fingerprint.clone(), entry);
        Ok(())
    }

    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError> {
        self.own
            .lock()
            .map_err(|_| AppError::Unavailable)?
            .remove(fingerprint);
        Ok(())
    }

    fn list_peers(&self) -> Vec<PeerCertEntry> {
        self.peers
            .lock()
            .map(|peers| peers.values().cloned().collect())
            .unwrap_or_default()
    }

    fn put_peer(&self, entry: PeerCertEntry) {
        if let Ok(mut peers) = self.peers.lock() {
            let key = (entry.address.clone(), entry.fingerprint.clone());
            peers
                .entry(key)
                .and_modify(|existing| {
                    existing.last_seen = existing.last_seen.max(entry.last_seen);
                })
                .or_insert(entry);
        }
    }

    fn record_retired_vault_label(&self, label: &str) {
        if let Ok(mut retired) = self.retired_labels.lock()
            && !retired.iter().any(|l| l == label)
        {
            retired.push(label.to_owned());
        }
    }

    fn sweep_retired_vault_labels(&self, vault: &dyn SecretVault) {
        let pending = self
            .retired_labels
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        for label in pending {
            if vault.remove(&label).is_err() {
                remaining.push(label);
            }
        }
        if let Ok(mut retired) = self.retired_labels.lock() {
            *retired = remaining;
        }
    }
}

/// Imports a `.p12`/`.pfx` file: verifies the MAC, matches the leaf
/// certificate to the private key via their SPKI, seals the key with a fresh
/// random vault key and stores certificate + chain.
pub fn import_p12(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    data: &[u8],
    password: &str,
    account_id: Option<AccountId>,
) -> Result<OwnCertInfo, AppError> {
    let contents = pkcs12::read_p12(data, password)?;
    let private = PrivateKey::from_pkcs8_der(&contents.pkcs8)?;
    let public_der = private.public_key_der()?;

    // The leaf is the certificate whose public key matches the private key.
    let mut leaf: Option<(Vec<u8>, Certificate)> = None;
    let mut chain = Vec::new();
    for der in &contents.certs {
        let Ok(cert) = x509::parse_certificate(der) else {
            continue;
        };
        let matches = x509::spki_der(&cert).is_ok_and(|spki| spki == public_der);
        if matches && leaf.is_none() {
            leaf = Some((der.clone(), cert));
        } else {
            chain.push(der.clone());
        }
    }
    let Some((leaf_der, leaf_cert)) = leaf else {
        return Err(AppError::User(ferripost_core::UserFacingError {
            de: "Kein Zertifikat passt zum privaten Schlüssel".to_owned(),
            en: "No certificate matches the private key".to_owned(),
        }));
    };

    let fingerprint = x509::fingerprint_sha256_hex(&leaf_der);
    let addresses = x509::certificate_addresses(&leaf_cert);
    let (_, not_after) = x509::validity_window(&leaf_cert);

    let info = OwnCertInfo {
        fingerprint: fingerprint.clone(),
        account_id,
        addresses,
        subject: leaf_cert.tbs_certificate().subject().to_string(),
        issuer: leaf_cert.tbs_certificate().issuer().to_string(),
        not_after,
    };
    commit_sealed_cert(
        store,
        vault,
        &fingerprint,
        &contents.pkcs8,
        leaf_der,
        chain,
        info,
    )
}

/// Commits a freshly sealed private key under the next seal generation.
///
/// Crash-safe replacement protocol (review finding 11): the new seal key is
/// written under the NEXT immutable version label first, ciphertext plus
/// version are committed in one store write, reopening is verified, and only
/// then is the previous generation's label retired. Any failure before the
/// commit leaves the previous entry fully readable; a failed verification
/// rolls the store back to the previous entry.
fn commit_sealed_cert(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
    pkcs8: &[u8],
    cert_der: Vec<u8>,
    chain_der: Vec<Vec<u8>>,
    info: OwnCertInfo,
) -> Result<OwnCertInfo, AppError> {
    let _guard = CERT_COMMIT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let previous = store.own_entry(fingerprint)?;
    let version = store.reserve_generation(
        fingerprint,
        previous.as_ref().map_or(0, |entry| entry.seal_version),
    )?;
    let seal_key = random_32_bytes()?;
    let sealed_key = seal(pkcs8, &seal_key)?;
    vault
        .put(
            &seal_key_label(fingerprint, version),
            Zeroizing::new(seal_key.to_vec()),
        )
        .map_err(AppError::from)?;
    let saved = store.put_own(OwnCertEntry {
        info: info.clone(),
        cert_der,
        chain_der,
        sealed_key,
        seal_version: version,
    });
    // Verify reopening succeeds before retiring the previous generation.
    if saved.is_err() || unseal_own_key(store, vault, fingerprint).is_none() {
        // A failed SQL transaction leaves the previous generation in place.
        // On a verification failure, restore it before touching vault labels.
        if saved.is_ok() {
            match &previous {
                Some(previous) => store.put_own(previous.clone())?,
                None => store.delete_own(fingerprint)?,
            }
        }
        let label = seal_key_label(fingerprint, version);
        if vault.remove(&label).is_err() {
            store.record_retired_vault_label(&label);
        }
        return Err(AppError::Unavailable);
    }
    if let Some(previous) = &previous {
        let label = seal_key_label(fingerprint, previous.seal_version);
        if vault.remove(&label).is_err() {
            store.record_retired_vault_label(&label);
        }
    }
    store.sweep_retired_vault_labels(vault);
    Ok(info)
}

/// Reads and unseals the PKCS#8 private key of an own certificate entry.
fn unseal_own_key(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
) -> Option<Zeroizing<Vec<u8>>> {
    let entry = store.own_entry(fingerprint).ok()??;
    let key = vault
        .get(&seal_key_label(fingerprint, entry.seal_version))
        .ok()??;
    unseal(&entry.sealed_key, &key).ok()
}

/// All own certificates with their unsealed private keys, for decryption.
/// Entries whose vault key is missing (restored store without keychain),
/// whose vault read fails, or whose seal does not open are skipped.
pub fn unlocked_own_certs(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
) -> Vec<(Vec<u8>, PrivateKey)> {
    let mut out = Vec::new();
    for info in store.list_own() {
        let Some(pkcs8) = unseal_own_key(store, vault, &info.fingerprint) else {
            continue;
        };
        let Ok(private) = PrivateKey::from_pkcs8_der(&pkcs8) else {
            continue;
        };
        let Ok(Some(entry)) = store.own_entry(&info.fingerprint) else {
            continue;
        };
        out.push((entry.cert_der, private));
    }
    out
}

/// The account's current certificate with its key, for signing: valid now,
/// longest remaining validity first.
pub fn signing_cert_for(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    account_id: AccountId,
    now: SystemTime,
) -> Option<(Vec<u8>, Vec<Vec<u8>>, PrivateKey)> {
    let mut candidates: Vec<OwnCertEntry> = store
        .list_own()
        .iter()
        .filter(|info| info.account_id == Some(account_id) && info.not_after > now)
        .filter_map(|info| store.own_entry(&info.fingerprint).ok().flatten())
        .collect();
    candidates.sort_by_key(|entry| std::cmp::Reverse(entry.info.not_after));
    for entry in candidates {
        let Some(pkcs8) = unseal_own_key(store, vault, &entry.info.fingerprint) else {
            continue;
        };
        let Ok(private) = PrivateKey::from_pkcs8_der(&pkcs8) else {
            continue;
        };
        return Some((entry.cert_der, entry.chain_der, private));
    }
    None
}

/// Deletes an own certificate and its vault seal keys (current generation
/// and legacy unversioned label). Vault secrets are deleted BEFORE removing
/// the store entry so a vault failure never orphans the seal key permanently.
pub fn delete_own_cert(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
) -> Result<(), AppError> {
    let _guard = CERT_COMMIT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let version = store
        .own_entry(fingerprint)?
        .map_or(0, |entry| entry.seal_version);
    vault
        .remove(&seal_key_label(fingerprint, version))
        .map_err(AppError::from)?;
    if version != 0 {
        vault
            .remove(&seal_key_label(fingerprint, 0))
            .map_err(AppError::from)?;
    }
    store.delete_own(fingerprint)?;
    store.sweep_retired_vault_labels(vault);
    Ok(())
}

/// The certificate to encrypt to for an address: valid now, most recently
/// seen first.
pub fn peer_cert_for(store: &dyn CertStore, address: &str, now: SystemTime) -> Option<Vec<u8>> {
    peer_cert_in(&store.list_peers(), address, now)
}

/// Snapshot variant of [`peer_cert_for`] so outgoing planning resolves every
/// recipient against one consistent store read.
pub(crate) fn peer_cert_in(
    peers: &[PeerCertEntry],
    address: &str,
    now: SystemTime,
) -> Option<Vec<u8>> {
    let lower = address.to_ascii_lowercase();
    let mut candidates: Vec<PeerCertEntry> = peers
        .iter()
        .filter(|entry| entry.address == lower && entry.not_after > now)
        .cloned()
        .collect();
    candidates.sort_by_key(|entry| std::cmp::Reverse(entry.last_seen));
    candidates.into_iter().next().map(|entry| entry.cert_der)
}

/// Public peer-learning boundary: takes the opaque [`VerifiedSmimeSigner`]
/// proof that only `verify_smime` can construct, so no caller can forge a
/// trusted result and teach the store an arbitrary certificate.
pub fn learn_peer_cert(
    store: &dyn CertStore,
    address: &str,
    signer: &VerifiedSmimeSigner,
    now: SystemTime,
) -> bool {
    remember_peer_cert(store, address, signer.certificate_der(), now)
}

/// Crate-internal storage helper. The unified parser calls this only after
/// `verify_smime` has returned `Valid`; it is not public, so embedders cannot
/// bypass the trusted-signature boundary with an arbitrary certificate.
pub(crate) fn remember_peer_cert(
    store: &dyn CertStore,
    address: &str,
    cert_der: &[u8],
    now: SystemTime,
) -> bool {
    let lower = address.to_ascii_lowercase();
    let Ok(cert) = x509::parse_certificate(cert_der) else {
        return false;
    };
    if !x509::certificate_addresses(&cert).contains(&lower) {
        return false;
    }
    if !x509::certificate_allows(&cert, x509::CertUse::Encrypt) {
        return false;
    }
    let (_, not_after) = x509::validity_window(&cert);
    if not_after <= now {
        return false;
    }
    store.put_peer(PeerCertEntry {
        address: lower,
        fingerprint: x509::fingerprint_sha256_hex(cert_der),
        cert_der: cert_der.to_vec(),
        not_after,
        first_seen: now,
        last_seen: now,
    });
    true
}

/// 32 random bytes for a seal key or IV. Fails when the OS RNG is
/// unavailable — weak randomness is never an acceptable fallback for keys.
fn random_32_bytes() -> Result<[u8; 32], AppError> {
    let mut out = [0u8; 32];
    getrandom::getrandom(&mut out).map_err(|_| AppError::Unavailable)?;
    Ok(out)
}

/// Seals PKCS#8 DER with AES-256-GCM: `iv (12) || tag (16) || ciphertext`.
pub fn seal(plain: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, AppError> {
    use aes_gcm::aead::{Aead, KeyInit};
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).map_err(|_| AppError::Unavailable)?;
    let iv = random_32_bytes()?;
    let nonce = aes_gcm::Nonce::try_from(&iv[..12]).map_err(|_| AppError::Unavailable)?;
    let encrypted = cipher
        .encrypt(&nonce, plain)
        .map_err(|_| AppError::Unavailable)?;
    // aes-gcm returns ciphertext || tag; store iv || tag || ciphertext.
    let tag_start = encrypted.len().saturating_sub(16);
    let mut out = Vec::with_capacity(12 + encrypted.len());
    out.extend_from_slice(&iv[..12]);
    out.extend_from_slice(&encrypted[tag_start..]);
    out.extend_from_slice(&encrypted[..tag_start]);
    Ok(out)
}

/// Opens a sealed PKCS#8 blob. Fails on tag mismatch.
pub fn unseal(sealed: &[u8], key: &[u8]) -> Result<Zeroizing<Vec<u8>>, AppError> {
    use aes_gcm::aead::{Aead, KeyInit};
    if sealed.len() < 28 {
        return Err(AppError::InvalidInput);
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).map_err(|_| AppError::InvalidInput)?;
    let nonce = aes_gcm::Nonce::try_from(&sealed[..12]).map_err(|_| AppError::InvalidInput)?;
    let tag = &sealed[12..28];
    let ciphertext = &sealed[28..];
    // Reassemble ciphertext || tag for the aead API.
    let mut combined = Vec::with_capacity(ciphertext.len() + 16);
    combined.extend_from_slice(ciphertext);
    combined.extend_from_slice(tag);
    let plain = cipher
        .decrypt(&nonce, combined.as_slice())
        .map_err(|_| AppError::InvalidInput)?;
    Ok(Zeroizing::new(plain))
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;
    use crate::vault::{FailingVault, MemorySecretVault};

    fn now() -> SystemTime {
        FIXTURES.now
    }

    #[test]
    fn imports_all_fixture_files_and_unlocks() {
        for data in [
            FIXTURES.tim_rsa.as_slice(),
            FIXTURES.tim_ec.as_slice(),
            FIXTURES.tim_legacy.as_slice(),
        ] {
            let store = MemoryCertStore::new();
            let vault = MemorySecretVault::new();
            let info = import_p12(&store, &vault, data, "test123", None).expect("import");
            assert!(!info.fingerprint.is_empty());
            let unlocked = unlocked_own_certs(&store, &vault);
            assert_eq!(unlocked.len(), 1);
        }
    }

    #[test]
    fn wrong_password_does_not_import() {
        let store = MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        assert!(import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "nope", None).is_err());
        assert!(store.list_own().is_empty());
    }

    #[test]
    fn seal_roundtrip_and_tamper_detection() {
        let key = random_32_bytes().expect("rng");
        let secret = b"pkcs8 der bytes";
        let sealed = seal(secret, &key).expect("seal");
        let opened = unseal(&sealed, &key).expect("unseal");
        assert_eq!(opened.as_slice(), secret);
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(unseal(&tampered, &key).is_err());
        // Wrong key fails too.
        let other = random_32_bytes().expect("rng");
        assert!(unseal(&sealed, &other).is_err());
    }

    #[test]
    fn peer_learning_enforces_purpose_and_address() {
        let store = MemoryCertStore::new();
        let ca_pem = FIXTURES.ca_pem.as_str();
        let ca_der = x509::parse_pem_certificate(ca_pem).expect("ca");
        // The CA names no address and is a CA: not learnable as a peer cert.
        assert!(!remember_peer_cert(
            &store,
            "tim@me.example",
            &ca_der,
            now()
        ));
        assert!(store.list_peers().is_empty());
    }

    #[test]
    fn signing_cert_requires_matching_account() {
        let store = MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None).expect("import");
        let account = AccountId::try_from(42).expect("id");
        assert!(signing_cert_for(&store, &vault, account, now()).is_none());
    }

    #[test]
    fn seal_labels_are_versioned_and_old_generation_is_retired() {
        let store = MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        let info = import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None)
            .expect("import");
        let fpr = &info.fingerprint;
        assert!(vault.get(&seal_key_label(fpr, 1)).expect("get").is_some());
        assert!(vault.get(&seal_key_label(fpr, 0)).expect("get").is_none());

        // Re-importing the same certificate replaces it under a new generation.
        import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None).expect("reimport");
        assert!(vault.get(&seal_key_label(fpr, 2)).expect("get").is_some());
        assert!(vault.get(&seal_key_label(fpr, 1)).expect("get").is_none());
        let entry = store.own_entry(fpr).expect("store read").expect("entry");
        assert_eq!(entry.seal_version, 2);
        assert_eq!(unlocked_own_certs(&store, &vault).len(), 1);
    }

    #[test]
    fn reimport_survives_failure_at_every_step() {
        // Fault injection: fail each vault operation of a replacing import in
        // turn. After every intermediate failure the previous private key
        // must still open; a fully committed import opens as the new entry.
        for fail_at in 1..=8usize {
            let store = MemoryCertStore::new();
            let vault = FailingVault::new(MemorySecretVault::new());
            let info = import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None)
                .expect("import");
            let before = store
                .own_entry(&info.fingerprint)
                .expect("store read")
                .expect("entry");

            vault.fail_on_next(fail_at);
            let result = import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None);
            vault.allow_all();

            let unlocked = unlocked_own_certs(&store, &vault);
            assert_eq!(
                unlocked.len(),
                1,
                "private key unreadable after failure at op {fail_at}"
            );
            match result {
                Ok(_) => {
                    let after = store
                        .own_entry(&info.fingerprint)
                        .expect("store read")
                        .expect("entry");
                    assert_eq!(after.seal_version, before.seal_version + 1);
                }
                Err(_) => {
                    let after = store
                        .own_entry(&info.fingerprint)
                        .expect("store read")
                        .expect("entry");
                    assert_eq!(after.sealed_key, before.sealed_key);
                    assert_eq!(after.seal_version, before.seal_version);
                }
            }
        }
    }

    #[test]
    fn sqlite_cert_store_persists_across_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("cert-store.sqlite");
        let key = ferripost_db::DbKey::default();
        let vault = MemorySecretVault::new();

        let fpr = {
            let db = std::sync::Arc::new(
                ferripost_db::DbHandle::open(&db_path, key.clone()).expect("db"),
            );
            let store = SqliteCertStore::new(db.clone()).expect("store");
            let info = import_p12(&store, &vault, FIXTURES.tim_rsa.as_slice(), "test123", None)
                .expect("import");
            db.write(|tx|tx.execute_batch("CREATE TRIGGER reject_rotation BEFORE UPDATE ON smime_certs_store_own BEGIN SELECT RAISE(ABORT, 'rejected'); END;")).expect("trigger");
            let previous = store
                .own_entry(&info.fingerprint)
                .expect("read")
                .expect("cert");
            let pkcs8 = unseal_own_key(&store, &vault, &info.fingerprint).expect("unseal");
            assert!(
                commit_sealed_cert(
                    &store,
                    &vault,
                    &info.fingerprint,
                    &pkcs8,
                    previous.cert_der,
                    previous.chain_der,
                    info.clone()
                )
                .is_err()
            );
            assert!(unseal_own_key(&store, &vault, &info.fingerprint).is_some());
            info.fingerprint
        };

        let db2 = std::sync::Arc::new(ferripost_db::DbHandle::open(&db_path, key).expect("reopen"));
        let store2 = SqliteCertStore::new(db2).expect("store2");
        assert_eq!(
            store2
                .reserve_generation(&fpr, 1)
                .expect("reserve after failed write"),
            3
        );
        assert!(store2.own_entry(&fpr).expect("store read").is_some());
        assert_eq!(unlocked_own_certs(&store2, &vault).len(), 1);
    }
}
