//! CMS `SignedData` creation (RFC 5652 / RFC 8551): detached signatures for
//! `multipart/signed` and opaque signed-data, always SHA-256. The signing
//! time uses `GeneralizedTime`, which stays unambiguous past 2049.

use std::time::SystemTime;

use der::{
    Any, Encode, EncodeValue, Tagged,
    asn1::{Null, OctetString, SetOfVec},
};
use ferripost_core::AppError;
use spki::AlgorithmIdentifierOwned;
use x509_cert::attr::Attribute;

use super::{
    cms::{
        self, CertificateChoices, CertificateSet, CmsVersion, EncapsulatedContentInfo,
        IssuerAndSerialNumber, SignedData, SignerIdentifier, SignerInfo, SignerInfos,
    },
    keys::{self, PrivateKey, PrivateKeyKind},
    oids, x509,
};

/// A signer: own certificate, its chain and the private key.
pub struct SmimeSigner {
    pub certificate_der: Vec<u8>,
    pub chain_der: Vec<Vec<u8>>,
    pub private_key: PrivateKey,
}

/// Builds a detached CMS SignedData ContentInfo (DER) over `content`.
pub fn sign_detached(
    content: &[u8],
    signer: &SmimeSigner,
    now: SystemTime,
) -> Result<Vec<u8>, AppError> {
    build_signed_data(content, None, signer, now)
}

/// Builds an opaque CMS SignedData ContentInfo (DER) with embedded content.
pub fn sign_opaque(
    content: &[u8],
    signer: &SmimeSigner,
    now: SystemTime,
) -> Result<Vec<u8>, AppError> {
    build_signed_data(content, Some(content), signer, now)
}

fn build_signed_data(
    content: &[u8],
    embedded: Option<&[u8]>,
    signer: &SmimeSigner,
    now: SystemTime,
) -> Result<Vec<u8>, AppError> {
    let cert = x509::parse_certificate(&signer.certificate_der)?;
    let tbs = cert.tbs_certificate();

    // Signed attributes: content-type, signing-time, message-digest.
    let digest = keys::DigestAlg::Sha256.digest(content);
    let signed_attrs = SetOfVec::try_from(vec![
        attribute(oids::ID_CONTENT_TYPE, &oids::ID_DATA)?,
        attribute(oids::ID_SIGNING_TIME, &keys::generalized_time_now(now)?)?,
        attribute(
            oids::ID_MESSAGE_DIGEST,
            &OctetString::new(digest).map_err(|_| AppError::InvalidInput)?,
        )?,
    ])
    .map_err(|_| AppError::InvalidInput)?;

    // The signature covers the attributes as a SET OF (tag 0x31).
    let signed_bytes = signed_attrs.to_der().map_err(|_| AppError::InvalidInput)?;
    let signature = keys::sign_sha256(&signer.private_key, &signed_bytes)?;

    let sid = SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
        issuer: tbs.issuer().clone(),
        serial_number: tbs.serial_number().clone(),
    });
    let signer_info = SignerInfo {
        version: CmsVersion::V1,
        sid,
        digest_alg: algorithm_identifier(oids::ID_SHA256, true)?,
        signed_attrs: Some(signed_attrs),
        signature_algorithm: signature_algorithm_identifier(signer.private_key.kind())?,
        signature: der::asn1::OctetString::new(signature.as_slice())
            .map_err(|_| AppError::InvalidInput)?,
        unsigned_attrs: None,
    };

    let mut certificates = vec![CertificateChoices::Certificate(cert)];
    for chain_der in &signer.chain_der {
        certificates.push(CertificateChoices::Certificate(x509::parse_certificate(
            chain_der,
        )?));
    }
    let econtent = embedded
        .map(|bytes| OctetString::new(bytes).and_then(|octets| Any::encode_from(&octets)))
        .transpose()
        .map_err(|_| AppError::InvalidInput)?;
    let signed_data = SignedData {
        version: CmsVersion::V1,
        digest_algorithms: SetOfVec::try_from(vec![algorithm_identifier(oids::ID_SHA256, true)?])
            .map_err(|_| AppError::InvalidInput)?,
        encap_content_info: EncapsulatedContentInfo {
            econtent_type: oids::ID_DATA,
            econtent,
        },
        certificates: Some(CertificateSet(
            SetOfVec::try_from(certificates).map_err(|_| AppError::InvalidInput)?,
        )),
        crls: None,
        signer_infos: SignerInfos(
            SetOfVec::try_from(vec![signer_info]).map_err(|_| AppError::InvalidInput)?,
        ),
    };
    cms::wrap(oids::ID_SIGNED_DATA, &signed_data)
}

fn attribute(
    oid: const_oid::ObjectIdentifier,
    value: &(impl EncodeValue + Tagged),
) -> Result<Attribute, AppError> {
    let values = Any::encode_from(value)
        .and_then(|value| SetOfVec::try_from(vec![value]))
        .map_err(|_| AppError::InvalidInput)?;
    Ok(Attribute { oid, values })
}

/// AlgorithmIdentifier parameters are explicit NULL for RSA and absent for ECDSA.
fn algorithm_identifier(
    oid: const_oid::ObjectIdentifier,
    null_params: bool,
) -> Result<AlgorithmIdentifierOwned, AppError> {
    let parameters = null_params
        .then(|| Any::encode_from(&Null))
        .transpose()
        .map_err(|_| AppError::InvalidInput)?;
    Ok(AlgorithmIdentifierOwned { oid, parameters })
}

/// The signatureAlgorithm identifier for the key kind (SHA-256 based).
fn signature_algorithm_identifier(
    kind: PrivateKeyKind,
) -> Result<AlgorithmIdentifierOwned, AppError> {
    match kind {
        PrivateKeyKind::Rsa => algorithm_identifier(oids::SHA256_WITH_RSA, true),
        PrivateKeyKind::P256 => algorithm_identifier(oids::ECDSA_WITH_SHA256, false),
        PrivateKeyKind::P384 => algorithm_identifier(oids::ECDSA_WITH_SHA256, false),
    }
}

/// Parses a signer from its parts (used by tests and the service layer).
pub fn signer_from_parts(
    certificate_der: Vec<u8>,
    chain_der: Vec<Vec<u8>>,
    private_key: PrivateKey,
) -> Result<SmimeSigner, AppError> {
    // The certificate must match the key.
    let cert = x509::parse_certificate(&certificate_der)?;
    let spki = x509::spki_der(&cert)?;
    if spki != private_key.public_key_der()? {
        return Err(AppError::InvalidInput);
    }
    Ok(SmimeSigner {
        certificate_der,
        chain_der,
        private_key,
    })
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;
    use crate::smime::{
        certstore::{self, CertStore},
        chain::StaticTrustRoots,
        verify::{self, SmimeSignatureStatus},
    };
    use crate::vault::MemorySecretVault;

    fn fixture_now() -> SystemTime {
        FIXTURES.now
    }

    fn import_signer(p12: &[u8]) -> (certstore::MemoryCertStore, MemorySecretVault, SmimeSigner) {
        let store = certstore::MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        certstore::import_p12(&store, &vault, p12, "test123", None).expect("import");
        let (cert_der, private) = certstore::unlocked_own_certs(&store, &vault)
            .expect("read")
            .into_iter()
            .next()
            .expect("unlocked");
        let entry = store
            .own_entry(&x509::fingerprint_sha256_hex(&cert_der))
            .expect("store read")
            .expect("entry");
        let signer = signer_from_parts(cert_der, entry.chain_der, private).expect("signer");
        (store, vault, signer)
    }

    #[test]
    fn detached_sign_verify_roundtrip_ec() {
        let (_store, _vault, signer) = import_signer(FIXTURES.tim_ec.as_slice());
        let content = b"Content-Type: text/plain\r\n\r\nHello S/MIME.\r\n";
        let der = sign_detached(content, &signer, fixture_now()).expect("sign");
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        let verified = verify::verify_smime(
            &der,
            Some(content),
            Some("tim@me.example"),
            &roots,
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
    }

    #[test]
    fn detached_sign_verify_roundtrip_rsa() {
        let (_store, _vault, signer) = import_signer(FIXTURES.tim_rsa.as_slice());
        let content = b"Content-Type: text/plain\r\n\r\nHello RSA.\r\n";
        let der = sign_detached(content, &signer, fixture_now()).expect("sign");
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        let verified = verify::verify_smime(
            &der,
            Some(content),
            Some("tim@me.example"),
            &roots,
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
    }

    #[test]
    fn opaque_sign_verify_roundtrip() {
        let (_store, _vault, signer) = import_signer(FIXTURES.tim_ec.as_slice());
        let content = b"Content-Type: text/plain\r\n\r\nOpaque body.\r\n";
        let der = sign_opaque(content, &signer, fixture_now()).expect("sign");
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        let verified =
            verify::verify_smime(&der, None, Some("tim@me.example"), &roots, fixture_now());
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
        assert_eq!(verified.content.as_deref(), Some(content.as_slice()));
    }

    #[test]
    fn tampered_content_fails_verification() {
        let (_store, _vault, signer) = import_signer(FIXTURES.tim_ec.as_slice());
        let content = b"Content-Type: text/plain\r\n\r\nOriginal.\r\n";
        let der = sign_detached(content, &signer, fixture_now()).expect("sign");
        let roots = StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots");
        let verified = verify::verify_smime(
            &der,
            Some(b"Content-Type: text/plain\r\n\r\nForged.\r\n"),
            Some("tim@me.example"),
            &roots,
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Invalid);
    }
}
