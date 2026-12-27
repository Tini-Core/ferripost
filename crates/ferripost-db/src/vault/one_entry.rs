//! All secrets in one entry of the store behind it.
//!
//! macOS asks for the password of the Mac once per Keychain entry whenever the
//! app was signed anew, and without a certificate from Apple every build is.
//! With one entry that is read once per start, it asks once.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use zeroize::Zeroizing;

use super::{Secret, SecretVault, VaultError};

/// The label of the entry that holds all secrets.
const SHARED_LABEL: &str = "ferripost-secrets";

/// `None` marks a removed secret whose own entry macOS would not delete.
type Secrets = BTreeMap<String, Option<Secret>>;

/// A vault that keeps its secrets together in one entry of another vault.
///
/// Secrets that still have an entry of their own, as in version 0.1.0, move over
/// when they are read. Their entry goes away only after the shared one is saved.
pub struct OneEntryVault {
    store: Arc<dyn SecretVault>,
    /// Labels that keep an entry of their own beside the shared one.
    doubled: &'static [&'static str],
    /// The shared entry as last read or saved. A failed read is not remembered.
    secrets: Mutex<Option<Secrets>>,
}

impl OneEntryVault {
    pub fn new(store: Arc<dyn SecretVault>, doubled: &'static [&'static str]) -> Self {
        Self {
            store,
            doubled,
            secrets: Mutex::new(None),
        }
    }

    fn read_shared(&self) -> Result<Secrets, VaultError> {
        let Some(bytes) = self.store.get(SHARED_LABEL)? else {
            return Ok(Secrets::new());
        };
        // An unreadable entry is a failure. Starting empty would overwrite it.
        let stored: BTreeMap<String, Option<Vec<u8>>> =
            serde_json::from_slice(&bytes).map_err(|_| VaultError)?;
        Ok(stored
            .into_iter()
            .map(|(label, value)| (label, value.map(Zeroizing::new)))
            .collect())
    }

    /// Changes the shared entry. It is read again first, because a second copy of
    /// the app may have saved a secret that this one doesn't know.
    fn change(
        &self,
        cached: &mut Option<Secrets>,
        change: impl FnOnce(&mut Secrets),
    ) -> Result<(), VaultError> {
        let mut secrets = self.read_shared()?;
        change(&mut secrets);
        let plain: BTreeMap<&str, Option<&[u8]>> = secrets
            .iter()
            .map(|(label, value)| (label.as_str(), value.as_ref().map(|value| value.as_slice())))
            .collect();
        let bytes = Zeroizing::new(serde_json::to_vec(&plain).map_err(|_| VaultError)?);
        self.store.put(SHARED_LABEL, bytes)?;
        *cached = Some(secrets);
        Ok(())
    }

    /// Drops the entry of its own that a label may still have. The shared entry
    /// has the current value and wins, so a failure is harmless here.
    fn drop_own_entry(&self, label: &str) {
        if !self.doubled.contains(&label) {
            let _ = self.store.remove(label);
        }
    }
}

impl SecretVault for OneEntryVault {
    fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
        // Held while macOS asks, so that several readers cause one question.
        let mut cached = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        let secrets = match cached.as_ref() {
            Some(secrets) => secrets,
            None => cached.insert(self.read_shared()?),
        };
        if let Some(secret) = secrets.get(label) {
            return Ok(secret.clone());
        }
        let Some(own) = self.store.get(label)? else {
            return Ok(None);
        };
        let moved = self.change(&mut cached, |secrets| {
            secrets.insert(label.to_owned(), Some(own.clone()));
        });
        // If it could not move, it stays where it is and moves next time.
        if moved.is_ok() {
            self.drop_own_entry(label);
        }
        Ok(Some(own))
    }

    fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
        let mut cached = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        if self.doubled.contains(&label) {
            self.store.put(label, value.clone())?;
        }
        self.change(&mut cached, |secrets| {
            secrets.insert(label.to_owned(), Some(value));
        })?;
        self.drop_own_entry(label);
        Ok(())
    }

    fn remove(&self, label: &str) -> Result<(), VaultError> {
        let mut cached = self.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        // An entry saved by another build may refuse to go. Then the secret is
        // marked as removed, or it would move back in on the next read.
        let own = self.store.remove(label);
        if own.is_err() || self.read_shared()?.contains_key(label) {
            self.change(&mut cached, |secrets| match own {
                Ok(()) => drop(secrets.remove(label)),
                Err(_) => drop(secrets.insert(label.to_owned(), None)),
            })?;
        }
        own
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::MemoryVault;
    use super::*;

    const KEY: &str = "database-key";

    /// Counts what macOS would ask about, and fails on demand.
    #[derive(Default)]
    struct Store {
        inner: MemoryVault,
        found: AtomicUsize,
        refuse_get: Mutex<bool>,
        refuse_put: Mutex<bool>,
        refuse_remove: Mutex<bool>,
    }

    impl Store {
        fn with(entries: &[(&str, &str)]) -> Arc<Self> {
            let store = Self::default();
            for (label, value) in entries {
                store.inner.put(label, secret(value)).expect("put");
            }
            Arc::new(store)
        }

        fn has(&self, label: &str) -> bool {
            self.inner.get(label).expect("get").is_some()
        }
    }

    impl SecretVault for Store {
        fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
            if *self.refuse_get.lock().expect("lock") {
                return Err(VaultError);
            }
            let value = self.inner.get(label)?;
            if value.is_some() {
                self.found.fetch_add(1, Ordering::SeqCst);
            }
            Ok(value)
        }

        fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
            if *self.refuse_put.lock().expect("lock") {
                return Err(VaultError);
            }
            self.inner.put(label, value)
        }

        fn remove(&self, label: &str) -> Result<(), VaultError> {
            if *self.refuse_remove.lock().expect("lock") && self.has(label) {
                return Err(VaultError);
            }
            self.inner.remove(label)
        }
    }

    fn secret(value: &str) -> Secret {
        Zeroizing::new(value.as_bytes().to_vec())
    }

    fn start(store: &Arc<Store>) -> OneEntryVault {
        OneEntryVault::new(store.clone(), &[KEY])
    }

    fn read(vault: &OneEntryVault, label: &str) -> Option<String> {
        let value = vault.get(label).expect("get")?;
        Some(String::from_utf8(value.to_vec()).expect("text"))
    }

    #[test]
    fn entries_of_an_earlier_version_move_and_later_starts_read_one_entry() {
        let store = Store::with(&[(KEY, "k"), ("mail", "a"), ("calendar", "b")]);
        let first = start(&store);
        for (label, value) in [(KEY, "k"), ("mail", "a"), ("calendar", "b")] {
            assert_eq!(read(&first, label).as_deref(), Some(value));
        }
        assert!(!store.has("mail") && !store.has("calendar"));
        assert!(store.has(KEY), "the database key keeps its own entry");

        store.found.store(0, Ordering::SeqCst);
        let next = start(&store);
        for _ in 0..3 {
            for (label, value) in [(KEY, "k"), ("mail", "a"), ("calendar", "b")] {
                assert_eq!(read(&next, label).as_deref(), Some(value));
            }
            assert_eq!(read(&next, "unknown"), None);
        }
        assert_eq!(store.found.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_secret_that_cannot_move_is_still_read_and_not_lost() {
        let store = Store::with(&[("mail", "a")]);
        *store.refuse_put.lock().expect("lock") = true;
        assert_eq!(read(&start(&store), "mail").as_deref(), Some("a"));
        assert!(store.has("mail"));

        *store.refuse_put.lock().expect("lock") = false;
        assert_eq!(read(&start(&store), "mail").as_deref(), Some("a"));
        assert!(!store.has("mail"));
        assert_eq!(read(&start(&store), "mail").as_deref(), Some("a"));
    }

    #[test]
    fn a_refused_or_unreadable_entry_is_a_failure_and_stays_as_it_is() {
        let store = Store::with(&[(SHARED_LABEL, "not json")]);
        let vault = start(&store);
        assert!(vault.get("mail").is_err());
        assert!(vault.put("mail", secret("a")).is_err());
        assert!(vault.remove("mail").is_err());
        let kept = store.inner.get(SHARED_LABEL).expect("get").expect("kept");
        assert_eq!(kept.as_slice(), b"not json");

        let store = Store::with(&[]);
        let vault = start(&store);
        *store.refuse_get.lock().expect("lock") = true;
        assert!(vault.get("mail").is_err(), "refused is not absent");
        *store.refuse_get.lock().expect("lock") = false;
        assert_eq!(read(&vault, "mail"), None, "a refusal is not remembered");
    }

    #[test]
    fn a_failed_save_changes_nothing() {
        let store = Store::with(&[]);
        let vault = start(&store);
        vault.put("mail", secret("old")).expect("put");
        *store.refuse_put.lock().expect("lock") = true;
        assert!(vault.put("mail", secret("new")).is_err());
        assert!(vault.remove("mail").is_err());
        assert_eq!(read(&vault, "mail").as_deref(), Some("old"));
        assert_eq!(read(&start(&store), "mail").as_deref(), Some("old"));
    }

    #[test]
    fn a_new_value_wins_over_an_old_entry_and_removed_stays_removed() {
        let store = Store::with(&[("mail", "old"), ("calendar", "b")]);
        let vault = start(&store);
        vault.put("mail", secret("new")).expect("put");
        assert!(!store.has("mail"));
        vault.remove("calendar").expect("remove an unmoved entry");
        vault.put(KEY, secret("k")).expect("put");
        assert!(store.has(KEY));
        for vault in [&vault, &start(&store)] {
            assert_eq!(read(vault, "mail").as_deref(), Some("new"));
            assert_eq!(read(vault, "calendar"), None);
        }
        vault.remove(KEY).expect("remove");
        vault.remove(KEY).expect("remove twice");
        assert!(!store.has(KEY));
        assert_eq!(read(&start(&store), KEY), None);
    }

    #[test]
    fn an_old_entry_that_cannot_be_deleted_never_comes_back() {
        let store = Store::with(&[("mail", "old"), ("calendar", "b")]);
        *store.refuse_remove.lock().expect("lock") = true;
        let vault = start(&store);
        assert_eq!(read(&vault, "mail").as_deref(), Some("old"));
        vault.put("mail", secret("new")).expect("put");
        assert_eq!(read(&start(&store), "mail").as_deref(), Some("new"));

        for label in ["mail", "calendar"] {
            assert!(vault.remove(label).is_err(), "the caller tries again later");
            assert_eq!(read(&vault, label), None);
            assert_eq!(read(&start(&store), label), None);
        }
        vault.put("calendar", secret("c")).expect("put");
        assert_eq!(read(&start(&store), "calendar").as_deref(), Some("c"));

        *store.refuse_remove.lock().expect("lock") = false;
        vault.remove("mail").expect("remove");
        assert!(!store.has("mail"));
        assert_eq!(read(&start(&store), "mail"), None);
    }

    #[test]
    fn a_lost_shared_entry_leaves_the_database_key() {
        let store = Store::with(&[]);
        start(&store).put(KEY, secret("k")).expect("put");
        store.inner.remove(SHARED_LABEL).expect("remove");
        assert_eq!(read(&start(&store), KEY).as_deref(), Some("k"));
    }

    #[test]
    fn two_copies_of_the_app_keep_each_others_secrets() {
        let store = Store::with(&[]);
        let (one, two) = (start(&store), start(&store));
        assert_eq!(read(&one, "mail"), None);
        assert_eq!(read(&two, "mail"), None);
        one.put("mail", secret("a")).expect("put");
        two.put("calendar", secret("b")).expect("put");
        let next = start(&store);
        assert_eq!(read(&next, "mail").as_deref(), Some("a"));
        assert_eq!(read(&next, "calendar").as_deref(), Some("b"));
    }
}
