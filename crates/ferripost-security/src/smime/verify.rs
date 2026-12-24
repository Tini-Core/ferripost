//! CMS `SignedData` verification (RFC 5652 / RFC 8551): detached signatures
//! (`multipart/signed`) and opaque `signed-data`. Nothing here goes to the
//! network: trust comes from the configured [`TrustRoots`] only.

use std::time::SystemTime;

use der::{Decode, Encode, asn1::OctetString};
use ferripost_core::AppError;

use super::{
    chain::{self, TrustRoots},
    cms::{CertificateChoices, ContentInfo, SignedData, SignerIdentifier},
    keys::{self, DigestAlg},
    oids, x509,
};

/// The verdict of an S/MIME signature check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmimeSignatureStatus {
    /// Signature valid, chain trusted, certificate belongs to the sender.
    Valid,
    /// Signature math or message digest failed, or the structure is broken.
    Invalid,
    /// Signature valid but the chain is not trusted or the purpose checks fail.
    Untrusted,
    /// Trusted signature, but the certificate names a different address.
    Mismatch,
}

/// The outcome of verifying one CMS SignedData.
#[derive(Clone, Debug)]
pub struct SmimeSignatureResult {
    pub status: SmimeSignatureStatus,
    /// SHA-256 of the signer certificate, upper-case hex.
    pub fingerprint: Option<String>,
    /// E-mail addresses in the signer certificate.
    pub addresses: Vec<String>,
    /// Signer certificate (DER), so its sender can later be encrypted to.
    pub certificate: Option<Vec<u8>>,
}

impl SmimeSignatureResult {
    fn invalid() -> Self {
        Self {
            status: SmimeSignatureStatus::Invalid,
            fingerprint: None,
            addresses: Vec::new(),
            certificate: None,
        }
    }
}

/// Opaque proof that [`verify_smime`] validated one signer end to end:
/// signature math, trusted chain, strict RFC 8550 purpose checks and mailbox
/// identity all passed.
///
/// The fields are private and the only constructor is crate-internal, so
/// no caller can forge a trusted signer — the only way to obtain one is a
/// real `Valid` verification. [`certstore::learn_peer_cert`](super::certstore::learn_peer_cert)
/// accepts nothing else.
#[derive(Clone, Debug)]
pub struct VerifiedSmimeSigner {
    fingerprint: String,
    addresses: Vec<String>,
    certificate_der: Vec<u8>,
}

impl VerifiedSmimeSigner {
    /// SHA-256 of the signer certificate, upper-case hex.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// E-mail addresses the verified certificate names.
    pub fn addresses(&self) -> &[String] {
        &self.addresses
    }

    /// The verified signer certificate (DER).
    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate_der
    }

    /// Only `verify_smime` constructs this proof, after every check passed.
    pub(crate) fn new(
        fingerprint: String,
        addresses: Vec<String>,
        certificate_der: Vec<u8>,
    ) -> Self {
        Self {
            fingerprint,
            addresses,
            certificate_der,
        }
    }
}

/// The result of [`verify_smime`]: the verdict plus the embedded content
/// (opaque signed-data) when present.
pub struct VerifiedSmime {
    pub result: SmimeSignatureResult,
    pub content: Option<Vec<u8>>,
    /// The opaque trusted-signer proof, present only for a `Valid` verdict.
    pub signer: Option<VerifiedSmimeSigner>,
}

/// Verifies a CMS SignedData ContentInfo (DER).
///
/// - `content`: the detached content for `multipart/signed` (the exact first
///   part, CRLF-canonicalized); `None` for opaque signed-data, where the
///   content is embedded.
/// - `from_addr`: the message's From address; the signer certificate must name
///   it for a `Valid` verdict.
/// - `roots` / `now`: trust anchors and validation time.
pub fn verify_smime(
    signature_der: &[u8],
    content: Option<&[u8]>,
    from_addr: Option<&str>,
    roots: &dyn TrustRoots,
    now: SystemTime,
) -> VerifiedSmime {
    match verify_smime_inner(signature_der, content, from_addr, roots, now) {
        Ok(verified) => verified,
        Err(_) => VerifiedSmime {
            result: SmimeSignatureResult::invalid(),
            content: None,
            signer: None,
        },
    }
}

fn verify_smime_inner(
    signature_der: &[u8],
    content: Option<&[u8]>,
    from_addr: Option<&str>,
    roots: &dyn TrustRoots,
    now: SystemTime,
) -> Result<VerifiedSmime, AppError> {
    let info = ContentInfo::from_der(signature_der).map_err(|_| AppError::InvalidInput)?;
    if info.content_type != oids::ID_SIGNED_DATA {
        return Err(AppError::InvalidInput);
    }
    let signed: SignedData = info
        .content
        .decode_as()
        .map_err(|_| AppError::InvalidInput)?;
    if signed.encap_content_info.econtent_type != oids::ID_DATA {
        return Err(AppError::InvalidInput);
    }
    let embedded = signed
        .encap_content_info
        .econtent
        .as_ref()
        .map(|data| {
            data.decode_as::<OctetString>()
                .map(|octets| octets.as_bytes().to_vec())
        })
        .transpose()
        .map_err(|_| AppError::InvalidInput)?;
    let data = match (content, &embedded) {
        (Some(detached), None) => detached,
        (None, Some(embedded)) => embedded.as_slice(),
        _ => return Err(AppError::InvalidInput),
    };

    let signer_info = signed
        .signer_infos
        .0
        .iter()
        .next()
        .ok_or(AppError::InvalidInput)?;
    let digest_alg =
        DigestAlg::from_oid(signer_info.digest_alg.oid).ok_or(AppError::InvalidInput)?;

    // 1. When signed attributes are present, RFC 5652 requires exactly one
    //    message-digest attribute and it must match the content hash.
    if let Some(attrs) = &signer_info.signed_attrs {
        let get = |oid| {
            let mut matching = attrs.iter().filter(|attr| attr.oid == oid);
            let attr = matching.next().ok_or(AppError::InvalidInput)?;
            if matching.next().is_some() || attr.values.len() != 1 {
                return Err(AppError::InvalidInput);
            }
            attr.values.iter().next().ok_or(AppError::InvalidInput)
        };
        let content_type = get(oids::ID_CONTENT_TYPE)?
            .decode_as::<const_oid::ObjectIdentifier>()
            .map_err(|_| AppError::InvalidInput)?;
        if content_type != signed.encap_content_info.econtent_type {
            return Err(AppError::InvalidInput);
        }
        let digest = get(oids::ID_MESSAGE_DIGEST)?
            .decode_as::<OctetString>()
            .map_err(|_| AppError::InvalidInput)?;
        let expected = digest_alg.digest(data);
        if digest.as_bytes() != expected.as_slice() {
            return Ok(VerifiedSmime {
                result: SmimeSignatureResult::invalid(),
                content: embedded,
                signer: None,
            });
        }
    }

    // 2. The signer certificate: match the SignerIdentifier against the
    //    certificates carried in the message.
    let certificates: Vec<_> = signed
        .certificates
        .iter()
        .flat_map(|certs| certs.0.iter())
        .filter_map(|choice| match choice {
            CertificateChoices::Certificate(cert) => Some(cert),
            CertificateChoices::Other(_) => None,
        })
        .collect();
    let signer_cert = certificates
        .iter()
        .copied()
        .find(|cert| signer_matches(&signer_info.sid, cert))
        .ok_or(AppError::InvalidInput)?;
    let signer_der = signer_cert.to_der().map_err(|_| AppError::InvalidInput)?;
    let public = keys::public_key_from_spki(x509::subject_public_key_info(signer_cert))?;

    // RFC 5652 signs the DER SET OF encoding of the attributes when present.
    let encoded_attrs = signer_info
        .signed_attrs
        .as_ref()
        .map(Encode::to_der)
        .transpose()
        .map_err(|_| AppError::InvalidInput)?;
    let signed_bytes = encoded_attrs.as_deref().unwrap_or(data);
    let signature_ok = keys::verify_signature(
        &public,
        signer_info.signature_algorithm.oid,
        signed_bytes,
        signer_info.signature.as_bytes(),
    )
    .is_ok();
    if !signature_ok {
        return Ok(VerifiedSmime {
            result: SmimeSignatureResult::invalid(),
            content: embedded,
            signer: None,
        });
    }

    let fingerprint = x509::fingerprint_sha256_hex(&signer_der);
    let addresses = x509::certificate_addresses(signer_cert);
    let base = SmimeSignatureResult {
        status: SmimeSignatureStatus::Invalid,
        fingerprint: Some(fingerprint.clone()),
        addresses: addresses.clone(),
        certificate: Some(signer_der.clone()),
    };

    // 4. Validate the path and certificate purpose before checking the sender.
    let intermediates: Vec<_> = certificates
        .into_iter()
        .filter(|cert| *cert != signer_cert)
        .filter_map(|cert| cert.to_der().ok())
        .collect();
    let trusted = chain::verify_chain(&signer_der, &intermediates, roots, now).is_ok();
    if !trusted {
        return Ok(VerifiedSmime {
            result: SmimeSignatureResult {
                status: SmimeSignatureStatus::Untrusted,
                ..base
            },
            content: embedded,
            signer: None,
        });
    }

    // 5. The certificate must belong to the sender.
    let matches = from_addr.is_some_and(|from| addresses.iter().any(|a| a == from));
    let status = if matches {
        SmimeSignatureStatus::Valid
    } else {
        SmimeSignatureStatus::Mismatch
    };
    // The opaque proof exists only for a fully valid verification; every
    // other verdict carries none, so it cannot be forged or replayed.
    let signer = (status == SmimeSignatureStatus::Valid).then(|| {
        VerifiedSmimeSigner::new(fingerprint.clone(), addresses.clone(), signer_der.clone())
    });
    Ok(VerifiedSmime {
        result: SmimeSignatureResult { status, ..base },
        content: embedded,
        signer,
    })
}

fn signer_matches(sid: &SignerIdentifier, cert: &x509_cert::Certificate) -> bool {
    match sid {
        SignerIdentifier::IssuerAndSerialNumber(ias) => x509::issuer_and_serial_matches(ias, cert),
        SignerIdentifier::SubjectKeyIdentifier(id) => {
            x509::subject_key_identifier_matches(id, cert)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;
    use crate::mime;
    use crate::smime::certstore::CertStore as _;

    fn fixture_now() -> SystemTime {
        FIXTURES.now
    }

    fn roots() -> chain::StaticTrustRoots {
        chain::StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("roots")
    }

    /// Extracts the base64 DER body of an `application/pkcs7-mime` message.
    fn pkcs7_body(eml: &[u8]) -> Vec<u8> {
        let message = mime::parse(eml).expect("fixture MIME");
        mime::payload(message.root_part())
            .expect("fixture payload")
            .to_vec()
    }

    #[test]
    fn verifies_opaque_signed_data_fixture() {
        let der = pkcs7_body(FIXTURES.opaque_eml.as_slice());
        let verified = verify_smime(
            &der,
            None,
            Some("anna@example.org"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
        assert_eq!(
            verified.result.addresses,
            vec!["anna@example.org".to_owned()]
        );
        let content = verified.content.expect("embedded content");
        let text = String::from_utf8_lossy(&content);
        assert!(text.contains("Hallo Tim, signed with S/MIME."));
    }

    #[test]
    fn verifies_detached_signature_fixture() {
        let message = mime::parse(FIXTURES.detached_eml.as_slice()).expect("fixture MIME");
        let (wire, _, signature) = mime::multipart_pair(&message).expect("fixture multipart");
        let signed_content = mime::to_crlf(wire);
        let der = mime::payload(signature).expect("fixture signature");
        let verified = verify_smime(
            der,
            Some(&signed_content),
            Some("anna@example.org"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
    }

    #[test]
    fn wrong_content_invalidates_detached_signature() {
        let message = mime::parse(FIXTURES.detached_eml.as_slice()).expect("fixture MIME");
        let (_, _, signature) = mime::multipart_pair(&message).expect("fixture multipart");
        let der = mime::payload(signature).expect("fixture signature");
        let tampered = mime::to_crlf(b"Content-Type: text/plain\r\n\r\nForged body.\r\n");
        let verified = verify_smime(
            der,
            Some(&tampered),
            Some("anna@example.org"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Invalid);
    }

    #[test]
    fn untrusted_without_roots() {
        let der = pkcs7_body(FIXTURES.opaque_eml.as_slice());
        let verified = verify_smime(
            &der,
            None,
            Some("anna@example.org"),
            &chain::StaticTrustRoots::default(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Untrusted);
    }

    #[test]
    fn mismatch_when_from_address_differs() {
        let der = pkcs7_body(FIXTURES.opaque_eml.as_slice());
        let verified = verify_smime(
            &der,
            None,
            Some("mallory@example.net"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Mismatch);
    }

    #[test]
    fn garbage_is_invalid() {
        let verified = verify_smime(b"not der", None, None, &roots(), fixture_now());
        assert_eq!(verified.result.status, SmimeSignatureStatus::Invalid);
    }

    // ----- P1 #21: opaque verified-signer proof -----

    #[test]
    fn valid_verification_yields_opaque_signer_proof() {
        let der = pkcs7_body(FIXTURES.opaque_eml.as_slice());
        let verified = verify_smime(
            &der,
            None,
            Some("anna@example.org"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(verified.result.status, SmimeSignatureStatus::Valid);
        let signer = verified.signer.as_ref().expect("proof for a Valid verdict");
        assert_eq!(signer.addresses(), &["anna@example.org".to_owned()]);
        assert_eq!(signer.fingerprint().len(), 64);
        assert!(!signer.certificate_der().is_empty());

        // The proof — and only the proof — feeds peer learning. A plain
        // SmimeSignatureResult is not accepted there (compile-time opacity:
        // the fields and constructor of VerifiedSmimeSigner are private).
        let store = crate::smime::certstore::MemoryCertStore::new();
        assert!(crate::smime::certstore::learn_peer_cert(
            &store,
            "anna@example.org",
            signer,
            fixture_now()
        ));
        assert_eq!(store.list_peers().expect("list").len(), 1);
    }

    #[test]
    fn non_valid_verdicts_carry_no_signer_proof() {
        let der = pkcs7_body(FIXTURES.opaque_eml.as_slice());
        // Mismatch: trusted signature for a different sender.
        let mismatch = verify_smime(
            &der,
            None,
            Some("mallory@example.net"),
            &roots(),
            fixture_now(),
        );
        assert_eq!(mismatch.result.status, SmimeSignatureStatus::Mismatch);
        assert!(mismatch.signer.is_none());
        // Untrusted: no roots configured.
        let untrusted = verify_smime(
            &der,
            None,
            Some("anna@example.org"),
            &chain::StaticTrustRoots::default(),
            fixture_now(),
        );
        assert_eq!(untrusted.result.status, SmimeSignatureStatus::Untrusted);
        assert!(untrusted.signer.is_none());
        // Invalid: garbage input.
        let invalid = verify_smime(b"not der", None, None, &roots(), fixture_now());
        assert_eq!(invalid.result.status, SmimeSignatureStatus::Invalid);
        assert!(invalid.signer.is_none());
    }
}
