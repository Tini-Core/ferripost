//! OpenPGP key storage (own keys and peer keys).
//!
//! Own private keys live in the store doubly protected: the OpenPGP key
//! itself is locked with a random per-key passphrase, and the armored key
//! material is additionally sealed with AES-256-GCM under a random seal key.
//! Both secrets sit in the [`SecretVault`] — a copied store alone reveals
//! nothing, and there are no passphrase prompts in daily use. Peer public
//! keys are stored per address with their source (Autocrypt, manual import,
//! WKD, keyserver).

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, SystemTime},
};

use ferripost_core::{AccountId, AppError};
use pgp::{
    composed::{
        Deserializable, EncryptionCaps, KeyType, SecretKeyParamsBuilder, SignedPublicKey,
        SignedPublicSubKey, SignedSecretKey, SubkeyParamsBuilder,
    },
    crypto::ecc_curve::ECCCurve,
    types::{KeyDetails, KeyVersion, Password, SecretParams},
};
use zeroize::Zeroizing;

use crate::vault::SecretVault;

#[path = "keystore_backup.rs"]
mod backup;
pub use backup::{
    add_post_quantum_subkey, export_own_key_backup, extend_own_key, extend_own_key_with_duration,
    import_own_key_backup,
};

/// Own-key sealing, versioned vault labels and the crash-safe commit
/// protocol live in a dedicated module; re-exported here so existing
/// `keystore::` paths keep working.
#[path = "keystore_own.rs"]
pub(crate) mod own;
pub(crate) use own::{commit_sealed_own_key, store_own_key};
pub use own::{delete_own_key, own_key_passphrase, unlock_own_key, unlocked_own_keys};

#[path = "sqlite_store.rs"]
mod sqlite_store;
pub use sqlite_store::SqlitePgpKeyStore;

/// How long the composer points out that a contact's key changed (30 days).
pub const KEY_CHANGE_NOTICE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Where a peer key came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerKeySource {
    Autocrypt,
    Manual,
    Wkd,
    Keyserver,
}

/// Where an own key came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOrigin {
    Generated,
    Imported,
}

/// Public information about an own key.
#[derive(Clone, Debug)]
pub struct OwnKeyInfo {
    /// Fingerprint, upper-case hex.
    pub fingerprint: String,
    pub account_id: Option<AccountId>,
    pub user_ids: Vec<String>,
    pub created_at: SystemTime,
    pub backed_up_at: Option<SystemTime>,
    /// `None` = never expires.
    pub expires_at: Option<SystemTime>,
    pub armored_public: String,
    pub origin: KeyOrigin,
}

/// A stored own key. The private key material is sealed (AES-256-GCM) and,
/// when the key carries an OpenPGP passphrase, additionally locked.
#[derive(Clone)]
pub struct OwnKeyEntry {
    pub info: OwnKeyInfo,
    /// AES-256-GCM sealed armored private key (`iv || tag || ciphertext`).
    pub sealed_private: Vec<u8>,
    /// Generation of the vault seal/passphrase labels this ciphertext is
    /// committed to. `0` reads the legacy unversioned labels; every new
    /// write commits a fresh `>= 1` generation atomically with the
    /// ciphertext.
    pub seal_version: u32,
}

impl std::fmt::Debug for OwnKeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnKeyEntry")
            .field("info", &self.info)
            .field("sealed_private_len", &self.sealed_private.len())
            .field("seal_version", &self.seal_version)
            .finish()
    }
}

/// A stored peer key.
#[derive(Clone, Debug)]
pub struct PeerKeyEntry {
    pub address: String,
    /// Fingerprint, upper-case hex.
    pub fingerprint: String,
    pub armored_public: String,
    pub source: PeerKeySource,
    pub prefer_encrypt_mutual: bool,
    pub first_seen: SystemTime,
    pub last_seen: SystemTime,
    pub verified: bool,
}

/// Storage for own and peer OpenPGP keys.
pub trait PgpKeyStore: Send + Sync {
    fn list_own(&self) -> Vec<OwnKeyInfo>;
    /// Durable implementations must reserve independently of the ciphertext write.
    fn reserve_generation(&self, _fingerprint: &str, current: u32) -> Result<u32, AppError> {
        current.checked_add(1).ok_or(AppError::Unavailable)
    }
    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnKeyEntry>, AppError>;
    fn put_own(&self, entry: OwnKeyEntry) -> Result<(), AppError>;
    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError>;
    fn list_peers(&self) -> Vec<PeerKeyEntry>;
    fn put_peer(&self, entry: PeerKeyEntry);
    /// Records a retired vault label that could not be removed immediately so
    /// a later sweep cleans it up instead of leaking it in the vault.
    fn record_retired_vault_label(&self, _label: &str) {}
    /// Sweeps previously recorded retired vault labels.
    fn sweep_retired_vault_labels(&self, _vault: &dyn SecretVault) {}
}

/// In-memory key store. Production wiring replaces this with [`SqlitePgpKeyStore`].
#[derive(Default)]
pub struct MemoryPgpKeyStore {
    own: Mutex<HashMap<String, OwnKeyEntry>>,
    peers: Mutex<HashMap<(String, String), PeerKeyEntry>>,
    retired_labels: Mutex<Vec<String>>,
}

impl MemoryPgpKeyStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for MemoryPgpKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryPgpKeyStore").finish_non_exhaustive()
    }
}

impl PgpKeyStore for MemoryPgpKeyStore {
    fn list_own(&self) -> Vec<OwnKeyInfo> {
        self.own
            .lock()
            .map(|own| own.values().map(|e| e.info.clone()).collect())
            .unwrap_or_default()
    }

    fn own_entry(&self, fingerprint: &str) -> Result<Option<OwnKeyEntry>, AppError> {
        Ok(self
            .own
            .lock()
            .map_err(|_| AppError::Unavailable)?
            .get(fingerprint)
            .cloned())
    }

    fn put_own(&self, entry: OwnKeyEntry) -> Result<(), AppError> {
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

    fn list_peers(&self) -> Vec<PeerKeyEntry> {
        self.peers
            .lock()
            .map(|peers| peers.values().cloned().collect())
            .unwrap_or_default()
    }

    fn put_peer(&self, entry: PeerKeyEntry) {
        if let Ok(mut peers) = self.peers.lock() {
            let key = (entry.address.clone(), entry.fingerprint.clone());
            peers
                .entry(key)
                .and_modify(|existing| {
                    existing.armored_public = entry.armored_public.clone();
                    existing.prefer_encrypt_mutual = entry.prefer_encrypt_mutual;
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

/// A random 32-byte passphrase, base64url-encoded.
fn random_passphrase() -> Result<Zeroizing<String>, AppError> {
    let bytes = random_seal_key()?;
    use base64::Engine;
    Ok(Zeroizing::new(
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes.as_slice()),
    ))
}

/// A random 32-byte seal key.
fn random_seal_key() -> Result<Zeroizing<[u8; 32]>, AppError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(bytes.as_mut_slice()).map_err(|_| AppError::Unavailable)?;
    Ok(bytes)
}

/// The fingerprint of a key as upper-case hex.
pub fn fingerprint_hex(key: &SignedPublicKey) -> String {
    key.fingerprint().to_string().to_uppercase()
}

/// The fingerprint of a secret key as upper-case hex.
pub fn secret_fingerprint_hex(key: &SignedSecretKey) -> String {
    key.fingerprint().to_string().to_uppercase()
}

/// Whether a secret key is passphrase-locked.
pub fn is_locked(key: &SignedSecretKey) -> bool {
    matches!(key.primary_key.secret_params(), SecretParams::Encrypted(_))
        || key
            .secret_subkeys
            .iter()
            .any(|subkey| matches!(subkey.key.secret_params(), SecretParams::Encrypted(_)))
}

fn all_packets_locked(key: &SignedSecretKey) -> bool {
    matches!(key.primary_key.secret_params(), SecretParams::Encrypted(_))
        && key
            .secret_subkeys
            .iter()
            .all(|subkey| matches!(subkey.key.secret_params(), SecretParams::Encrypted(_)))
}

/// Email addresses of a key's user IDs (lower case).
pub fn key_addresses(key: &SignedPublicKey) -> Vec<String> {
    key.details
        .users
        .iter()
        .filter(|user| user.verify_bindings(&key.primary_key).is_ok())
        .filter_map(|user| crate::mime::extract_address(user.id.as_str()))
        .collect()
}

/// The user ID strings of a public key.
pub fn user_id_strings(key: &SignedPublicKey) -> Vec<String> {
    key.details
        .users
        .iter()
        .filter_map(|user| user.id.as_str().map(str::to_owned))
        .collect()
}

/// The user ID strings of a secret key.
pub fn secret_user_id_strings(key: &SignedSecretKey) -> Vec<String> {
    key.details
        .users
        .iter()
        .filter_map(|user| user.id.as_str().map(str::to_owned))
        .collect()
}

/// Parses an armored or binary public key.
pub fn parse_public_key(bytes: &[u8]) -> Result<SignedPublicKey, AppError> {
    let (key, _) =
        SignedPublicKey::from_reader_single(bytes).map_err(|_| AppError::InvalidInput)?;
    Ok(key)
}

/// Parses an armored or binary secret key.
pub fn parse_secret_key(bytes: &[u8]) -> Result<SignedSecretKey, AppError> {
    let (key, _) =
        SignedSecretKey::from_reader_single(bytes).map_err(|_| AppError::InvalidInput)?;
    Ok(key)
}

/// Armors a public key.
pub fn armor_public_key(key: &SignedPublicKey) -> Result<String, AppError> {
    key.to_armored_string(Default::default())
        .map_err(|_| AppError::InvalidInput)
}

/// Armors a secret key.
pub fn armor_secret_key(key: &SignedSecretKey) -> Result<String, AppError> {
    key.to_armored_string(Default::default())
        .map_err(|_| AppError::InvalidInput)
}

/// The expiry of the primary key; `None` = never expires or unknown.
pub fn key_expiry(key: &SignedPublicKey) -> Option<SystemTime> {
    let created: SystemTime = key.primary_key.created_at().into();
    match key
        .details
        .users
        .first()?
        .signatures
        .first()?
        .key_expiration_time()?
    {
        pgp::types::ExpirationDuration::NoExpiration => None,
        pgp::types::ExpirationDuration::Expiring { duration } => {
            Some(created + Duration::from_secs(u64::from(duration.get())))
        }
    }
}

/// Checks a secret key's passphrase without changing the stored key.
/// rPGP's `unlock` runs a closure over the unlocked material; operations
/// therefore receive the passphrase separately instead of pretending that
/// this function returns an unlocked copy.
pub fn verify_passphrase(key: &SignedSecretKey, passphrase: &str) -> bool {
    matches!(
        key.unlock(&Password::from(passphrase), |_key, _pw| Ok(())),
        Ok(Ok(()))
    )
}

/// Re-locks every secret packet with a fresh passphrase. The input key is
/// cloned, so a failure never leaves the stored key half-unlocked.
pub(crate) fn relock_key(
    key: &SignedSecretKey,
    old_passphrase: Option<&str>,
    new_passphrase: &Zeroizing<String>,
) -> Result<SignedSecretKey, AppError> {
    let mut unlocked = key.clone();
    let old_password = Password::from(old_passphrase.unwrap_or(""));
    unlocked
        .primary_key
        .remove_password(&old_password)
        .map_err(|_| AppError::InvalidInput)?;
    for subkey in &mut unlocked.secret_subkeys {
        subkey
            .key
            .remove_password(&old_password)
            .map_err(|_| AppError::InvalidInput)?;
    }
    let new_password = Password::from(new_passphrase.as_str());
    unlocked
        .primary_key
        .set_password(rand08::thread_rng(), &new_password)
        .map_err(|_| AppError::Unavailable)?;
    for subkey in &mut unlocked.secret_subkeys {
        subkey
            .key
            .set_password(rand08::thread_rng(), &new_password)
            .map_err(|_| AppError::Unavailable)?;
    }
    if !all_packets_locked(&unlocked) {
        return Err(AppError::Unavailable);
    }
    Ok(unlocked)
}

/// Returns true when the armored public key contains a post-quantum hybrid
/// encryption subkey (RFC 9980 ML-KEM-768+X25519 / ML-KEM-1024+X448).
pub fn has_post_quantum_subkey(armored_public: &str) -> bool {
    let Ok((key, _)) = SignedPublicKey::from_string(armored_public) else {
        return false;
    };
    key.public_subkeys.iter().any(is_post_quantum)
}

fn is_post_quantum(subkey: &SignedPublicSubKey) -> bool {
    matches!(
        subkey.key.algorithm(),
        pgp::crypto::public_key::PublicKeyAlgorithm::MlKem768X25519
            | pgp::crypto::public_key::PublicKeyAlgorithm::MlKem1024X448
    )
}

/// The key for a file that may end up in another program: without the
/// post-quantum part, which GnuPG 2.4 can't read.
pub fn classic_public_key(armored_public: &str) -> Result<String, AppError> {
    let mut key = parse_public_key(armored_public.as_bytes())?;
    key.public_subkeys.retain(|subkey| !is_post_quantum(subkey));
    armor_public_key(&key)
}

/// Generates a v4 own key pair (Ed25519Legacy + Curve25519Legacy), the
/// compatibility default for current OpenPGP implementations.
pub fn generate_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: Option<AccountId>,
    name: Option<&str>,
    email: &str,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    generate_own_key_with_version(store, vault, account_id, name, email, now, KeyVersion::V4)
}

/// Generates an own key pair with an explicit OpenPGP key version. V6 uses
/// the RFC 9580 Ed25519/X25519 algorithms; V4 uses their legacy counterparts.
/// Every generated private key is locked with a fresh random passphrase and
/// sealed with a fresh random vault key.
pub fn generate_own_key_with_version(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: Option<AccountId>,
    name: Option<&str>,
    email: &str,
    now: SystemTime,
    version: KeyVersion,
) -> Result<OwnKeyInfo, AppError> {
    let (primary_type, encryption_type) = match version {
        KeyVersion::V4 => (
            KeyType::Ed25519Legacy,
            KeyType::ECDH(ECCCurve::Curve25519Legacy),
        ),
        KeyVersion::V6 => (KeyType::Ed25519, KeyType::X25519),
        _ => return Err(AppError::InvalidInput),
    };
    let passphrase = random_passphrase()?;
    let user_id = match name {
        Some(name) if !name.is_empty() => format!("{name} <{}>", email.to_ascii_lowercase()),
        _ => format!("<{}>", email.to_ascii_lowercase()),
    };
    let encryption_subkey = |algorithm| {
        SubkeyParamsBuilder::default()
            .version(version)
            .key_type(algorithm)
            .can_encrypt(EncryptionCaps::All)
            .build()
            .map_err(|_| AppError::InvalidInput)
    };
    let mut params = SecretKeyParamsBuilder::default();
    params
        .version(version)
        .key_type(primary_type)
        .can_sign(true)
        .can_certify(true)
        .primary_user_id(user_id)
        .preferred_symmetric_algorithms(
            vec![pgp::crypto::sym::SymmetricKeyAlgorithm::AES256].into(),
        )
        .subkey(encryption_subkey(encryption_type)?)
        .subkey(encryption_subkey(KeyType::MlKem768X25519)?);
    let key = params
        .build()
        .map_err(|_| AppError::InvalidInput)?
        .generate(rand08::thread_rng())
        .map_err(|_| AppError::Unavailable)?;
    let key = relock_key(&key, None, &passphrase)?;
    store_own_key(
        store,
        vault,
        account_id,
        &key,
        Some(&passphrase),
        KeyOrigin::Generated,
        now,
    )
}

/// Imports an existing armored private key. The old passphrase is needed once
/// for locked packets; every primary/subkey packet is then re-locked with a
/// fresh random per-key passphrase and sealed with a fresh vault seal key.
/// A saved backup is accepted too; its password is the recovery code.
pub fn import_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: Option<AccountId>,
    armored: &str,
    passphrase: Option<&str>,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    if armored.contains("-----BEGIN PGP MESSAGE-----") {
        let code = passphrase.unwrap_or_default().trim();
        return import_own_key_backup(store, vault, account_id, armored, code, now);
    }
    let key = parse_secret_key(armored.as_bytes()).map_err(|_| invalid_key_error())?;
    let old_passphrase = if is_locked(&key) {
        let Some(passphrase) = passphrase else {
            return Err(AppError::User(ferripost_core::UserFacingError {
                de: "Dieser Schlüssel ist mit einem Passwort geschützt".to_owned(),
                en: "This key is protected with a password".to_owned(),
            }));
        };
        if !verify_passphrase(&key, passphrase) {
            return Err(AppError::User(ferripost_core::UserFacingError {
                de: "Das Passwort passt nicht zu diesem Schlüssel".to_owned(),
                en: "The password does not match this key".to_owned(),
            }));
        }
        Some(passphrase)
    } else {
        None
    };
    let new_passphrase = random_passphrase()?;
    let key = relock_key(&key, old_passphrase, &new_passphrase)?;
    store_own_key(
        store,
        vault,
        account_id,
        &key,
        Some(&new_passphrase),
        KeyOrigin::Imported,
        now,
    )
}

fn invalid_key_error() -> AppError {
    AppError::User(ferripost_core::UserFacingError {
        de: "Kein gültiger OpenPGP-Schlüssel".to_owned(),
        en: "Not a valid OpenPGP key".to_owned(),
    })
}

/// Stores a public key for an address. Only keys that actually carry the
/// address as a user ID are accepted (an Autocrypt header for someone else's
/// key must not attach it to the sender). Returns the fingerprint.
pub fn upsert_peer_key(
    store: &dyn PgpKeyStore,
    address: &str,
    key: &SignedPublicKey,
    source: PeerKeySource,
    prefer_encrypt_mutual: bool,
    seen_at: SystemTime,
) -> Option<String> {
    let lower = address.to_ascii_lowercase();
    if !key_addresses(key).contains(&lower) {
        return None;
    }
    let fingerprint = fingerprint_hex(key);
    let armored_public = armor_public_key(key).ok()?;
    store.put_peer(PeerKeyEntry {
        address: lower,
        fingerprint: fingerprint.clone(),
        armored_public,
        source,
        prefer_encrypt_mutual,
        first_seen: seen_at,
        last_seen: seen_at,
        verified: false,
    });
    Some(fingerprint)
}

/// Manual import of someone's public key (armored); one row per user-ID
/// address. Returns the stored addresses.
pub fn import_peer_key(
    store: &dyn PgpKeyStore,
    armored: &str,
    now: SystemTime,
) -> Result<Vec<String>, AppError> {
    let key = parse_public_key(armored.as_bytes()).map_err(|_| invalid_key_error())?;
    let mut stored = Vec::new();
    for address in key_addresses(&key) {
        if upsert_peer_key(store, &address, &key, PeerKeySource::Manual, false, now).is_some() {
            stored.push(address);
        }
    }
    if stored.is_empty() {
        return Err(AppError::User(ferripost_core::UserFacingError {
            de: "Der Schlüssel enthält keine gültige E-Mail-Adresse".to_owned(),
            en: "The key contains no valid email address".to_owned(),
        }));
    }
    Ok(stored)
}

/// When the key used for an address replaced an earlier one within the last
/// 30 days, the time it was first seen; otherwise `None`. A key the user
/// added by hand is no surprise and gets no notice.
pub fn recent_key_change(
    store: &dyn PgpKeyStore,
    address: &str,
    fingerprint: &str,
    now: SystemTime,
) -> Option<SystemTime> {
    recent_key_change_in(&store.list_peers(), address, fingerprint, now)
}

/// Snapshot variant of [`recent_key_change`] so outgoing planning resolves
/// every recipient against one consistent store read.
pub(crate) fn recent_key_change_in(
    peers: &[PeerKeyEntry],
    address: &str,
    fingerprint: &str,
    now: SystemTime,
) -> Option<SystemTime> {
    let lower = address.to_ascii_lowercase();
    let upper = fingerprint.to_uppercase();
    let row = peers
        .iter()
        .find(|entry| entry.address == lower && entry.fingerprint == upper)?;
    if row.source == PeerKeySource::Manual {
        return None;
    }
    let age = now.duration_since(row.first_seen).unwrap_or(Duration::ZERO);
    if age >= KEY_CHANGE_NOTICE {
        return None;
    }
    let earlier = peers.iter().any(|entry| {
        entry.address == lower && entry.fingerprint != upper && entry.first_seen < row.first_seen
    });
    earlier.then_some(row.first_seen)
}

/// Public keys that may have signed mail from this address (own keys
/// included).
pub fn verification_keys_for(
    store: &dyn PgpKeyStore,
    address: Option<&str>,
) -> Vec<SignedPublicKey> {
    let mut keys = Vec::new();
    if let Some(address) = address {
        let lower = address.to_ascii_lowercase();
        for entry in store.list_peers() {
            if entry.address == lower
                && let Ok(key) = parse_public_key(entry.armored_public.as_bytes())
            {
                keys.push(key);
            }
        }
    }
    for info in store.list_own() {
        if let Ok(key) = parse_public_key(info.armored_public.as_bytes()) {
            keys.push(key);
        }
    }
    keys
}

/// The public key to encrypt to for an address: the most recently seen
/// stored key that names the address and is not expired. `None` = no usable
/// key on this device.
pub fn encryption_key_for(
    store: &dyn PgpKeyStore,
    address: &str,
    now: SystemTime,
) -> Option<SignedPublicKey> {
    encryption_key_in(&store.list_peers(), &store.list_own(), address, now)
}

/// Snapshot variant of [`encryption_key_for`]: outgoing planning fetches the
/// peer and own key lists once and resolves every recipient against that
/// single consistent read instead of re-querying the store per recipient.
pub(crate) fn encryption_key_in(
    peers: &[PeerKeyEntry],
    own: &[OwnKeyInfo],
    address: &str,
    now: SystemTime,
) -> Option<SignedPublicKey> {
    let lower = address.to_ascii_lowercase();
    let mut peers: Vec<PeerKeyEntry> = peers
        .iter()
        .filter(|entry| entry.address == lower)
        .cloned()
        .collect();
    peers.sort_by_key(|entry| {
        (
            std::cmp::Reverse(entry.verified),
            std::cmp::Reverse(entry.last_seen),
        )
    });
    for entry in peers {
        let Ok(key) = parse_public_key(entry.armored_public.as_bytes()) else {
            continue;
        };
        if !key_addresses(&key).contains(&lower) {
            continue;
        }
        if key_expiry(&key).is_some_and(|expiry| expiry <= now)
            || super::encryption_key::select(&key, now).is_none()
        {
            continue;
        }
        return Some(key);
    }
    // Own keys for mail to oneself.
    let mut own: Vec<OwnKeyInfo> = own.to_vec();
    own.sort_by_key(|info| std::cmp::Reverse(info.created_at));
    for info in own {
        if info.expires_at.is_some_and(|expiry| expiry <= now) {
            continue;
        }
        let Ok(key) = parse_public_key(info.armored_public.as_bytes()) else {
            continue;
        };
        if key_addresses(&key).contains(&lower)
            && super::encryption_key::select(&key, now).is_some()
        {
            return Some(key);
        }
    }
    None
}

/// The account's own key for signing: unlocked, not expired, newest first.
/// Returns the key and its passphrase.
pub fn sending_key_for(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: AccountId,
    now: SystemTime,
) -> Option<(SignedSecretKey, Zeroizing<String>)> {
    let mut own: Vec<OwnKeyInfo> = store
        .list_own()
        .into_iter()
        .filter(|info| {
            info.account_id == Some(account_id) && info.expires_at.is_none_or(|expiry| expiry > now)
        })
        .collect();
    own.sort_by_key(|info| std::cmp::Reverse(info.created_at));
    for info in own {
        if let Some(pair) = unlock_own_key(store, vault, &info.fingerprint) {
            return Some(pair);
        }
    }
    None
}
