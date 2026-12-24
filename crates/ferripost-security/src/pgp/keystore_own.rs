//! Own-key storage: immutable versioned vault labels and the crash-safe
//! seal-commit protocol (review finding 11).
//!
//! Replacing private material never overwrites a seal key or passphrase that
//! existing ciphertext still depends on: the new generation is written under
//! a fresh `pgp.seal.<fpr>.v<gen>` / `pgp.passphrase.<fpr>.v<gen>` label
//! first, ciphertext plus version are committed in one store write,
//! reopening is verified, and only then are the previous generation's labels
//! retired. Any failure before the commit leaves the previous entry fully
//! readable; a failed verification rolls the store back.

use std::sync::Mutex;
use std::time::SystemTime;

use ferripost_core::{AccountId, AppError};
use pgp::composed::SignedSecretKey;
use zeroize::Zeroizing;

/// Serializes seal-version allocation and commits so two concurrent updates
/// to the same fingerprint can never allocate the same immutable version label.
pub(super) static OWN_KEY_COMMIT_LOCK: Mutex<()> = Mutex::new(());

use super::{
    KeyOrigin, OwnKeyEntry, OwnKeyInfo, PgpKeyStore, armor_public_key, armor_secret_key, is_locked,
    key_expiry, parse_secret_key, random_seal_key, secret_fingerprint_hex, secret_user_id_strings,
    verify_passphrase,
};
use crate::{smime::certstore, vault::SecretVault};

/// Label prefix for the per-key passphrase in the vault.
const PASSPHRASE_PREFIX: &str = "pgp.passphrase.";
/// Label prefix for the per-key seal key in the vault.
const SEAL_PREFIX: &str = "pgp.seal.";

/// Vault label for a seal key generation. Version `0` is the legacy
/// unversioned label (`pgp.seal.<fpr>`) still read for pre-versioning
/// entries; every new write uses an immutable `pgp.seal.<fpr>.v<gen>` label
/// so replacing private material never overwrites a seal key that existing
/// ciphertext still depends on.
pub(crate) fn seal_label(fingerprint: &str, version: u32) -> String {
    if version == 0 {
        format!("{SEAL_PREFIX}{fingerprint}")
    } else {
        format!("{SEAL_PREFIX}{fingerprint}.v{version}")
    }
}

/// Vault label for a passphrase generation, versioned exactly like the seal
/// label so a crash cannot pair a new ciphertext with an old passphrase.
pub(crate) fn passphrase_label(fingerprint: &str, version: u32) -> String {
    if version == 0 {
        format!("{PASSPHRASE_PREFIX}{fingerprint}")
    } else {
        format!("{PASSPHRASE_PREFIX}{fingerprint}.v{version}")
    }
}

/// Stores an own key: seals the armored private material with a fresh vault
/// seal key and records the OpenPGP passphrase when there is one.
///
/// Crash-safe replacement protocol (review finding 11): the new seal key and
/// passphrase are written under the NEXT immutable version label first, the
/// ciphertext plus its version are committed in one store write, reopening is
/// verified, and only then are the previous generation's labels retired. Any
/// failure before the commit leaves the previous entry fully readable; a
/// failed verification rolls the store back to the previous entry.
pub(crate) fn store_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: Option<AccountId>,
    key: &SignedSecretKey,
    passphrase: Option<&Zeroizing<String>>,
    origin: KeyOrigin,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    let fingerprint = secret_fingerprint_hex(key);
    let public = key.to_public_key();
    let armored_private = Zeroizing::new(armor_secret_key(key)?);
    let info = OwnKeyInfo {
        fingerprint: fingerprint.clone(),
        account_id,
        user_ids: secret_user_id_strings(key),
        created_at: now,
        backed_up_at: None,
        expires_at: key_expiry(&public),
        armored_public: armor_public_key(&public)?,
        origin,
    };
    commit_sealed_own_key(
        store,
        vault,
        &fingerprint,
        armored_private.as_bytes(),
        passphrase,
        info,
    )
}

/// Commits newly sealed private material under the next seal generation.
/// Shared by first-time storage and by key extension so both follow the same
/// crash-safe order. `passphrase` is the OpenPGP passphrase to store for the
/// new generation (`None` keeps none); extension passes the unchanged
/// passphrase forward under the new label.
pub(crate) fn commit_sealed_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
    armored_private: &[u8],
    passphrase: Option<&Zeroizing<String>>,
    info: OwnKeyInfo,
) -> Result<OwnKeyInfo, AppError> {
    let _guard = OWN_KEY_COMMIT_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let previous = store.own_entry(fingerprint)?;
    let version = store.reserve_generation(
        fingerprint,
        previous.as_ref().map_or(0, |entry| entry.seal_version),
    )?;
    // 1. Write the new generation's secrets under immutable version labels
    //    BEFORE any ciphertext references them.
    let seal_key = random_seal_key()?;
    let sealed_private = certstore::seal(armored_private, &seal_key)?;
    vault
        .put(
            &seal_label(fingerprint, version),
            Zeroizing::new(seal_key.to_vec()),
        )
        .map_err(AppError::from)?;
    if let Some(passphrase) = passphrase
        && let Err(err) = vault.put(
            &passphrase_label(fingerprint, version),
            Zeroizing::new(passphrase.as_bytes().to_vec()),
        )
    {
        let label = seal_label(fingerprint, version);
        if vault.remove(&label).is_err() {
            store.record_retired_vault_label(&label);
        }
        return Err(err.into());
    }
    // 2. Commit ciphertext and version together in one store write.
    let saved = store.put_own(OwnKeyEntry {
        info: info.clone(),
        sealed_private,
        seal_version: version,
    });
    // 3. Verify reopening succeeds before retiring the previous generation.
    if saved.is_err() || unlock_own_key(store, vault, fingerprint).is_none() {
        // A failed SQL transaction leaves the previous generation in place.
        // On a verification failure, restore it before touching vault labels.
        if saved.is_ok() {
            match &previous {
                Some(previous) => store.put_own(previous.clone())?,
                None => store.delete_own(fingerprint)?,
            }
        }
        for label in [
            seal_label(fingerprint, version),
            passphrase_label(fingerprint, version),
        ] {
            if vault.remove(&label).is_err() {
                store.record_retired_vault_label(&label);
            }
        }
        return Err(AppError::Unavailable);
    }
    // 4. Only now retire the previous generation's labels; any failed delete
    //    is persisted for a subsequent sweep rather than orphaned silently.
    if let Some(previous) = &previous {
        for label in [
            seal_label(fingerprint, previous.seal_version),
            passphrase_label(fingerprint, previous.seal_version),
        ] {
            if vault.remove(&label).is_err() {
                store.record_retired_vault_label(&label);
            }
        }
    }
    store.sweep_retired_vault_labels(vault);
    Ok(info)
}

/// The OpenPGP passphrase of an own key generation, when it has one.
pub fn own_key_passphrase(
    vault: &dyn SecretVault,
    fingerprint: &str,
    version: u32,
) -> Option<Zeroizing<String>> {
    let bytes = vault.get(&passphrase_label(fingerprint, version)).ok()??;
    Some(Zeroizing::new(std::str::from_utf8(&bytes).ok()?.to_owned()))
}

/// Unlocks a single own private key by fingerprint. Returns the key and the
/// passphrase that operations need (empty when the key is not locked).
pub fn unlock_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
) -> Option<(SignedSecretKey, Zeroizing<String>)> {
    let entry = store.own_entry(fingerprint).ok()??;
    let seal_key = vault
        .get(&seal_label(fingerprint, entry.seal_version))
        .ok()??;
    let seal_key: &[u8; 32] = seal_key.as_slice().try_into().ok()?;
    let armored = certstore::unseal(&entry.sealed_private, seal_key).ok()?;
    let key = parse_secret_key(&armored).ok()?;
    let passphrase = own_key_passphrase(vault, fingerprint, entry.seal_version)
        .unwrap_or_else(|| Zeroizing::new(String::new()));
    if is_locked(&key) && !verify_passphrase(&key, &passphrase) {
        return None;
    }
    Some((key, passphrase))
}

/// All own private keys with their passphrases — for decryption only.
pub fn unlocked_own_keys(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
) -> Result<Vec<(SignedSecretKey, Zeroizing<String>)>, AppError> {
    let own = store.list_own()?;
    let unlocked = own
        .iter()
        .filter_map(|info| unlock_own_key(store, vault, &info.fingerprint))
        .collect();
    Ok(unlocked)
}

/// Deletes an own key and its vault secrets (current generation and legacy
/// unversioned labels). Vault secrets are deleted BEFORE removing the store
/// entry so a vault failure never permanently orphans the passphrase/seal key;
/// retrying `delete_own_key` still knows the entry's `seal_version`.
pub fn delete_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
) -> Result<(), AppError> {
    let _guard = OWN_KEY_COMMIT_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let version = store
        .own_entry(fingerprint)?
        .map_or(0, |entry| entry.seal_version);
    vault
        .remove(&passphrase_label(fingerprint, version))
        .map_err(AppError::from)?;
    vault
        .remove(&seal_label(fingerprint, version))
        .map_err(AppError::from)?;
    // Also clear legacy unversioned labels if a pre-versioning entry existed.
    if version != 0 {
        vault
            .remove(&passphrase_label(fingerprint, 0))
            .map_err(AppError::from)?;
        vault
            .remove(&seal_label(fingerprint, 0))
            .map_err(AppError::from)?;
    }
    store.delete_own(fingerprint)?;
    store.sweep_retired_vault_labels(vault);
    Ok(())
}
