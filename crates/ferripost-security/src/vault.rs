//! Unified fallible secret vault re-exported from [`ferripost_core::vault`].
//!
//! All crates share ONE fallible [`SecretVault`] trait and [`VaultError`]
//! type (`ferripost-db`'s `KeychainVault` implements it directly for production).

pub use ferripost_core::vault::{MemoryVault, Secret, SecretVault, VaultError};

/// Backwards-compatible alias for [`MemoryVault`] used in tests and fixtures.
pub type MemorySecretVault = MemoryVault;

/// Vault labels an in-memory key store could not remove yet.
#[derive(Default)]
pub(crate) struct RetiredLabels(std::sync::Mutex<Vec<String>>);

impl RetiredLabels {
    pub(crate) fn record(&self, label: &str) {
        let mut labels = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if !labels.iter().any(|known| known == label) {
            labels.push(label.to_owned());
        }
    }

    pub(crate) fn sweep(&self, vault: &dyn SecretVault) {
        let mut labels = self.0.lock().unwrap_or_else(|p| p.into_inner());
        labels.retain(|label| vault.remove(label).is_err());
    }
}

/// Fault-injection vault for crash-safety tests: wraps a [`MemoryVault`] and
/// fails exactly one operation (1-based across get/put/remove), then works
/// normally again.
#[cfg(test)]
pub(crate) struct FailingVault {
    inner: MemoryVault,
    fail_at: std::sync::Mutex<Option<usize>>,
    ops: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FailingVault {
    pub(crate) fn new(inner: MemoryVault) -> Self {
        Self {
            inner,
            fail_at: std::sync::Mutex::new(None),
            ops: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Fail the `n`-th vault operation (1-based) counted from now.
    pub(crate) fn fail_on_next(&self, n: usize) {
        use std::sync::atomic::Ordering;
        self.ops.store(0, Ordering::SeqCst);
        *self.fail_at.lock().unwrap_or_else(|p| p.into_inner()) = Some(n);
    }

    /// Never fail again.
    pub(crate) fn allow_all(&self) {
        *self.fail_at.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn step(&self) -> Result<(), VaultError> {
        use std::sync::atomic::Ordering;
        let op = self.ops.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_at = *self.fail_at.lock().unwrap_or_else(|p| p.into_inner());
        if fail_at == Some(op) {
            return Err(VaultError);
        }
        Ok(())
    }
}

#[cfg(test)]
impl SecretVault for FailingVault {
    fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
        self.step()?;
        self.inner.get(label)
    }

    fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
        self.step()?;
        self.inner.put(label, value)
    }

    fn remove(&self, label: &str) -> Result<(), VaultError> {
        self.step()?;
        self.inner.remove(label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    #[test]
    fn stores_and_removes_secrets() {
        let vault = MemorySecretVault::new();
        assert!(vault.get("k").expect("get").is_none());
        vault
            .put("k", Zeroizing::new(b"secret".to_vec()))
            .expect("put");
        assert_eq!(
            vault.get("k").expect("get").as_deref().map(Vec::as_slice),
            Some(b"secret".as_slice())
        );
        vault.remove("k").expect("remove");
        assert!(vault.get("k").expect("get").is_none());
    }

    #[test]
    fn failing_vault_fails_exactly_one_operation() {
        let vault = FailingVault::new(MemorySecretVault::new());
        vault
            .put("a", Zeroizing::new(b"1".to_vec()))
            .expect("put a");
        vault.fail_on_next(1);
        assert!(vault.get("a").is_err(), "first op fails");
        assert!(
            vault.get("a").expect("second op works again").is_some(),
            "one-shot failure"
        );
    }
}
