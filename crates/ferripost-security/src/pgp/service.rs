//! Implementation of the crate's small public `PgpService` contract.

use std::sync::Arc;

use ferripost_core::{EmailAddress, PgpFingerprint, ServiceFuture};

use super::keystore::{MemoryPgpKeyStore, PgpKeyStore};

/// Converts an upper/lower-case hex OpenPGP fingerprint to the core type.
pub fn fingerprint_from_hex(value: &str) -> Option<PgpFingerprint> {
    let bytes = hex::decode(value).ok()?;
    match bytes.len() {
        20 => Some(PgpFingerprint::V4(bytes.try_into().ok()?)),
        32 => Some(PgpFingerprint::V6(bytes.try_into().ok()?)),
        _ => None,
    }
}

/// Fingerprints available for an address, de-duplicated and newest store
/// entries first. Both peer keys and the user's own keys are included.
pub fn recipient_fingerprints(store: &dyn PgpKeyStore, address: &str) -> Vec<PgpFingerprint> {
    let lower = address.to_ascii_lowercase();
    let mut fingerprints: Vec<String> = store
        .list_peers()
        .into_iter()
        .filter(|entry| entry.address == lower)
        .map(|entry| entry.fingerprint)
        .collect();
    for info in store.list_own() {
        let owns_address = super::keystore::parse_public_key(info.armored_public.as_bytes())
            .is_ok_and(|key| super::keystore::key_addresses(&key).contains(&lower));
        if owns_address {
            fingerprints.push(info.fingerprint);
        }
    }
    fingerprints.sort();
    fingerprints.dedup();
    fingerprints
        .iter()
        .filter_map(|fingerprint| fingerprint_from_hex(fingerprint))
        .collect()
}

/// Object-safe service wrapper for production stores.
pub struct PgpServiceImpl {
    store: Arc<dyn PgpKeyStore>,
}

impl PgpServiceImpl {
    pub fn new(store: Arc<dyn PgpKeyStore>) -> Self {
        Self { store }
    }
}

impl crate::PgpService for PgpServiceImpl {
    fn recipients(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<PgpFingerprint>> {
        let result = recipient_fingerprints(self.store.as_ref(), address.as_str());
        Box::pin(async move { Ok(result) })
    }
}

impl crate::PgpService for MemoryPgpKeyStore {
    fn recipients(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<PgpFingerprint>> {
        let result = recipient_fingerprints(self, address.as_str());
        Box::pin(async move { Ok(result) })
    }
}
