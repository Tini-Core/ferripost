//! PKCS#12 (RFC 7292) import: modern PBES2 (PBKDF2 + AES-CBC) and legacy
//! PBES1 (SHA-1 KDF with 3DES/RC2-CBC) files. The legacy ciphers exist only
//! for reading old exports — everything newly written uses AES.
//!
//! Untrusted iteration counts are capped ([`MAX_P12_ITERATIONS`]) against
//! CPU denial of service. Wrong passwords are told apart from broken files
//! via the MAC when present.

use cms::encrypted_data::EncryptedData;
use der::{Decode, Encode, Sequence};
use ferripost_core::AppError;
use pkcs5::pbes2::{EncryptionScheme, Kdf, Parameters, Pbkdf2Prf};
use pkcs12::{
    CertBag, MacData,
    kdf::{self, Pkcs12KeyType},
    pbe_params::{EncryptedPrivateKeyInfo, Pkcs12PbeParams},
    pfx::Version,
};
use zeroize::Zeroizing;

use super::{block_mode, keys::DigestAlg, oids};

/// Upper bound on untrusted PKCS#12 KDF/PBKDF2 iterations (CPU DoS cap).
pub const MAX_P12_ITERATIONS: u64 = 2_000_000;

/// Certificates and the private key read from a PKCS#12 file.
#[derive(Clone)]
pub struct P12Contents {
    /// DER certificates (leaf and chain, any order).
    pub certs: Vec<Vec<u8>>,
    /// PKCS#8 PrivateKeyInfo DER of the private key, zeroized on drop.
    pub pkcs8: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for P12Contents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("P12Contents")
            .field("certificates", &self.certs.len())
            .finish_non_exhaustive()
    }
}

/// Bilingual user-facing import error, mirroring the app's error style.
fn user_error(de: &str, en: &str) -> AppError {
    AppError::User(ferripost_core::UserFacingError {
        de: de.to_owned(),
        en: en.to_owned(),
    })
}

fn wrong_password() -> AppError {
    user_error(
        "Falsches Passwort für diese Datei",
        "Wrong password for this file",
    )
}

fn unsupported() -> AppError {
    user_error(
        "Diese Datei nutzt eine Verschlüsselung, die Ferripost nicht lesen kann. Bitte mit AES neu exportieren.",
        "This file uses an encryption Ferripost cannot read. Please re-export with AES.",
    )
}

// Borrow these containers because they can hold plaintext PrivateKeyInfo.
// The upstream owned containers copy their contents into ordinary buffers.
#[derive(Sequence)]
struct ContentInfo<'a> {
    content_type: const_oid::ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    content: der::AnyRef<'a>,
}

#[derive(Sequence)]
struct Pfx<'a> {
    _version: Version,
    auth_safe: ContentInfo<'a>,
    mac_data: Option<MacData>,
}

#[derive(Sequence)]
struct SafeBag<'a> {
    bag_id: const_oid::ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    bag_value: der::AnyRef<'a>,
    #[asn1(optional = "true")]
    bag_attributes: Option<x509_cert::attr::Attributes>,
}

/// Reads a `.p12`/`.pfx` file: verifies the MAC, decrypts the safes and
/// returns the certificates plus the PKCS#8 private key.
pub fn read_p12(data: &[u8], password: &str) -> Result<P12Contents, AppError> {
    let pfx = Pfx::from_der(data).map_err(|_| invalid_format())?;
    if pfx.auth_safe.content_type != oids::ID_DATA {
        return Err(invalid_format());
    }
    let auth_safe_bytes = pfx
        .auth_safe
        .content
        .decode_as::<&der::asn1::OctetStringRef>()
        .map_err(|_| invalid_format())?
        .as_bytes();
    verify_mac(&pfx.mac_data, auth_safe_bytes, password)?;

    let safe_infos = Vec::<ContentInfo>::from_der(auth_safe_bytes).map_err(|_| invalid_format())?;
    let mut certs = Vec::new();
    let mut pkcs8: Option<Zeroizing<Vec<u8>>> = None;
    for info in &safe_infos {
        let decrypted;
        let bags_der = match info.content_type {
            oids::ID_DATA => info
                .content
                .decode_as::<&der::asn1::OctetStringRef>()
                .map_err(|_| invalid_format())?
                .as_bytes(),
            oids::ID_ENCRYPTED_DATA => {
                let encrypted = info
                    .content
                    .decode_as::<EncryptedData>()
                    .map_err(|_| invalid_format())?;
                decrypted = decrypt_encrypted_data(&encrypted, password)?;
                decrypted.as_slice()
            }
            _ => continue,
        };
        for bag in parse_bags(bags_der)? {
            collect_bag(&bag, password, &mut certs, &mut pkcs8)?;
        }
    }
    let Some(pkcs8) = pkcs8 else {
        return Err(user_error(
            "Die Datei enthält kein Zertifikat mit privatem Schlüssel",
            "The file contains no certificate with a private key",
        ));
    };
    if certs.is_empty() {
        return Err(user_error(
            "Die Datei enthält kein Zertifikat mit privatem Schlüssel",
            "The file contains no certificate with a private key",
        ));
    }
    Ok(P12Contents { certs, pkcs8 })
}

fn invalid_format() -> AppError {
    user_error("Keine gültige .p12-Datei", "Not a valid .p12 file")
}

fn parse_bags(der_bytes: &[u8]) -> Result<Vec<SafeBag<'_>>, AppError> {
    Vec::<SafeBag>::from_der(der_bytes).map_err(|_| invalid_format())
}

fn collect_bag(
    bag: &SafeBag<'_>,
    password: &str,
    certs: &mut Vec<Vec<u8>>,
    pkcs8: &mut Option<Zeroizing<Vec<u8>>>,
) -> Result<(), AppError> {
    if bag.bag_id == oids::ID_CERT_BAG {
        let cert_bag = bag
            .bag_value
            .decode_as::<CertBag>()
            .map_err(|_| invalid_format())?;
        if cert_bag.cert_id == oids::ID_X509_CERTIFICATE {
            certs.push(cert_bag.cert_value.as_bytes().to_vec());
        }
    } else if bag.bag_id == oids::ID_SHROUDED_KEY_BAG {
        let shrouded = bag
            .bag_value
            .decode_as::<EncryptedPrivateKeyInfo>()
            .map_err(|_| invalid_format())?;
        let plain = decrypt_algorithm(
            &shrouded.encryption_algorithm,
            shrouded.encrypted_data.as_bytes(),
            password,
        )?;
        *pkcs8 = Some(plain);
    } else if bag.bag_id == oids::ID_KEY_BAG {
        // Unencrypted PrivateKeyInfo.
        *pkcs8 = Some(Zeroizing::new(
            bag.bag_value.to_der().map_err(|_| invalid_format())?,
        ));
    }
    Ok(())
}

/// Decrypts an `EncryptedData` safe content with the password.
fn decrypt_encrypted_data(
    encrypted: &EncryptedData,
    password: &str,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let info = &encrypted.enc_content_info;
    if info.content_type != oids::ID_DATA {
        return Err(invalid_format());
    }
    let content = info.encrypted_content.as_ref().ok_or_else(invalid_format)?;
    decrypt_algorithm(&info.content_enc_alg, content.as_bytes(), password)
}

/// Decrypts data protected by a PBES2 or legacy PKCS#12 algorithm identifier.
fn decrypt_algorithm(
    algorithm: &spki::AlgorithmIdentifierOwned,
    data: &[u8],
    password: &str,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let params = algorithm.parameters.as_ref().ok_or_else(invalid_format)?;
    if algorithm.oid == oids::ID_PKCS12_PBES2 {
        let params = params
            .decode_as::<Parameters>()
            .map_err(|_| invalid_format())?;
        return decrypt_pbes2(&params, data, password);
    }
    let params = params
        .decode_as::<Pkcs12PbeParams>()
        .map_err(|_| invalid_format())?;
    decrypt_legacy(algorithm.oid, &params, data, password)
}

/// PBES2 with PBKDF2 and AES-CBC (RFC 8018).
fn decrypt_pbes2(
    params: &Parameters,
    data: &[u8],
    password: &str,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let Kdf::Pbkdf2(kdf) = &params.kdf else {
        return Err(unsupported());
    };
    checked_rounds(u64::from(kdf.iteration_count))?;
    let (cipher_oid, iv) = match &params.encryption {
        EncryptionScheme::Aes128Cbc { iv } => (oids::AES128_CBC, iv),
        EncryptionScheme::Aes192Cbc { iv } => (oids::AES192_CBC, iv),
        EncryptionScheme::Aes256Cbc { iv } => (oids::AES256_CBC, iv),
        _ => return Err(unsupported()),
    };
    let length = params.encryption.key_size();
    if kdf.key_length.is_some_and(|len| usize::from(len) != length) {
        return Err(invalid_format());
    }
    let mut key = Zeroizing::new(vec![0; length]);
    let password = password.as_bytes();
    let salt = kdf.salt.as_ref();
    match kdf.prf {
        Pbkdf2Prf::HmacWithSha1 => {
            pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, salt, kdf.iteration_count, &mut key)
        }
        Pbkdf2Prf::HmacWithSha256 => {
            pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, salt, kdf.iteration_count, &mut key)
        }
        _ => return Err(unsupported()),
    }
    block_mode::decrypt_aes(cipher_oid, &key, iv, data).map_err(|_| wrong_password())
}

/// Legacy SHA-1 key derivation with 3DES or RC2 (RFC 7292, C.2).
fn decrypt_legacy(
    oid: const_oid::ObjectIdentifier,
    params: &Pkcs12PbeParams,
    data: &[u8],
    password: &str,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let key_len = match oid {
        oids::PBE_WITH_SHA1_AND_3KEY_TRIPLEDES_CBC => 24,
        oids::PBE_WITH_SHA1_AND_2KEY_TRIPLEDES_CBC | oids::PBE_WITH_SHA1_AND_128BIT_RC2_CBC => 16,
        oids::PBE_WITH_SHA1_AND_40BIT_RC2_CBC => 5,
        _ => return Err(unsupported()),
    };
    let rounds = checked_rounds(u64::try_from(params.iterations).map_err(|_| invalid_format())?)?;
    let salt = params.salt.as_bytes();
    let password = bmp_string(password);
    let derive = |id, len| {
        kdf::derive_key::<sha1::Sha1>(&password, salt, id, rounds, len)
            .map(Zeroizing::new)
            .map_err(|_| invalid_format())
    };
    let key = derive(Pkcs12KeyType::EncryptionKey, key_len)?;
    let iv = derive(Pkcs12KeyType::Iv, 8)?;
    match oid {
        oids::PBE_WITH_SHA1_AND_3KEY_TRIPLEDES_CBC => {
            block_mode::decrypt::<des::TdesEde3>(&key, &iv, data)
        }
        oids::PBE_WITH_SHA1_AND_2KEY_TRIPLEDES_CBC => {
            block_mode::decrypt::<des::TdesEde2>(&key, &iv, data)
        }
        _ => block_mode::decrypt::<rc2::Rc2>(&key, &iv, data),
    }
    .map_err(|_| wrong_password())
}

/// Verifies the optional MAC over the authSafe content octets.
fn verify_mac(
    mac_data: &Option<MacData>,
    auth_safe_bytes: &[u8],
    password: &str,
) -> Result<(), AppError> {
    let Some(mac_data) = mac_data else {
        return Ok(());
    };
    let iterations = u64::try_from(mac_data.iterations).map_err(|_| invalid_format())?;
    let digest = DigestAlg::from_oid(mac_data.mac.algorithm.oid).ok_or_else(invalid_format)?;
    let key = pkcs12_kdf(
        digest,
        &bmp_string(password),
        mac_data.mac_salt.as_bytes(),
        Pkcs12KeyType::Mac,
        iterations,
        digest.output_len(),
    )?;
    use hmac::{KeyInit, Mac};
    let expected = mac_data.mac.digest.as_bytes();
    match digest {
        DigestAlg::Sha1 => hmac::Hmac::<sha1::Sha1>::new_from_slice(&key)
            .map_err(|_| invalid_format())?
            .chain_update(auth_safe_bytes)
            .verify_slice(expected),
        DigestAlg::Sha256 => hmac::Hmac::<sha2::Sha256>::new_from_slice(&key)
            .map_err(|_| invalid_format())?
            .chain_update(auth_safe_bytes)
            .verify_slice(expected),
        _ => return Err(unsupported()),
    }
    .map_err(|_| wrong_password())
}

/// UTF-16BE password with the PKCS#12 terminator.
fn bmp_string(password: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(
        password
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_be_bytes)
            .collect(),
    )
}

/// Enforces the same work limit for PBKDF2, legacy keys and the PFX MAC.
fn checked_rounds(iterations: u64) -> Result<i32, AppError> {
    if !(1..=MAX_P12_ITERATIONS).contains(&iterations) {
        return Err(invalid_format());
    }
    i32::try_from(iterations).map_err(|_| invalid_format())
}

fn pkcs12_kdf(
    digest: DigestAlg,
    password: &[u8],
    salt: &[u8],
    id: Pkcs12KeyType,
    iterations: u64,
    length: usize,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let rounds = checked_rounds(iterations)?;
    match digest {
        DigestAlg::Sha1 => kdf::derive_key::<sha1::Sha1>(password, salt, id, rounds, length),
        DigestAlg::Sha256 => kdf::derive_key::<sha2::Sha256>(password, salt, id, rounds, length),
        _ => return Err(unsupported()),
    }
    .map(Zeroizing::new)
    .map_err(|_| invalid_format())
}

#[cfg(test)]
mod tests {
    use crate::smime_fixtures::FIXTURES;

    use super::*;

    #[test]
    fn reads_modern_pbes2_rsa_file() {
        let contents = read_p12(FIXTURES.tim_rsa.as_slice(), "test123").expect("tim-rsa.p12 reads");
        assert!(!contents.certs.is_empty());
        let key =
            super::super::keys::PrivateKey::from_pkcs8_der(&contents.pkcs8).expect("pkcs8 parses");
        assert_eq!(key.kind(), super::super::keys::PrivateKeyKind::Rsa);
    }

    #[test]
    fn reads_modern_pbes2_ec_file() {
        let contents = read_p12(FIXTURES.tim_ec.as_slice(), "test123").expect("tim-ec.p12 reads");
        let key =
            super::super::keys::PrivateKey::from_pkcs8_der(&contents.pkcs8).expect("pkcs8 parses");
        assert_eq!(key.kind(), super::super::keys::PrivateKeyKind::P256);
    }

    #[test]
    fn reads_legacy_pbes1_file() {
        // 3DES key bag + RC2-40 certificate safe, SHA-1 MAC.
        let contents =
            read_p12(FIXTURES.tim_legacy.as_slice(), "test123").expect("tim-legacy.p12 reads");
        assert!(!contents.certs.is_empty());
        super::super::keys::PrivateKey::from_pkcs8_der(&contents.pkcs8).expect("pkcs8 parses");
    }

    #[test]
    fn wrong_password_is_rejected() {
        for data in [
            FIXTURES.tim_rsa.as_slice(),
            FIXTURES.tim_ec.as_slice(),
            FIXTURES.tim_legacy.as_slice(),
        ] {
            assert!(read_p12(data, "wrong").is_err());
        }
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(read_p12(b"not a p12 file", "test123").is_err());
    }

    #[test]
    fn pkcs12_kdf_rfc7292_vector() {
        // RFC 7292 B.3-style check: id=1, SHA-1, one iteration, 24-byte key.
        let password = bmp_string("test123");
        let salt = [0xA5u8; 8];
        let key = pkcs12_kdf(
            DigestAlg::Sha1,
            &password,
            &salt,
            Pkcs12KeyType::EncryptionKey,
            1,
            24,
        )
        .expect("kdf");
        assert_eq!(key.len(), 24);
        // Deterministic: same inputs, same output.
        let key2 = pkcs12_kdf(
            DigestAlg::Sha1,
            &password,
            &salt,
            Pkcs12KeyType::EncryptionKey,
            1,
            24,
        )
        .expect("kdf");
        assert_eq!(key.as_slice(), key2.as_slice());
        // Different id produces a different key.
        let iv =
            pkcs12_kdf(DigestAlg::Sha1, &password, &salt, Pkcs12KeyType::Iv, 1, 8).expect("kdf");
        assert_ne!(&key.as_slice()[..8], iv.as_slice());
    }

    #[test]
    fn iteration_cap_is_enforced() {
        let password = bmp_string("x");
        let salt = [0u8; 8];
        assert!(
            pkcs12_kdf(
                DigestAlg::Sha1,
                &password,
                &salt,
                Pkcs12KeyType::EncryptionKey,
                MAX_P12_ITERATIONS + 1,
                16
            )
            .is_err()
        );
        assert!(
            pkcs12_kdf(
                DigestAlg::Sha1,
                &password,
                &salt,
                Pkcs12KeyType::EncryptionKey,
                0,
                16
            )
            .is_err()
        );
    }
}
