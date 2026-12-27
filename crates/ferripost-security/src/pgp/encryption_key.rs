use std::time::{Duration, SystemTime};

use pgp::{
    composed::{SignedPublicKey, SignedPublicSubKey},
    crypto::{hash::HashAlgorithm, public_key::PublicKeyAlgorithm},
    packet::{SignatureType, SubpacketData},
    types::{ExpirationDuration, KeyDetails},
};

/// Pick one bound encryption subkey per recipient. An additional classical
/// packet would expose the session key when a hybrid key is available.
///
/// A key that its owner revoked has none, whatever its subkeys say. A
/// revocation that can't be checked, such as one by another key, counts too.
pub(super) fn select(key: &SignedPublicKey, now: SystemTime) -> Option<&SignedPublicSubKey> {
    if !key.details.revocation_signatures.is_empty() {
        return None;
    }
    key.public_subkeys
        .iter()
        .filter(|subkey| usable(key, subkey, now))
        .max_by_key(|subkey| (hybrid(subkey.algorithm()), subkey.created_at()))
}

fn usable(key: &SignedPublicKey, subkey: &SignedPublicSubKey, now: SystemTime) -> bool {
    if !subkey.algorithm().can_encrypt()
        || subkey.verify_bindings(&key.primary_key).is_err()
        || subkey
            .signatures
            .iter()
            .any(|sig| sig.typ() == Some(SignatureType::SubkeyRevocation))
    {
        return false;
    }
    let Some(binding) = subkey
        .signatures
        .iter()
        .filter(|sig| sig.typ() == Some(SignatureType::SubkeyBinding))
        .max_by_key(|sig| sig.created())
    else {
        return false;
    };

    let created: SystemTime = subkey.created_at().into();
    if !active_at(created, binding.key_expiration_time(), now)
        || !binding.created().is_some_and(|created| {
            active_at(created.into(), binding.signature_expiration_time(), now)
        })
    {
        return false;
    }
    let flags = binding.config().and_then(|config| {
        config
            .hashed_subpackets()
            .find_map(|packet| match &packet.data {
                SubpacketData::KeyFlags(flags) => Some(flags),
                _ => None,
            })
    });
    flags.is_none_or(|flags| flags.encrypt_comms() || flags.encrypt_storage())
        && (!hybrid(subkey.algorithm())
            || !matches!(
                binding.hash_alg(),
                Some(HashAlgorithm::Md5 | HashAlgorithm::Sha1 | HashAlgorithm::Ripemd160)
            ))
}

fn active_at(created: SystemTime, expiry: Option<ExpirationDuration>, now: SystemTime) -> bool {
    match expiry {
        Some(ExpirationDuration::Expiring { duration }) => {
            now < created + Duration::from_secs(u64::from(duration.get()))
        }
        _ => true,
    }
}

fn hybrid(algorithm: PublicKeyAlgorithm) -> bool {
    matches!(
        algorithm,
        PublicKeyAlgorithm::MlKem768X25519 | PublicKeyAlgorithm::MlKem1024X448
    )
}
