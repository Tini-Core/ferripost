//! Recovery-code backup and restore for own OpenPGP keys.

use std::{
    num::NonZeroU32,
    time::{Duration, SystemTime},
};

use ferripost_core::{AccountId, AppError};
use pgp::{
    composed::{KeyType, Message, MessageBuilder, SignedSecretKey, SignedSecretSubKey},
    crypto::sym::SymmetricKeyAlgorithm,
    packet::{self, KeyFlags, PubKeyInner, Subpacket, SubpacketData},
    ser::Serialize,
    types::{ExpirationDuration, KeyDetails, Password, StringToKey, Tag, Timestamp},
};
use zeroize::Zeroizing;

use super::{
    KeyOrigin, OwnKeyInfo, PgpKeyStore, armor_public_key, armor_secret_key, commit_sealed_own_key,
    has_post_quantum_subkey, invalid_key_error, is_locked, key_expiry, parse_secret_key,
    random_passphrase, relock_key, store_own_key, unlock_own_key, verify_passphrase,
};
use crate::vault::SecretVault;

/// Backup: the private key packets and their OpenPGP passphrase inside a
/// standard OpenPGP passphrase-encrypted message, protected by a fresh
/// recovery code (Autocrypt setup-code style: 9 groups of 4 digits = 36
/// digits). The inner passphrase lets restore open the original packets
/// before they are re-locked with a fresh vault passphrase; the recovery code
/// protects both secrets.
pub fn export_own_key_backup(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
    now: SystemTime,
) -> Result<(String, Zeroizing<String>), AppError> {
    let (key, passphrase) =
        unlock_own_key(store, vault, fingerprint).ok_or(AppError::InvalidInput)?;
    let mut packets = Zeroizing::new(Vec::new());
    key.to_writer(&mut *packets)
        .map_err(|_| AppError::InvalidInput)?;

    // Length-prefixed passphrase followed by the binary key packets. This
    // keeps arbitrary passphrases and packet bytes unambiguous on restore.
    let passphrase_bytes = if is_locked(&key) {
        passphrase.as_bytes()
    } else {
        &[]
    };
    let passphrase_len =
        u32::try_from(passphrase_bytes.len()).map_err(|_| AppError::InvalidInput)?;
    let mut plain = Zeroizing::new(Vec::with_capacity(
        4 + passphrase_bytes.len() + packets.len(),
    ));
    plain.extend_from_slice(&passphrase_len.to_be_bytes());
    plain.extend_from_slice(passphrase_bytes);
    plain.extend_from_slice(packets.as_slice());

    let mut digits = String::with_capacity(36);
    let mut random = [0u8; 36];
    getrandom::getrandom(&mut random).map_err(|_| AppError::Unavailable)?;
    for byte in random.iter() {
        digits.push(char::from(b'0' + byte % 10));
    }
    let recovery_code = digits
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or("0000"))
        .collect::<Vec<_>>()
        .join("-");
    let recovery = Zeroizing::new(recovery_code);

    // rPGP's byte-source API takes an owned buffer; the source buffer above
    // remains zeroized while the builder encrypts its owned copy.
    let mut builder = MessageBuilder::from_bytes("", plain.to_vec())
        .seipd_v1(rand08::thread_rng(), SymmetricKeyAlgorithm::AES256);
    let s2k = StringToKey::new_default(&mut rand08::thread_rng());
    builder
        .encrypt_with_password(s2k, &Password::from(recovery.as_str()))
        .map_err(|_| AppError::Unavailable)?;
    let armored = builder
        .to_armored_string(rand08::thread_rng(), Default::default())
        .map_err(|_| AppError::Unavailable)?;

    let _guard = super::own::OWN_KEY_COMMIT_LOCK
        .lock()
        .map_err(|_| AppError::Unavailable)?;
    if let Some(mut entry) = store.own_entry(fingerprint)? {
        entry.info.backed_up_at = Some(now);
        store.put_own(entry)?;
    }
    Ok((armored, recovery))
}

/// Restores a backup produced by [`export_own_key_backup`]: decrypts the
/// message with the recovery code, then re-locks every packet with a fresh
/// passphrase and stores it under fresh vault seal material.
pub fn import_own_key_backup(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: Option<AccountId>,
    armored: &str,
    recovery_code: &str,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    let (message, _) = Message::from_armor(armored.as_bytes()).map_err(|_| invalid_key_error())?;
    let mut decrypted = message
        .decrypt_with_password(&Password::from(recovery_code))
        .map_err(|_| {
            AppError::User(ferripost_core::UserFacingError {
                de: "Der Wiederherstellungscode passt nicht".to_owned(),
                en: "The recovery code does not match".to_owned(),
            })
        })?;
    if decrypted.is_compressed() {
        decrypted = decrypted.decompress().map_err(|_| invalid_key_error())?;
    }
    let plain = Zeroizing::new(decrypted.as_data_vec().map_err(|_| invalid_key_error())?);
    if plain.len() < 4 {
        return Err(invalid_key_error());
    }
    let length_bytes: [u8; 4] = plain[..4].try_into().map_err(|_| invalid_key_error())?;
    let passphrase_len =
        usize::try_from(u32::from_be_bytes(length_bytes)).map_err(|_| invalid_key_error())?;
    let packets_start = 4usize
        .checked_add(passphrase_len)
        .ok_or_else(invalid_key_error)?;
    if packets_start > plain.len() {
        return Err(invalid_key_error());
    }
    let passphrase =
        std::str::from_utf8(&plain[4..packets_start]).map_err(|_| invalid_key_error())?;
    let key = parse_secret_key(&plain[packets_start..])?;
    let passphrase = Zeroizing::new(passphrase.to_owned());
    if is_locked(&key) && (passphrase.is_empty() || !verify_passphrase(&key, &passphrase)) {
        return Err(invalid_key_error());
    }
    let old_passphrase = is_locked(&key).then_some(passphrase.as_str());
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

/// Extends an own key's expiry by one year from the later of now and its
/// current expiry. The key identity and passphrase stay unchanged.
pub fn extend_own_key(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
) -> Result<OwnKeyInfo, AppError> {
    extend_own_key_with_duration(
        store,
        vault,
        fingerprint,
        Duration::from_secs(365 * 24 * 60 * 60),
        SystemTime::now(),
    )
}

/// Re-certifies an own key with a new expiration duration. Third-party
/// certifications are preserved; only self-certifications are replaced.
///
/// The re-certified private material is committed through the same
/// crash-safe versioned seal protocol as first-time storage, and the public
/// armor is recomputed from the updated key so it reflects the new expiry
/// instead of inheriting the stale armor (review finding 11).
pub fn extend_own_key_with_duration(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
    extension: Duration,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    if extension.is_zero() {
        return Err(AppError::InvalidInput);
    }
    let previous = store
        .own_entry(fingerprint)?
        .ok_or(AppError::InvalidInput)?;
    let (key, passphrase) =
        unlock_own_key(store, vault, fingerprint).ok_or(AppError::InvalidInput)?;
    let updated = recertify_with_expiry(&key, &passphrase, extension, now)?;
    let armored = Zeroizing::new(armor_secret_key(&updated)?);
    let public = updated.to_public_key();
    let info = OwnKeyInfo {
        expires_at: key_expiry(&public),
        armored_public: armor_public_key(&public)?,
        ..previous.info.clone()
    };
    // The passphrase is unchanged; it is carried forward under the new
    // generation's immutable label by the commit protocol.
    commit_sealed_own_key(
        store,
        vault,
        fingerprint,
        armored.as_bytes(),
        Some(&passphrase),
        info,
    )
}

/// Adds a post-quantum encryption subkey (ML-KEM-768 with X25519). The key
/// keeps its fingerprint and its other subkeys, for senders without RFC 9980.
/// An older backup lacks the new part, so the key counts as not backed up.
pub fn add_post_quantum_subkey(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    fingerprint: &str,
    now: SystemTime,
) -> Result<OwnKeyInfo, AppError> {
    let previous = store
        .own_entry(fingerprint)?
        .ok_or(AppError::InvalidInput)?;
    if has_post_quantum_subkey(&previous.info.armored_public) {
        return Ok(previous.info);
    }
    let (mut key, passphrase) =
        unlock_own_key(store, vault, fingerprint).ok_or(AppError::InvalidInput)?;
    let failed = |_: pgp::errors::Error| AppError::Unavailable;
    let mut rng = rand08::thread_rng();
    let password = Password::from(passphrase.as_str());
    let algorithm = KeyType::MlKem768X25519;
    let (public, secret) = algorithm.generate(&mut rng).map_err(failed)?;
    let created = Timestamp::try_from(now).map_err(|_| AppError::InvalidInput)?;
    let inner = PubKeyInner::new(
        key.primary_key.version(),
        algorithm.to_alg(),
        created,
        None,
        public,
    )
    .map_err(failed)?;
    let public = packet::PublicSubkey::from_inner(inner).map_err(failed)?;
    let mut subkey = packet::SecretSubkey::new(public, secret).map_err(failed)?;
    let mut flags = KeyFlags::default();
    flags.set_encrypt_comms(true);
    flags.set_encrypt_storage(true);
    let binding = subkey
        .sign(
            &mut rng,
            &key.primary_key,
            key.primary_key.public_key(),
            &password,
            flags,
            None,
        )
        .map_err(failed)?;
    subkey.set_password(&mut rng, &password).map_err(failed)?;
    key.secret_subkeys
        .push(SignedSecretSubKey::new(subkey, vec![binding]));
    let armored = Zeroizing::new(armor_secret_key(&key)?);
    let info = OwnKeyInfo {
        armored_public: armor_public_key(&key.to_public_key())?,
        backed_up_at: None,
        ..previous.info
    };
    commit_sealed_own_key(
        store,
        vault,
        fingerprint,
        armored.as_bytes(),
        Some(&passphrase),
        info,
    )
}

fn recertify_with_expiry(
    key: &SignedSecretKey,
    passphrase: &Zeroizing<String>,
    extension: Duration,
    now: SystemTime,
) -> Result<SignedSecretKey, AppError> {
    let public = key.to_public_key();
    let created: SystemTime = key.primary_key.created_at().into();
    let current_expiry = key_expiry(&public);
    let base = current_expiry.map_or(now, |expiry| if expiry > now { expiry } else { now });
    let new_expiry = base.checked_add(extension).ok_or(AppError::InvalidInput)?;
    let seconds = new_expiry
        .duration_since(created)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let seconds = u32::try_from(seconds).map_err(|_| AppError::InvalidInput)?;
    let duration = NonZeroU32::new(seconds).ok_or(AppError::InvalidInput)?;

    let mut updated = key.clone();
    let public_primary = updated.primary_key.public_key();
    let signing_primary = updated.primary_key.clone();
    let password = Password::from(passphrase.as_str());
    let mut replaced = false;
    for user in &mut updated.details.users {
        let mut signatures = Vec::with_capacity(user.signatures.len());
        for old in &user.signatures {
            // A third-party certification cannot be re-issued by this key.
            if old
                .verify_certification(&public_primary, Tag::UserId, &user.id)
                .is_err()
            {
                signatures.push(old.clone());
                continue;
            }
            let Some(mut config) = old.config().cloned() else {
                return Err(AppError::InvalidInput);
            };
            config
                .hashed_subpackets
                .retain(|packet| !matches!(&packet.data, SubpacketData::KeyExpirationTime(_)));
            let expiration = Subpacket::regular(SubpacketData::KeyExpirationTime(
                ExpirationDuration::Expiring { duration },
            ))
            .map_err(|_| AppError::InvalidInput)?;
            config.hashed_subpackets.push(expiration);
            let signature = config
                .sign_certification(
                    &signing_primary,
                    &public_primary,
                    &password,
                    Tag::UserId,
                    &user.id,
                )
                .map_err(|_| AppError::Unavailable)?;
            signatures.push(signature);
            replaced = true;
        }
        user.signatures = signatures;
    }
    if !replaced {
        return Err(AppError::InvalidInput);
    }
    updated
        .verify_bindings()
        .map_err(|_| AppError::InvalidInput)?;
    Ok(updated)
}
