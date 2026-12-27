//! Vault re-exports from [`ferripost_core::vault`] plus macOS [`KeychainVault`]
//! and the [`OneEntryVault`] that the app puts in front of it.

mod one_entry;

pub use ferripost_core::vault::{MemoryVault, Secret, SecretVault, VaultError};
pub use one_entry::OneEntryVault;

/// One Keychain entry per label. macOS asks the user about each entry.
#[cfg(target_os = "macos")]
pub struct KeychainVault {
    pub service: String,
}

#[cfg(target_os = "macos")]
impl SecretVault for KeychainVault {
    fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
        match security_framework::passwords::get_generic_password(&self.service, label) {
            Ok(bytes) => Ok(Some(zeroize::Zeroizing::new(bytes))),
            Err(e) if e.code() == -25300 => Ok(None), // errSecItemNotFound
            Err(_) => Err(VaultError),
        }
    }

    fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
        security_framework::passwords::set_generic_password(&self.service, label, &value)
            .map_err(|_| VaultError)
    }

    fn remove(&self, label: &str) -> Result<(), VaultError> {
        match security_framework::passwords::delete_generic_password(&self.service, label) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == -25300 => Ok(()),
            Err(_) => Err(VaultError),
        }
    }
}
