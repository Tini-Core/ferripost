//! Canonical hybrid post-quantum TLS provider setup (`aws_lc_rs` +
//! `X25519MLKEM768`).
//!
//! Every crate that opens TLS connections (`ferripost-mail`, `ferripost-dav`,
//! `ferripost-ai`, `ferripost-security`, `ferripost-app`) calls
//! [`ensure_hybrid_tls_provider`] at client construction time. If another
//! component already installed a process-default [`rustls::crypto::CryptoProvider`],
//! we verify that it actually supports [`rustls::NamedGroup::X25519MLKEM768`]
//! instead of silently accepting a classical-only (`ring`) fallback.

use std::sync::{Arc, Once};

use rustls::NamedGroup;
use rustls::crypto::CryptoProvider;

use crate::AppError;

/// Returns a fresh `aws_lc_rs` [`CryptoProvider`] offering `X25519MLKEM768`
/// first in its key-exchange group list.
pub fn hybrid_crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Installs the `aws_lc_rs` default crypto provider process-wide (idempotent)
/// and verifies that the active default provider prefers `X25519MLKEM768`.
///
/// Returns [`AppError::PolicyDenied`] if a pre-installed default provider does
/// not support hybrid post-quantum key exchange (e.g. a classical-only `ring`
/// provider installed earlier in the process).
pub fn ensure_hybrid_tls_provider() -> Result<(), AppError> {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = CryptoProvider::install_default(rustls::crypto::aws_lc_rs::default_provider());
    });
    let Some(active) = CryptoProvider::get_default() else {
        return Err(AppError::Unavailable);
    };
    if active.kx_groups.first().map(|g| g.name()) != Some(NamedGroup::X25519MLKEM768) {
        return Err(AppError::PolicyDenied);
    }
    Ok(())
}

/// Idempotent best-effort startup installer (for `main()`). Prefer
/// [`ensure_hybrid_tls_provider`] inside fallible client constructors.
pub fn install_hybrid_tls_provider() {
    let _ = ensure_hybrid_tls_provider();
}

/// Key-exchange groups of the active default provider (for diagnostics/tests).
pub fn default_provider_kx_groups() -> Vec<&'static dyn rustls::crypto::SupportedKxGroup> {
    install_hybrid_tls_provider();
    CryptoProvider::get_default()
        .map(|p| p.kx_groups.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_provider_offers_x25519mlkem768_first() {
        ensure_hybrid_tls_provider().expect("hybrid provider");
        let groups = default_provider_kx_groups();
        assert!(!groups.is_empty());
        assert_eq!(groups[0].name(), NamedGroup::X25519MLKEM768);
    }
}
