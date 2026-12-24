//! CMS encryption and decryption (RFC 5652 / RFC 8551, RFC 5083
//! AuthEnvelopedData, RFC 5084 AES-GCM, RFC 5753 ECDH).
//!
//! Supported encryption formats:
//! - Decrypts both `EnvelopedData` (AES-128/192/256-CBC with RSA PKCS#1 v1.5,
//!   RSA-OAEP or ECDH key agreement) and `AuthEnvelopedData` (AES-GCM).
//! - Outgoing mail defaults to `AuthEnvelopedData` with AES-256-GCM and
//!   RSA-OAEP (ECDH + AES key wrap for EC certificates); legacy CBC with
//!   RSA PKCS#1 v1.5 is available only when explicitly requested.

use std::time::SystemTime;

use der::{
    Any, Decode,
    asn1::{BitString, Null, OctetString, OctetStringRef},
};
use ferripost_core::AppError;
use pkcs1::{RsaOaepParamsOwned, RsaOaepParamsRef};
use spki::AlgorithmIdentifierOwned;
use zeroize::Zeroizing;

use super::{
    cms::{
        self, AuthEnvelopedData, CmsVersion, ContentInfo, EncryptedContentInfo, EnvelopedData,
        GcmParameters, IssuerAndSerialNumber, KeyAgreeRecipientIdentifier, KeyAgreeRecipientInfo,
        KeyTransRecipientInfo, OriginatorIdentifierOrKey, OriginatorPublicKey,
        RecipientEncryptedKey, RecipientIdentifier, RecipientInfo, RecipientInfos,
    },
    keys::{self, DigestAlg, PrivateKey, PublicKey},
    oids, x509,
};

/// How outgoing content is encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutgoingCipher {
    /// Default: AuthEnvelopedData, AES-256-GCM, RSA-OAEP / ECDH key agreement.
    AuthEnvelopedAes256Gcm,
    /// Compatibility mode: EnvelopedData, AES-256-CBC, RSA PKCS#1 v1.5 / ECDH.
    LegacyEnvelopedAes256Cbc,
}

/// Decrypts a CMS `EnvelopedData` or `AuthEnvelopedData` ContentInfo (DER)
/// with one of the own certificate/key pairs. Returns `None` when no own key
/// fits or the structure is unsupported — never panics on untrusted input.
pub fn decrypt_smime(der: &[u8], own: &[(Vec<u8>, PrivateKey)]) -> Option<Vec<u8>> {
    let info = ContentInfo::from_der(der).ok()?;
    match info.content_type {
        oid if oid == oids::ID_ENVELOPED_DATA => {
            let enveloped: EnvelopedData = info.content.decode_as().ok()?;
            decrypt_enveloped(&enveloped, own)
        }
        oid if oid == oids::ID_AUTH_ENVELOPED_DATA => {
            let auth: AuthEnvelopedData = info.content.decode_as().ok()?;
            decrypt_auth_enveloped(&auth, own)
        }
        _ => None,
    }
}

/// Encrypts `content` to every recipient certificate, returning a CMS
/// ContentInfo (DER). The sender's own certificate should be included by the
/// caller so the Sent copy stays readable.
pub fn encrypt_smime(
    content: &[u8],
    recipients: &[Vec<u8>],
    cipher: OutgoingCipher,
) -> Result<Vec<u8>, AppError> {
    if recipients.is_empty() {
        return Err(AppError::InvalidInput);
    }
    match cipher {
        OutgoingCipher::AuthEnvelopedAes256Gcm => encrypt_auth_enveloped(content, recipients),
        OutgoingCipher::LegacyEnvelopedAes256Cbc => encrypt_enveloped_cbc(content, recipients),
    }
}

// ── Decryption ──

fn decrypt_enveloped(enveloped: &EnvelopedData, own: &[(Vec<u8>, PrivateKey)]) -> Option<Vec<u8>> {
    let info = &enveloped.encrypted_content;
    let encrypted = info.encrypted_content.as_ref()?.as_bytes();
    let cek = recover_cek(&enveloped.recip_infos.0, own)?;
    decrypt_content(info, &cek, encrypted, None)
}

fn decrypt_auth_enveloped(
    auth: &AuthEnvelopedData,
    own: &[(Vec<u8>, PrivateKey)],
) -> Option<Vec<u8>> {
    if auth.version != CmsVersion::V0 || auth.auth_attrs.is_some() {
        return None;
    }
    let info = &auth.auth_encrypted_content_info;
    let encrypted = info.encrypted_content.as_ref()?.as_bytes();
    let cek = recover_cek(&auth.recip_infos.0, own)?;
    let tag = auth.mac.as_bytes();
    decrypt_content(info, &cek, encrypted, Some(tag))
}

/// Recovers the content-encryption key from the recipient infos.
fn recover_cek(
    recipient_infos: &der::asn1::SetOfVec<RecipientInfo>,
    own: &[(Vec<u8>, PrivateKey)],
) -> Option<Zeroizing<Vec<u8>>> {
    for (cert_der, private) in own {
        let Ok(cert) = x509::parse_certificate(cert_der) else {
            continue;
        };
        for info in recipient_infos.iter() {
            let cek = match info {
                RecipientInfo::Ktri(ktri) => decrypt_key_transport(ktri, &cert, private),
                RecipientInfo::Kari(kari) => decrypt_key_agreement(kari, &cert, private),
                _ => None,
            };
            if cek.is_some() {
                return cek;
            }
        }
    }
    None
}

/// RSA key transport: PKCS#1 v1.5 or RSA-OAEP.
fn decrypt_key_transport(
    ktri: &KeyTransRecipientInfo,
    cert: &x509_cert::Certificate,
    private: &PrivateKey,
) -> Option<Zeroizing<Vec<u8>>> {
    if private.kind() != keys::PrivateKeyKind::Rsa {
        return None;
    }
    if !recipient_matches(&ktri.rid, cert) {
        return None;
    }
    let alg = &ktri.key_enc_alg;
    let encrypted = ktri.enc_key.as_bytes();
    if alg.oid == oids::RSA_ENCRYPTION {
        return keys::rsa_decrypt_key(private, encrypted, false).ok();
    }
    if alg.oid == oids::RSA_OAEP {
        let digest = oaep_digest(alg)?;
        return rsa_decrypt_oaep(private, encrypted, digest).ok();
    }
    None
}

/// The OAEP digest from the algorithm parameters (default SHA-1 per RFC 4055).
fn oaep_digest(alg: &AlgorithmIdentifierOwned) -> Option<DigestAlg> {
    let oaep = alg
        .parameters
        .as_ref()?
        .decode_as::<RsaOaepParamsOwned>()
        .ok()?;
    if oaep.mask_gen.oid != oids::MGF1
        || oaep.mask_gen.parameters?.oid != oaep.hash.oid
        || oaep.p_source.oid != oids::PSPECIFIED
        || !oaep
            .p_source
            .parameters?
            .decode_as::<&OctetStringRef>()
            .ok()?
            .as_bytes()
            .is_empty()
    {
        return None;
    }
    DigestAlg::from_oid(oaep.hash.oid)
}

/// RSA-OAEP decryption with an explicit digest.
fn rsa_decrypt_oaep(
    private: &PrivateKey,
    encrypted: &[u8],
    digest: DigestAlg,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    match digest {
        DigestAlg::Sha1 => private.with_rsa(|key| {
            let mut rng = rand::rng();
            key.decrypt_blinded(&mut rng, rsa::Oaep::<sha1::Sha1>::new(), encrypted)
                .map(Zeroizing::new)
                .map_err(|_| AppError::InvalidInput)
        }),
        DigestAlg::Sha256 => keys::rsa_decrypt_key(private, encrypted, true),
        _ => Err(AppError::InvalidInput),
    }
}

/// ECDH key agreement (RFC 5753) + AES key wrap.
fn decrypt_key_agreement(
    kari: &KeyAgreeRecipientInfo,
    cert: &x509_cert::Certificate,
    private: &PrivateKey,
) -> Option<Zeroizing<Vec<u8>>> {
    let OriginatorIdentifierOrKey::OriginatorKey(originator) = &kari.originator else {
        return None;
    };
    let kdf = kdf_digest(kari.key_enc_alg.oid)?;
    let wrap_alg = kari
        .key_enc_alg
        .parameters
        .as_ref()?
        .decode_as::<AlgorithmIdentifierOwned>()
        .ok()?;
    let (wrap_oid, kek_len) = aes_wrap_info(wrap_alg.oid)?;
    let recipient = kari.recipient_enc_keys.iter().find(|rek| match &rek.rid {
        KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(ias) => {
            x509::issuer_and_serial_matches(ias, cert)
        }
        KeyAgreeRecipientIdentifier::RKeyId(id) => {
            x509::subject_key_identifier_matches(&id.subject_key_identifier, cert)
        }
    })?;
    let wrapped = recipient.enc_key.as_bytes();
    let z = keys::ecdh_static(private, originator.public_key.as_bytes()?).ok()?;
    let shared_info = keys::ecc_cms_shared_info(
        wrap_oid,
        (kek_len * 8) as u32,
        kari.ukm.as_ref().map(|ukm| ukm.as_bytes()),
    )
    .ok()?;
    let kek = keys::x963_kdf(kdf, &z, &shared_info, kek_len).ok()?;
    keys::aes_key_unwrap(&kek, wrapped).ok()
}

/// The digest of a supported dhSinglePass-stdDH KDF scheme OID. SHA-224 is
/// deliberately rejected rather than silently evaluated as SHA-256.
fn kdf_digest(oid: const_oid::ObjectIdentifier) -> Option<DigestAlg> {
    match oid {
        o if o == oids::DH_SINGLE_PASS_STDDH_SHA1KDF => Some(DigestAlg::Sha1),
        o if o == oids::DH_SINGLE_PASS_STDDH_SHA256KDF => Some(DigestAlg::Sha256),
        o if o == oids::DH_SINGLE_PASS_STDDH_SHA384KDF => Some(DigestAlg::Sha384),
        o if o == oids::DH_SINGLE_PASS_STDDH_SHA512KDF => Some(DigestAlg::Sha512),
        _ => None,
    }
}

/// AES key wrap algorithm OID → (OID, KEK length in bytes).
fn aes_wrap_info(oid: const_oid::ObjectIdentifier) -> Option<(const_oid::ObjectIdentifier, usize)> {
    match oid {
        o if o == oids::AES128_WRAP => Some((oids::AES128_WRAP, 16)),
        o if o == oids::AES192_WRAP => Some((oids::AES192_WRAP, 24)),
        o if o == oids::AES256_WRAP => Some((oids::AES256_WRAP, 32)),
        _ => None,
    }
}

/// Decrypts the content with the recovered CEK. `tag` is present for
/// AuthEnvelopedData (AES-GCM); CBC content has no tag.
fn decrypt_content(
    info: &EncryptedContentInfo,
    cek: &[u8],
    encrypted: &[u8],
    tag: Option<&[u8]>,
) -> Option<Vec<u8>> {
    if info.content_type != oids::ID_DATA {
        return None;
    }
    let alg = &info.content_enc_alg;
    let params = alg.parameters.as_ref()?;
    match tag {
        Some(tag) => {
            let params: GcmParameters = params.decode_as().ok()?;
            if params.aes_icv_len != 16 || tag.len() != 16 {
                return None;
            }
            aes_gcm_decrypt(alg.oid, cek, params.aes_nonce.as_bytes(), encrypted, tag)
        }
        None => {
            let iv: &OctetStringRef = params.decode_as().ok()?;
            super::block_mode::decrypt_aes(alg.oid, cek, iv.as_bytes(), encrypted)
                .ok()
                .map(|plain| plain.to_vec())
        }
    }
}

fn aes_gcm_decrypt(
    oid: const_oid::ObjectIdentifier,
    cek: &[u8],
    nonce: &[u8],
    encrypted: &[u8],
    tag: &[u8],
) -> Option<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit};
    // Reassemble ciphertext || tag for the aead API.
    let mut combined = Vec::with_capacity(encrypted.len() + tag.len());
    combined.extend_from_slice(encrypted);
    combined.extend_from_slice(tag);
    let nonce_array = aes_gcm::Nonce::try_from(nonce).ok()?;
    match oid {
        o if o == oids::AES128_GCM => {
            let cipher = aes_gcm::Aes128Gcm::new_from_slice(cek).ok()?;
            cipher.decrypt(&nonce_array, combined.as_slice()).ok()
        }
        o if o == oids::AES192_GCM => {
            let cipher =
                aes_gcm::AesGcm::<aes::Aes192, aes_gcm::aead::consts::U12>::new_from_slice(cek)
                    .ok()?;
            cipher.decrypt(&nonce_array, combined.as_slice()).ok()
        }
        o if o == oids::AES256_GCM => {
            let cipher = aes_gcm::Aes256Gcm::new_from_slice(cek).ok()?;
            cipher.decrypt(&nonce_array, combined.as_slice()).ok()
        }
        _ => None,
    }
}

fn recipient_matches(rid: &RecipientIdentifier, cert: &x509_cert::Certificate) -> bool {
    match rid {
        RecipientIdentifier::IssuerAndSerialNumber(ias) => {
            x509::issuer_and_serial_matches(ias, cert)
        }
        RecipientIdentifier::SubjectKeyIdentifier(id) => {
            x509::subject_key_identifier_matches(id, cert)
        }
    }
}

// ── Encryption ──

/// Random bytes from the OS RNG.
fn random_bytes<const N: usize>() -> Result<[u8; N], AppError> {
    let mut out = [0u8; N];
    getrandom::getrandom(&mut out).map_err(|_| AppError::Unavailable)?;
    Ok(out)
}

/// Default outgoing encryption: AuthEnvelopedData, AES-256-GCM, RSA-OAEP
/// (RSA certificates) or ECDH + AES-256 key wrap (EC certificates).
fn encrypt_auth_enveloped(content: &[u8], recipients: &[Vec<u8>]) -> Result<Vec<u8>, AppError> {
    let cek = Zeroizing::new(random_bytes::<32>()?);
    let nonce = random_bytes::<12>()?;
    let recipient_infos = build_recipient_infos(recipients, &cek, true)?;

    use aes_gcm::aead::{Aead, KeyInit};
    let cipher =
        aes_gcm::Aes256Gcm::new_from_slice(cek.as_slice()).map_err(|_| AppError::Unavailable)?;
    let nonce_array =
        aes_gcm::Nonce::try_from(nonce.as_slice()).map_err(|_| AppError::Unavailable)?;
    let encrypted = cipher
        .encrypt(&nonce_array, content)
        .map_err(|_| AppError::Unavailable)?;
    // aes-gcm returns ciphertext || tag; the tag goes into the mac field.
    let tag_start = encrypted.len().saturating_sub(16);
    let (ciphertext, tag) = encrypted.split_at(tag_start);

    let gcm_params = GcmParameters {
        aes_nonce: OctetString::new(nonce.as_slice()).map_err(|_| AppError::InvalidInput)?,
        aes_icv_len: 16,
    };
    let auth = AuthEnvelopedData {
        version: CmsVersion::V0,
        originator_info: None,
        recip_infos: RecipientInfos::try_from(recipient_infos)
            .map_err(|_| AppError::InvalidInput)?,
        auth_encrypted_content_info: EncryptedContentInfo {
            content_type: oids::ID_DATA,
            content_enc_alg: AlgorithmIdentifierOwned {
                oid: oids::AES256_GCM,
                parameters: Some(
                    Any::encode_from(&gcm_params).map_err(|_| AppError::InvalidInput)?,
                ),
            },
            encrypted_content: Some(
                OctetString::new(ciphertext).map_err(|_| AppError::InvalidInput)?,
            ),
        },
        mac: OctetString::new(tag).map_err(|_| AppError::InvalidInput)?,
        auth_attrs: None,
        unauth_attrs: None,
    };
    cms::wrap(oids::ID_AUTH_ENVELOPED_DATA, &auth)
}

/// Legacy compatibility mode: EnvelopedData, AES-256-CBC, RSA PKCS#1 v1.5.
fn encrypt_enveloped_cbc(content: &[u8], recipients: &[Vec<u8>]) -> Result<Vec<u8>, AppError> {
    let cek = Zeroizing::new(random_bytes::<32>()?);
    let iv = random_bytes::<16>()?;
    let recipient_infos = build_recipient_infos(recipients, &cek, false)?;
    let has_key_agreement = recipient_infos
        .iter()
        .any(|info| matches!(info, RecipientInfo::Kari(_)));

    let encrypted = super::block_mode::encrypt_aes256(cek.as_slice(), &iv, content)?;

    let enveloped = EnvelopedData {
        // Version 2 once key agreement is present (RFC 5652, 6.1).
        version: if has_key_agreement {
            CmsVersion::V2
        } else {
            CmsVersion::V0
        },
        originator_info: None,
        recip_infos: RecipientInfos::try_from(recipient_infos)
            .map_err(|_| AppError::InvalidInput)?,
        encrypted_content: EncryptedContentInfo {
            content_type: oids::ID_DATA,
            content_enc_alg: AlgorithmIdentifierOwned {
                oid: oids::AES256_CBC,
                parameters: Some(
                    OctetString::new(iv.as_slice())
                        .and_then(|iv| Any::encode_from(&iv))
                        .map_err(|_| AppError::InvalidInput)?,
                ),
            },
            encrypted_content: Some(
                OctetString::new(encrypted.as_slice()).map_err(|_| AppError::InvalidInput)?,
            ),
        },
        unprotected_attrs: None,
    };
    cms::wrap(oids::ID_ENVELOPED_DATA, &enveloped)
}

/// Builds one recipient info per certificate. `oaep` selects RSA-OAEP
/// (AuthEnvelopedData default) over RSA PKCS#1 v1.5 (legacy CBC mode).
fn build_recipient_infos(
    recipients: &[Vec<u8>],
    cek: &[u8; 32],
    oaep: bool,
) -> Result<Vec<RecipientInfo>, AppError> {
    let mut out = Vec::with_capacity(recipients.len());
    for cert_der in recipients {
        let cert = x509::parse_certificate(cert_der)?;
        let public = keys::public_key_from_spki(x509::subject_public_key_info(&cert))?;
        let ias = IssuerAndSerialNumber {
            issuer: cert.tbs_certificate().issuer().clone(),
            serial_number: cert.tbs_certificate().serial_number().clone(),
        };
        match public {
            PublicKey::Rsa(rsa) => {
                let (alg, encrypted_key) = if oaep {
                    let encrypted = keys::rsa_encrypt_key(&rsa, cek, true)?;
                    (rsa_oaep_algorithm()?, encrypted)
                } else {
                    let encrypted = keys::rsa_encrypt_key(&rsa, cek, false)?;
                    (
                        AlgorithmIdentifierOwned {
                            oid: oids::RSA_ENCRYPTION,
                            parameters: Some(
                                Any::encode_from(&Null).map_err(|_| AppError::InvalidInput)?,
                            ),
                        },
                        encrypted,
                    )
                };
                out.push(RecipientInfo::Ktri(KeyTransRecipientInfo {
                    version: CmsVersion::V0,
                    rid: RecipientIdentifier::IssuerAndSerialNumber(ias),
                    key_enc_alg: alg,
                    enc_key: OctetString::new(encrypted_key.as_slice())
                        .map_err(|_| AppError::InvalidInput)?,
                }));
            }
            ec @ (PublicKey::P256(_) | PublicKey::P384(_)) => {
                out.push(RecipientInfo::Kari(build_key_agreement(&ec, &ias, cek)?));
            }
        }
    }
    Ok(out)
}

/// RSAES-OAEP with SHA-256 (hash and MGF1), explicit parameters.
fn rsa_oaep_algorithm() -> Result<AlgorithmIdentifierOwned, AppError> {
    let params = RsaOaepParamsRef::new::<sha2::Sha256>();
    Ok(AlgorithmIdentifierOwned {
        oid: oids::RSA_OAEP,
        parameters: Some(Any::encode_from(&params).map_err(|_| AppError::InvalidInput)?),
    })
}

/// ECDH ephemeral-static with SHA-256 KDF and AES-256 key wrap (RFC 5753).
fn build_key_agreement(
    public: &PublicKey,
    ias: &IssuerAndSerialNumber,
    cek: &[u8; 32],
) -> Result<KeyAgreeRecipientInfo, AppError> {
    let (z, ephemeral_point, curve_oid) = keys::ecdh_ephemeral(public)?;
    let shared_info = keys::ecc_cms_shared_info(oids::AES256_WRAP, 256, None)?;
    let kek = keys::x963_kdf(DigestAlg::Sha256, &z, &shared_info, 32)?;
    let wrapped = keys::aes_key_wrap(&kek, cek)?;

    let originator_key = OriginatorPublicKey {
        algorithm: AlgorithmIdentifierOwned {
            oid: oids::EC_PUBLIC_KEY,
            parameters: Some(Any::encode_from(&curve_oid).map_err(|_| AppError::InvalidInput)?),
        },
        public_key: BitString::from_bytes(&ephemeral_point).map_err(|_| AppError::InvalidInput)?,
    };
    let wrap_alg = AlgorithmIdentifierOwned {
        oid: oids::AES256_WRAP,
        parameters: None,
    };
    Ok(KeyAgreeRecipientInfo {
        version: CmsVersion::V3,
        originator: OriginatorIdentifierOrKey::OriginatorKey(originator_key),
        ukm: None,
        key_enc_alg: AlgorithmIdentifierOwned {
            oid: oids::DH_SINGLE_PASS_STDDH_SHA256KDF,
            parameters: Some(Any::encode_from(&wrap_alg).map_err(|_| AppError::InvalidInput)?),
        },
        recipient_enc_keys: vec![RecipientEncryptedKey {
            rid: KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(ias.clone()),
            enc_key: OctetString::new(wrapped.as_slice()).map_err(|_| AppError::InvalidInput)?,
        }],
    })
}

/// The unix time helper re-exported for callers building messages.
pub fn now() -> SystemTime {
    SystemTime::now()
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;
    use crate::smime::certstore::{self, CertStore};
    use crate::vault::MemorySecretVault;

    fn own_keys(p12: &[u8]) -> Vec<(Vec<u8>, PrivateKey)> {
        let store = certstore::MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        certstore::import_p12(&store, &vault, p12, "test123", None).expect("import");
        certstore::unlocked_own_certs(&store, &vault).expect("read")
    }

    fn own_cert(p12: &[u8]) -> Vec<u8> {
        let store = certstore::MemoryCertStore::new();
        let vault = MemorySecretVault::new();
        let info = certstore::import_p12(&store, &vault, p12, "test123", None).expect("import");
        store
            .own_entry(&info.fingerprint)
            .expect("store read")
            .expect("entry")
            .cert_der
    }

    /// Extracts the base64 DER body of an `application/pkcs7-mime` message.
    fn pkcs7_body(eml: &[u8]) -> Vec<u8> {
        let message = crate::mime::parse(eml).expect("fixture MIME");
        crate::mime::payload(message.root_part())
            .expect("fixture payload")
            .to_vec()
    }

    #[test]
    fn decrypts_openssl_rsa_enveloped_fixture() {
        // enc-rsa.eml: OpenSSL EnvelopedData, RSA PKCS#1 v1.5 + AES-256-CBC.
        let der = pkcs7_body(FIXTURES.enc_rsa_eml.as_slice());
        let own = own_keys(FIXTURES.tim_rsa.as_slice());
        let plain = decrypt_smime(&der, &own).expect("decrypts");
        let text = String::from_utf8_lossy(&plain);
        assert!(
            text.contains("Geheimer Text fuer Tim"),
            "unexpected plaintext: {text:?}"
        );
    }

    #[test]
    fn decrypts_openssl_ec_enveloped_fixture() {
        // enc-ec.eml: OpenSSL EnvelopedData, ECDH (SHA-1 KDF) + AES-256 key
        // wrap + AES-256-CBC.
        let der = pkcs7_body(FIXTURES.enc_ec_eml.as_slice());
        let own = own_keys(FIXTURES.tim_ec.as_slice());
        let plain = decrypt_smime(&der, &own).expect("decrypts");
        let text = String::from_utf8_lossy(&plain);
        assert!(
            text.contains("Geheimer Text fuer Tim"),
            "unexpected plaintext: {text:?}"
        );
    }

    #[test]
    fn auth_enveloped_gcm_rsa_oaep_roundtrip() {
        let cert = own_cert(FIXTURES.tim_rsa.as_slice());
        let own = own_keys(FIXTURES.tim_rsa.as_slice());
        let content = b"Content-Type: text/plain\r\n\r\nSecret GCM body.\r\n";
        let der = encrypt_smime(content, &[cert], OutgoingCipher::AuthEnvelopedAes256Gcm)
            .expect("encrypt");
        // Structure check: it must be AuthEnvelopedData.
        let info = ContentInfo::from_der(&der).expect("content info");
        assert_eq!(info.content_type, oids::ID_AUTH_ENVELOPED_DATA);
        let plain = decrypt_smime(&der, &own).expect("decrypt");
        assert_eq!(plain, content);
    }

    #[test]
    fn auth_enveloped_gcm_ec_roundtrip() {
        let cert = own_cert(FIXTURES.tim_ec.as_slice());
        let own = own_keys(FIXTURES.tim_ec.as_slice());
        let content = b"EC GCM body";
        let der = encrypt_smime(content, &[cert], OutgoingCipher::AuthEnvelopedAes256Gcm)
            .expect("encrypt");
        let plain = decrypt_smime(&der, &own).expect("decrypt");
        assert_eq!(plain, content);
    }

    #[test]
    fn legacy_cbc_roundtrip_rsa_and_ec() {
        for p12 in [FIXTURES.tim_rsa.as_slice(), FIXTURES.tim_ec.as_slice()] {
            let cert = own_cert(p12);
            let own = own_keys(p12);
            let content = b"legacy CBC body with padding needed here";
            let der = encrypt_smime(content, &[cert], OutgoingCipher::LegacyEnvelopedAes256Cbc)
                .expect("encrypt");
            let info = ContentInfo::from_der(&der).expect("content info");
            assert_eq!(info.content_type, oids::ID_ENVELOPED_DATA);
            let plain = decrypt_smime(&der, &own).expect("decrypt");
            assert_eq!(plain, content);
        }
    }

    #[test]
    fn wrong_key_cannot_decrypt() {
        let cert = own_cert(FIXTURES.tim_rsa.as_slice());
        let der = encrypt_smime(b"secret", &[cert], OutgoingCipher::AuthEnvelopedAes256Gcm)
            .expect("encrypt");
        let wrong_own = own_keys(FIXTURES.tim_ec.as_slice());
        assert!(decrypt_smime(&der, &wrong_own).is_none());
        assert!(decrypt_smime(&der, &[]).is_none());
    }

    #[test]
    fn tampered_gcm_tag_fails() {
        let cert = own_cert(FIXTURES.tim_rsa.as_slice());
        let own = own_keys(FIXTURES.tim_rsa.as_slice());
        let mut der = encrypt_smime(b"secret", &[cert], OutgoingCipher::AuthEnvelopedAes256Gcm)
            .expect("encrypt");
        // Flip a bit near the end (inside the mac field region).
        let last = der.len() - 1;
        der[last] ^= 0x01;
        assert!(decrypt_smime(&der, &own).is_none());
    }

    #[test]
    fn multi_recipient_roundtrip() {
        let rsa_cert = own_cert(FIXTURES.tim_rsa.as_slice());
        let ec_cert = own_cert(FIXTURES.tim_ec.as_slice());
        let rsa_own = own_keys(FIXTURES.tim_rsa.as_slice());
        let ec_own = own_keys(FIXTURES.tim_ec.as_slice());
        let content = b"for two recipients";
        let der = encrypt_smime(
            content,
            &[rsa_cert, ec_cert],
            OutgoingCipher::AuthEnvelopedAes256Gcm,
        )
        .expect("encrypt");
        assert_eq!(
            decrypt_smime(&der, &rsa_own).as_deref(),
            Some(content.as_slice())
        );
        assert_eq!(
            decrypt_smime(&der, &ec_own).as_deref(),
            Some(content.as_slice())
        );
    }
}
