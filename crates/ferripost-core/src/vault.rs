//! Canonical fallible secret vault contract shared across `ferripost-db`,
//! `ferripost-security`, `ferripost-mail`, `ferripost-ai`, and `ferripost-app`.
//!
//! Every operation is fallible: an unavailable or locked keychain MUST surface
//! as `Err(VaultError)`, never silently as `Ok(None)`.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use thiserror::Error;
use zeroize::Zeroizing;

use crate::AppError;

/// Secret bytes held in zeroizing memory.
pub type Secret = Zeroizing<Vec<u8>>;

/// Failure talking to the underlying secret store (e.g. locked keychain or
/// I/O error). Distinguishes store failure from an absent entry (`Ok(None)`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[error("vault operation failed")]
pub struct VaultError;

impl From<VaultError> for AppError {
    fn from(_: VaultError) -> Self {
        AppError::Unavailable
    }
}

/// Fallible secret store addressed by label (never by value).
pub trait SecretVault: Send + Sync {
    /// Returns the secret stored under `label`, or `Ok(None)` if absent.
    fn get(&self, label: &str) -> Result<Option<Secret>, VaultError>;
    /// Stores `value` under `label`, replacing any previous value.
    fn put(&self, label: &str, value: Secret) -> Result<(), VaultError>;
    /// Removes the secret stored under `label` (idempotent when absent).
    fn remove(&self, label: &str) -> Result<(), VaultError>;
}

/// Ephemeral in-memory vault for tests and fixtures. Never a production
/// fallback when Keychain access fails.
#[derive(Default)]
pub struct MemoryVault(Mutex<HashMap<String, Secret>>);

impl MemoryVault {
    pub fn new() -> Self {
        Self::default()
    }
}

impl fmt::Debug for MemoryVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Labels are not secret; values MUST NEVER appear in diagnostics.
        let labels: Vec<String> = self
            .0
            .lock()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        f.debug_struct("MemoryVault")
            .field("labels", &labels)
            .finish()
    }
}

impl SecretVault for MemoryVault {
    fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
        let map = self.0.lock().map_err(|_| VaultError)?;
        Ok(map.get(label).map(|v| Zeroizing::new(v.to_vec())))
    }

    fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
        let mut map = self.0.lock().map_err(|_| VaultError)?;
        map.insert(label.to_owned(), value);
        Ok(())
    }

    fn remove(&self, label: &str) -> Result<(), VaultError> {
        let mut map = self.0.lock().map_err(|_| VaultError)?;
        map.remove(label);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_vault_crud_and_redacted_debug() {
        let vault = MemoryVault::new();
        assert!(vault.get("k").expect("get").is_none());
        vault
            .put("k", Zeroizing::new(b"SYNTHETIC-SECRET".to_vec()))
            .expect("put");
        assert_eq!(
            vault.get("k").expect("get").as_deref().map(Vec::as_slice),
            Some(b"SYNTHETIC-SECRET".as_slice())
        );
        let debug = format!("{vault:?}");
        assert!(debug.contains("\"k\""));
        assert!(!debug.contains("SYNTHETIC-SECRET"));
        vault.remove("k").expect("remove");
        assert!(vault.get("k").expect("get").is_none());
    }
}
