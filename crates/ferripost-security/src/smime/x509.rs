//! X.509 certificate helpers for S/MIME (RFC 5280 parsing, RFC 8550 purpose
//! checks). Everything here is pure parsing and comparison — chain validation
//! lives in `chain.rs`, signature math in `keys.rs`.

use std::time::SystemTime;

use der::{Decode, Encode};
use ferripost_core::AppError;
use sha2::Digest;
use x509_cert::{
    Certificate,
    ext::pkix::{ExtendedKeyUsage, KeyUsage, SubjectAltName, name::GeneralName},
    name::Name,
};

use super::{cms::IssuerAndSerialNumber, oids};

/// Parses a DER certificate.
pub fn parse_certificate(der_bytes: &[u8]) -> Result<Certificate, AppError> {
    Certificate::from_der(der_bytes).map_err(|_| AppError::InvalidInput)
}

/// Parses a PEM certificate (single `-----BEGIN CERTIFICATE-----` block).
pub fn parse_pem_certificate(pem: &str) -> Result<Vec<u8>, AppError> {
    let der = der::pem::decode_vec(pem.as_bytes()).map_err(|_| AppError::InvalidInput)?;
    Ok(der.1)
}

/// SHA-256 fingerprint of the DER encoding, upper-case hex without separators.
pub fn fingerprint_sha256_hex(der_bytes: &[u8]) -> String {
    hex::encode_upper(sha2::Sha256::digest(der_bytes))
}

/// E-mail addresses of a certificate: subjectAltName rfc822Name wins, else the
/// subject's emailAddress attribute (RFC 8551, 4.1 / RFC 5280, 4.2.1.6).
pub fn certificate_addresses(cert: &Certificate) -> Vec<String> {
    let tbs = cert.tbs_certificate();
    let Ok(san) = tbs.get_extension::<SubjectAltName>() else {
        return Vec::new();
    };
    if let Some((_, san)) = san {
        let addresses: Vec<String> = san
            .0
            .iter()
            .filter_map(|name| match name {
                GeneralName::Rfc822Name(ia5) => Some(ia5.to_string().to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        if !addresses.is_empty() {
            return addresses;
        }
    }
    subject_email_addresses(tbs.subject())
        .into_iter()
        .map(|a| a.to_ascii_lowercase())
        .collect()
}

fn subject_email_addresses(name: &Name) -> Vec<String> {
    let mut out = Vec::new();
    for atv in name.iter() {
        if atv.oid == oids::ID_AT_EMAIL_ADDRESS
            && let Ok(ia5) = der::asn1::Ia5String::try_from(&atv.value)
        {
            out.push(ia5.to_string());
        }
    }
    out
}

/// What a certificate may be used for (RFC 8550, 4.4 purpose checks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertUse {
    Sign,
    Encrypt,
}

/// Strict RFC 8550 purpose check. The extended key usage extension MUST be
/// present and contain `id-kp-emailProtection`: an absent EKU or an
/// `anyExtendedKeyUsage` entry is rejected outright (review finding 21) — a
/// certificate that names no purpose at all must not become a trusted S/MIME
/// signer or encryption target. The key usage, when present, must allow
/// signing or encrypting a content key respectively.
pub fn certificate_allows(cert: &Certificate, use_: CertUse) -> bool {
    let tbs = cert.tbs_certificate();
    let Ok(eku) = tbs.get_extension::<ExtendedKeyUsage>() else {
        return false;
    };
    let Ok(ku) = tbs.get_extension::<KeyUsage>() else {
        return false;
    };

    let Some((_, eku)) = eku else {
        // No EKU extension: rejected under the strict profile.
        return false;
    };
    if eku.0.contains(&oids::ID_KP_ANY_EKU) {
        // anyExtendedKeyUsage is not an email protection grant.
        return false;
    }
    if !eku.0.contains(&oids::ID_KP_EMAIL_PROTECTION) {
        return false;
    }
    ku.is_none_or(|(_, ku)| match use_ {
        CertUse::Sign => ku.digital_signature() || ku.non_repudiation(),
        CertUse::Encrypt => ku.key_encipherment() || ku.key_agreement(),
    })
}

#[cfg(target_os = "macos")]
pub(super) fn is_end_entity(cert: &Certificate) -> bool {
    cert.tbs_certificate()
        .get_extension::<x509_cert::ext::pkix::BasicConstraints>()
        .is_ok_and(|constraints| constraints.is_none_or(|(_, constraints)| !constraints.ca))
}

pub(super) fn subject_key_identifier_matches(
    id: &x509_cert::ext::pkix::SubjectKeyIdentifier,
    cert: &Certificate,
) -> bool {
    cert.tbs_certificate()
        .get_extension::<x509_cert::ext::pkix::SubjectKeyIdentifier>()
        .is_ok_and(|value| value.is_some_and(|(_, ski)| ski == *id))
}

pub(super) fn issuer_and_serial_matches(ias: &IssuerAndSerialNumber, cert: &Certificate) -> bool {
    let tbs = cert.tbs_certificate();
    tbs.issuer() == &ias.issuer && tbs.serial_number() == &ias.serial_number
}

/// The DER bytes of the subject public key info (for leaf/key matching).
pub fn spki_der(cert: &Certificate) -> Result<Vec<u8>, AppError> {
    cert.tbs_certificate()
        .subject_public_key_info()
        .to_der()
        .map_err(|_| AppError::InvalidInput)
}

/// The validity window as system times.
pub fn validity_window(cert: &Certificate) -> (SystemTime, SystemTime) {
    let validity = cert.tbs_certificate().validity();
    (
        validity.not_before.to_system_time(),
        validity.not_after.to_system_time(),
    )
}

/// Is the certificate within its validity window at `now`?
pub fn is_valid_at(cert: &Certificate, now: SystemTime) -> bool {
    let (not_before, not_after) = validity_window(cert);
    now >= not_before && now <= not_after
}

/// The subject public key info of a certificate.
pub fn subject_public_key_info(cert: &Certificate) -> &spki::SubjectPublicKeyInfoOwned {
    cert.tbs_certificate().subject_public_key_info()
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;

    fn fixture(pem: &str) -> (Vec<u8>, Certificate) {
        let der = parse_pem_certificate(pem).expect("fixture parses");
        let cert = parse_certificate(&der).expect("fixture cert");
        (der, cert)
    }

    #[test]
    fn parses_fixture_certificates() {
        let (der, cert) = fixture(FIXTURES.ca_pem.as_str());
        assert_eq!(fingerprint_sha256_hex(&der).len(), 64);
        assert!(
            cert.tbs_certificate()
                .get_extension::<x509_cert::ext::pkix::BasicConstraints>()
                .expect("basic constraints")
                .is_some_and(|(_, constraints)| constraints.ca)
        );
        assert!(is_valid_at(&cert, SystemTime::now()));
    }

    #[test]
    fn purpose_checks_reject_wrong_usage() {
        let (_, server) = fixture(FIXTURES.server_eku_pem.as_str());
        assert!(!certificate_allows(&server, CertUse::Sign));
        assert!(!certificate_allows(&server, CertUse::Encrypt));

        let (_, sign_only) = fixture(FIXTURES.sign_only_pem.as_str());
        assert!(certificate_allows(&sign_only, CertUse::Sign));
        assert!(!certificate_allows(&sign_only, CertUse::Encrypt));

        let (_, enc_only) = fixture(FIXTURES.enc_only_pem.as_str());
        assert!(!certificate_allows(&enc_only, CertUse::Sign));
        assert!(certificate_allows(&enc_only, CertUse::Encrypt));
    }

    // ----- P1 #21: strict EKU profile and mailbox identity -----

    use rcgen::{
        CertificateParams, DnType, DnValue, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose,
        SanType,
    };

    fn rcgen_cert(configure: impl FnOnce(&mut CertificateParams)) -> Certificate {
        let mut params = CertificateParams::default();
        configure(&mut params);
        let cert = params
            .self_signed(&KeyPair::generate().expect("key"))
            .expect("certificate");
        parse_certificate(cert.der()).expect("parse generated certificate")
    }

    #[test]
    fn absent_eku_is_rejected() {
        // No extended_key_usages configured -> no EKU extension at all.
        let cert = rcgen_cert(|params| {
            params.key_usages = vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::KeyEncipherment,
            ];
        });
        assert!(!certificate_allows(&cert, CertUse::Sign));
        assert!(!certificate_allows(&cert, CertUse::Encrypt));
    }

    #[test]
    fn any_extended_key_usage_is_rejected() {
        let cert = rcgen_cert(|params| {
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::Any];
        });
        assert!(!certificate_allows(&cert, CertUse::Sign));
        // Even alongside emailProtection, anyEKU poison-pills the certificate.
        let mixed = rcgen_cert(|params| {
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![
                ExtendedKeyUsagePurpose::Any,
                ExtendedKeyUsagePurpose::EmailProtection,
            ];
        });
        assert!(!certificate_allows(&mixed, CertUse::Sign));
    }

    #[test]
    fn explicit_email_protection_eku_is_accepted() {
        let cert = rcgen_cert(|params| {
            params.key_usages = vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::KeyEncipherment,
            ];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::EmailProtection];
        });
        assert!(certificate_allows(&cert, CertUse::Sign));
        assert!(certificate_allows(&cert, CertUse::Encrypt));

        // A wrong-but-present EKU (serverAuth) is still rejected.
        let server = rcgen_cert(|params| {
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        });
        assert!(!certificate_allows(&server, CertUse::Sign));
    }

    #[test]
    fn cn_only_identity_is_rejected() {
        // A display name that looks like an address in the CN is NOT an
        // authenticated mailbox (RFC 8550): no SAN, no subject emailAddress.
        let cert = rcgen_cert(|params| {
            params
                .distinguished_name
                .push(DnType::CommonName, "anna@example.org");
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::EmailProtection];
        });
        assert!(certificate_addresses(&cert).is_empty());
    }

    #[test]
    fn san_rfc822name_wins_over_conflicting_subject_email() {
        let cert = rcgen_cert(|params| {
            params.subject_alt_names = vec![SanType::Rfc822Name(
                "anna@example.org".try_into().expect("IA5"),
            )];
            // Legacy subject emailAddress naming a DIFFERENT mailbox.
            params.distinguished_name.push(
                DnType::CustomDnType(vec![1, 2, 840, 113549, 1, 9, 1]),
                DnValue::Ia5String("mallory@example.net".try_into().expect("IA5")),
            );
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::EmailProtection];
        });
        // RFC 8551: the subject emailAddress is ignored when a SAN exists.
        assert_eq!(
            certificate_addresses(&cert),
            vec!["anna@example.org".to_owned()]
        );
    }

    #[test]
    fn subject_email_address_is_the_legacy_fallback_without_san() {
        let cert = rcgen_cert(|params| {
            params.distinguished_name.push(
                DnType::CustomDnType(vec![1, 2, 840, 113549, 1, 9, 1]),
                DnValue::Ia5String("anna@example.org".try_into().expect("IA5")),
            );
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::EmailProtection];
        });
        assert_eq!(
            certificate_addresses(&cert),
            vec!["anna@example.org".to_owned()]
        );
    }
}
