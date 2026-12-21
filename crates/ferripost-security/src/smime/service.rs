//! Implementation of the crate's public `SmimeService` contract.

use std::sync::Arc;

use ferripost_core::{EmailAddress, ServiceFuture, Sha256Fingerprint};

use super::certstore::{CertStore, MemoryCertStore};

/// Converts a SHA-256 certificate fingerprint from hex to the core type.
pub fn certificate_fingerprint_from_hex(value: &str) -> Option<Sha256Fingerprint> {
    let bytes = hex::decode(value).ok()?;
    Some(Sha256Fingerprint(bytes.try_into().ok()?))
}

/// Certificate fingerprints known for an address (peer and own certificates).
pub fn certificate_fingerprints(store: &dyn CertStore, address: &str) -> Vec<Sha256Fingerprint> {
    let lower = address.to_ascii_lowercase();
    let mut fingerprints: Vec<String> = store
        .list_peers()
        .into_iter()
        .filter(|entry| entry.address == lower)
        .map(|entry| entry.fingerprint)
        .collect();
    fingerprints.extend(
        store
            .list_own()
            .into_iter()
            .filter(|info| info.addresses.contains(&lower))
            .map(|info| info.fingerprint),
    );
    fingerprints.sort();
    fingerprints.dedup();
    fingerprints
        .iter()
        .filter_map(|fingerprint| certificate_fingerprint_from_hex(fingerprint))
        .collect()
}

/// Object-safe service wrapper for production certificate stores.
pub struct SmimeServiceImpl {
    store: Arc<dyn CertStore>,
}

impl SmimeServiceImpl {
    pub fn new(store: Arc<dyn CertStore>) -> Self {
        Self { store }
    }
}

impl crate::SmimeService for SmimeServiceImpl {
    fn certificates(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<Sha256Fingerprint>> {
        let result = certificate_fingerprints(self.store.as_ref(), address.as_str());
        Box::pin(async move { Ok(result) })
    }
}

impl crate::SmimeService for MemoryCertStore {
    fn certificates(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<Sha256Fingerprint>> {
        let result = certificate_fingerprints(self, address.as_str());
        Box::pin(async move { Ok(result) })
    }
}
