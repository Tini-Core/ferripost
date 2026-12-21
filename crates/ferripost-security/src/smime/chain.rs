//! S/MIME path validation using the platform trust engine.

use std::time::SystemTime;

use ferripost_core::AppError;

use super::x509;

/// A source of trust anchor certificates (DER encoded).
pub trait TrustRoots: Send + Sync {
    /// Explicit DER anchors, or `None` to use the platform trust store.
    fn anchor_certificates(&self) -> Option<&[Vec<u8>]>;
}

/// A fixed set of anchors, from PEM or DER. Used by tests and by embedders
/// that ship their own root bundle.
#[derive(Clone, Debug, Default)]
pub struct StaticTrustRoots {
    anchors: Vec<Vec<u8>>,
}

impl StaticTrustRoots {
    /// Builds anchors from PEM-encoded certificates.
    pub fn from_pem(pems: &[&str]) -> Result<Self, AppError> {
        let mut anchors = Vec::with_capacity(pems.len());
        for pem in pems {
            anchors.push(x509::parse_pem_certificate(pem)?);
        }
        Ok(Self { anchors })
    }

    /// Builds anchors from DER-encoded certificates.
    pub fn from_der(ders: Vec<Vec<u8>>) -> Self {
        Self { anchors: ders }
    }
}

impl TrustRoots for StaticTrustRoots {
    fn anchor_certificates(&self) -> Option<&[Vec<u8>]> {
        Some(&self.anchors)
    }
}

/// The system trust store used by macOS Security.framework.
#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsTrustRoots;

impl TrustRoots for MacOsTrustRoots {
    fn anchor_certificates(&self) -> Option<&[Vec<u8>]> {
        None
    }
}

/// Validates an S/MIME signer chain and returns it in leaf-to-root order.
/// Network retrieval is disabled for message-triggered evaluation.
#[cfg(target_os = "macos")]
pub fn verify_chain(
    leaf_der: &[u8],
    intermediates: &[Vec<u8>],
    roots: &dyn TrustRoots,
    now: SystemTime,
) -> Result<Vec<Vec<u8>>, AppError> {
    use core_foundation::date::CFDate;
    use security_framework::{
        certificate::SecCertificate,
        policy::{RevocationPolicy, SecPolicy},
        trust::SecTrust,
    };

    let leaf = x509::parse_certificate(leaf_der)?;
    if !x509::is_end_entity(&leaf) || !x509::certificate_allows(&leaf, x509::CertUse::Sign) {
        return Err(AppError::PolicyDenied);
    }

    let certificates = std::iter::once(leaf_der)
        .chain(intermediates.iter().map(Vec::as_slice))
        .map(SecCertificate::from_der)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AppError::InvalidInput)?;
    let revocation = SecPolicy::create_revocation(
        RevocationPolicy::USE_ANY_METHOD_AVAILABLE | RevocationPolicy::NETWORK_ACCESS_DISABLED,
    )
    .map_err(|_| AppError::PolicyDenied)?;
    let policies = [SecPolicy::create_x509(), revocation];
    let mut trust = SecTrust::create_with_certificates(&certificates, &policies)
        .map_err(|_| AppError::PolicyDenied)?;
    trust
        .set_network_fetch_allowed(false)
        .map_err(|_| AppError::PolicyDenied)?;
    if let Some(anchors) = roots.anchor_certificates() {
        if anchors.is_empty() {
            return Err(AppError::PolicyDenied);
        }
        let anchors = anchors
            .iter()
            .map(|der| SecCertificate::from_der(der))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| AppError::InvalidInput)?;
        trust
            .set_anchor_certificates(&anchors)
            .map_err(|_| AppError::PolicyDenied)?;
        trust
            .set_trust_anchor_certificates_only(true)
            .map_err(|_| AppError::PolicyDenied)?;
    }

    // Core Foundation dates use seconds relative to 2001-01-01 UTC.
    let epoch = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(978_307_200);
    let absolute_time = match now.duration_since(epoch) {
        Ok(elapsed) => elapsed.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    };
    trust
        .set_trust_verify_date(&CFDate::new(absolute_time))
        .map_err(|_| AppError::PolicyDenied)?;
    trust
        .evaluate_with_error()
        .map_err(|_| AppError::PolicyDenied)?;
    Ok(trust.chain().iter().map(SecCertificate::to_der).collect())
}

/// Fail closed where the native trust engine is unavailable.
#[cfg(not(target_os = "macos"))]
pub fn verify_chain(
    _leaf_der: &[u8],
    _intermediates: &[Vec<u8>],
    _roots: &dyn TrustRoots,
    _now: SystemTime,
) -> Result<Vec<Vec<u8>>, AppError> {
    Err(AppError::PolicyDenied)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose,
        GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints, SanType, date_time_ymd,
    };

    /// A fixed time inside the fixture validity window (2026-12-08 .. 2126).
    fn fixture_now() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_797_000_000)
    }

    #[test]
    fn rejects_untrusted_self_signed_leaf() {
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        // The CA itself as leaf: a CA is not an end entity.
        let ca_der = x509::parse_pem_certificate(FIXTURES.ca_pem.as_str()).expect("ca der");
        assert!(verify_chain(&ca_der, &[], &roots, fixture_now()).is_err());
    }

    #[test]
    fn empty_roots_reject_everything() {
        let roots = StaticTrustRoots::default();
        let ca_der = x509::parse_pem_certificate(FIXTURES.ca_pem.as_str()).expect("ca der");
        assert!(verify_chain(&ca_der, &[], &roots, fixture_now()).is_err());
    }

    fn ca_params(name: &str) -> CertificateParams {
        let mut params = CertificateParams::default();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        params
    }

    fn leaf_params(mailbox: &str, usage: ExtendedKeyUsagePurpose) -> CertificateParams {
        let mut params = CertificateParams::default();
        params.not_before = date_time_ymd(2026, 12, 1);
        params.not_after = date_time_ymd(2027, 12, 1);
        params.subject_alt_names = vec![SanType::Rfc822Name(mailbox.try_into().expect("IA5"))];
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![usage];
        params
    }

    #[test]
    fn native_policy_enforces_chain_constraints_validity_and_purpose() {
        let root =
            CertifiedIssuer::self_signed(ca_params("Root"), KeyPair::generate().expect("key"))
                .expect("root certificate");
        let mut params = ca_params("Intermediate");
        params.name_constraints = Some(NameConstraints {
            permitted_subtrees: vec![GeneralSubtree::Rfc822Name("example.test".to_owned())],
            excluded_subtrees: Vec::new(),
        });
        let issuer = CertifiedIssuer::signed_by(params, KeyPair::generate().expect("key"), &root)
            .expect("intermediate certificate");
        let roots = StaticTrustRoots::from_der(vec![root.der().to_vec()]);
        let intermediates = vec![issuer.der().to_vec()];
        let make_leaf = |mailbox, usage| {
            leaf_params(mailbox, usage)
                .signed_by(&KeyPair::generate().expect("key"), &issuer)
                .expect("leaf certificate")
        };
        let leaf = make_leaf(
            "user@example.test",
            ExtendedKeyUsagePurpose::EmailProtection,
        );
        let verified =
            verify_chain(leaf.der(), &intermediates, &roots, fixture_now()).expect("trusted path");
        assert_eq!(
            verified,
            vec![
                leaf.der().to_vec(),
                issuer.der().to_vec(),
                root.der().to_vec()
            ]
        );

        let other_mailbox = make_leaf(
            "user@elsewhere.test",
            ExtendedKeyUsagePurpose::EmailProtection,
        );
        assert!(verify_chain(other_mailbox.der(), &intermediates, &roots, fixture_now()).is_err());
        let wrong_eku = make_leaf("user@example.test", ExtendedKeyUsagePurpose::ServerAuth);
        assert!(verify_chain(wrong_eku.der(), &intermediates, &roots, fixture_now()).is_err());
        let expired_at = fixture_now() + std::time::Duration::from_secs(2 * 365 * 24 * 60 * 60);
        assert!(verify_chain(leaf.der(), &intermediates, &roots, expired_at).is_err());
        assert!(
            verify_chain(
                leaf.der(),
                &intermediates,
                &StaticTrustRoots::default(),
                fixture_now()
            )
            .is_err()
        );
        assert!(verify_chain(leaf.der(), &[], &roots, fixture_now()).is_err());
    }

    #[test]
    fn a_self_signed_end_entity_is_untrusted_with_unrelated_anchors() {
        let leaf = leaf_params(
            "user@example.test",
            ExtendedKeyUsagePurpose::EmailProtection,
        )
        .self_signed(&KeyPair::generate().expect("key"))
        .expect("self-signed certificate");
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        assert!(verify_chain(leaf.der(), &[], &roots, fixture_now()).is_err());
    }
}
