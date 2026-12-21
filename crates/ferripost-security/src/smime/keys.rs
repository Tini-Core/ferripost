//! Asymmetric key handling for S/MIME: RSA (PKCS#1 v1.5 / OAEP key transport,
//! PKCS#1 v1.5 signatures) and NIST P-256/P-384 (ECDSA signatures, ECDH key
//! agreement per RFC 5753).
//!
//! Private keys are held as PKCS#8 DER in zeroizing memory (the same form the
//! certstore seals at rest) and parsed into concrete key objects only for the
//! duration of one operation. `Debug` never prints key material.

use std::time::SystemTime;

use der::Decode;
use ferripost_core::AppError;
use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};
use zeroize::Zeroizing;

use super::oids;

/// A public key extracted from a certificate's subjectPublicKeyInfo.
#[derive(Clone, Debug)]
pub enum PublicKey {
    Rsa(RsaPublicKey),
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
}

/// The algorithm of a private key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivateKeyKind {
    Rsa,
    P256,
    P384,
}

/// A private key: PKCS#8 DER in zeroizing memory. Parsed on demand.
pub struct PrivateKey {
    kind: PrivateKeyKind,
    pkcs8_der: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateKey")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl PrivateKey {
    /// Parses a PKCS#8 PrivateKeyInfo DER, detecting the algorithm.
    pub fn from_pkcs8_der(pkcs8_der: &[u8]) -> Result<Self, AppError> {
        use pkcs8::DecodePrivateKey;
        if RsaPrivateKey::from_pkcs8_der(pkcs8_der).is_ok() {
            return Ok(Self {
                kind: PrivateKeyKind::Rsa,
                pkcs8_der: Zeroizing::new(pkcs8_der.to_vec()),
            });
        }
        if p256::SecretKey::from_pkcs8_der(pkcs8_der).is_ok() {
            return Ok(Self {
                kind: PrivateKeyKind::P256,
                pkcs8_der: Zeroizing::new(pkcs8_der.to_vec()),
            });
        }
        if p384::SecretKey::from_pkcs8_der(pkcs8_der).is_ok() {
            return Ok(Self {
                kind: PrivateKeyKind::P384,
                pkcs8_der: Zeroizing::new(pkcs8_der.to_vec()),
            });
        }
        Err(AppError::InvalidInput)
    }

    /// The PKCS#8 DER encoding (secret — handle with care).
    pub fn pkcs8_der(&self) -> &[u8] {
        &self.pkcs8_der
    }

    pub fn kind(&self) -> PrivateKeyKind {
        self.kind
    }

    /// Runs `f` with the parsed RSA key.
    pub(crate) fn with_rsa<T>(
        &self,
        f: impl FnOnce(&RsaPrivateKey) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        use pkcs8::DecodePrivateKey;
        if self.kind != PrivateKeyKind::Rsa {
            return Err(AppError::InvalidInput);
        }
        let key =
            RsaPrivateKey::from_pkcs8_der(&self.pkcs8_der).map_err(|_| AppError::InvalidInput)?;
        f(&key)
    }

    /// Runs `f` with the parsed P-256 key.
    fn with_p256<T>(
        &self,
        f: impl FnOnce(&p256::SecretKey) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        use pkcs8::DecodePrivateKey;
        if self.kind != PrivateKeyKind::P256 {
            return Err(AppError::InvalidInput);
        }
        let key =
            p256::SecretKey::from_pkcs8_der(&self.pkcs8_der).map_err(|_| AppError::InvalidInput)?;
        f(&key)
    }

    /// Runs `f` with the parsed P-384 key.
    fn with_p384<T>(
        &self,
        f: impl FnOnce(&p384::SecretKey) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        use pkcs8::DecodePrivateKey;
        if self.kind != PrivateKeyKind::P384 {
            return Err(AppError::InvalidInput);
        }
        let key =
            p384::SecretKey::from_pkcs8_der(&self.pkcs8_der).map_err(|_| AppError::InvalidInput)?;
        f(&key)
    }

    /// The public key belonging to this private key, as SPKI DER (leaf matching).
    pub fn public_key_der(&self) -> Result<Vec<u8>, AppError> {
        use der::Encode;
        let spki = match self.kind {
            PrivateKeyKind::Rsa => self.with_rsa(|key| {
                spki::SubjectPublicKeyInfoOwned::from_key(&key.to_public_key())
                    .map_err(|_| AppError::InvalidInput)
            })?,
            PrivateKeyKind::P256 => self.with_p256(|key| {
                spki::SubjectPublicKeyInfoOwned::from_key(&key.public_key())
                    .map_err(|_| AppError::InvalidInput)
            })?,
            PrivateKeyKind::P384 => self.with_p384(|key| {
                spki::SubjectPublicKeyInfoOwned::from_key(&key.public_key())
                    .map_err(|_| AppError::InvalidInput)
            })?,
        };
        spki.to_der().map_err(|_| AppError::InvalidInput)
    }

    /// The public key belonging to this private key.
    pub fn public_key(&self) -> Result<PublicKey, AppError> {
        let der = self.public_key_der()?;
        public_key_from_spki_der(&der)
    }
}

/// Which digest a signature algorithm OID names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl DigestAlg {
    pub fn from_oid(oid: const_oid::ObjectIdentifier) -> Option<Self> {
        match oid {
            o if o == oids::ID_SHA1 => Some(Self::Sha1),
            o if o == oids::ID_SHA256 => Some(Self::Sha256),
            o if o == oids::ID_SHA384 => Some(Self::Sha384),
            o if o == oids::ID_SHA512 => Some(Self::Sha512),
            _ => None,
        }
    }

    pub fn oid(self) -> const_oid::ObjectIdentifier {
        match self {
            Self::Sha1 => oids::ID_SHA1,
            Self::Sha256 => oids::ID_SHA256,
            Self::Sha384 => oids::ID_SHA384,
            Self::Sha512 => oids::ID_SHA512,
        }
    }

    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => sha1::Sha1::digest(data).to_vec(),
            Self::Sha256 => Sha256::digest(data).to_vec(),
            Self::Sha384 => Sha384::digest(data).to_vec(),
            Self::Sha512 => Sha512::digest(data).to_vec(),
        }
    }

    pub fn output_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }
}

/// Extracts the public key from a subjectPublicKeyInfo DER structure.
pub fn public_key_from_spki_der(spki_der: &[u8]) -> Result<PublicKey, AppError> {
    let spki =
        spki::SubjectPublicKeyInfoOwned::from_der(spki_der).map_err(|_| AppError::InvalidInput)?;
    public_key_from_spki(&spki)
}

/// Extracts the public key from a parsed subjectPublicKeyInfo.
pub fn public_key_from_spki(spki: &spki::SubjectPublicKeyInfoOwned) -> Result<PublicKey, AppError> {
    use rsa::pkcs1::DecodeRsaPublicKey;
    let alg = &spki.algorithm;
    let key_bytes = spki.subject_public_key.raw_bytes();
    if alg.oid == oids::RSA_ENCRYPTION {
        let key = RsaPublicKey::from_pkcs1_der(key_bytes).map_err(|_| AppError::InvalidInput)?;
        return Ok(PublicKey::Rsa(key));
    }
    if alg.oid == oids::EC_PUBLIC_KEY {
        let curve = alg
            .parameters
            .as_ref()
            .and_then(|p| p.decode_as::<const_oid::ObjectIdentifier>().ok())
            .ok_or(AppError::InvalidInput)?;
        if curve == oids::SECP256R1 {
            let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
                .map_err(|_| AppError::InvalidInput)?;
            return Ok(PublicKey::P256(key));
        }
        if curve == oids::SECP384R1 {
            let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(key_bytes)
                .map_err(|_| AppError::InvalidInput)?;
            return Ok(PublicKey::P384(key));
        }
    }
    Err(AppError::InvalidInput)
}

/// Verifies a signature over `data` (certificate TBS or CMS signed attrs).
/// `sig_alg` is the signatureAlgorithm OID.
pub fn verify_signature(
    public: &PublicKey,
    sig_alg: const_oid::ObjectIdentifier,
    data: &[u8],
    signature: &[u8],
) -> Result<(), AppError> {
    match public {
        PublicKey::Rsa(key) => {
            let digest_alg = rsa_digest_for(sig_alg).ok_or(AppError::InvalidInput)?;
            let hashed = digest_alg.digest(data);
            let scheme = match digest_alg {
                DigestAlg::Sha1 => Pkcs1v15Sign::new::<sha1::Sha1>(),
                DigestAlg::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
                DigestAlg::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
                DigestAlg::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
            };
            key.verify(scheme, &hashed, signature)
                .map_err(|_| AppError::InvalidInput)
        }
        PublicKey::P256(key) => {
            if sig_alg != oids::ECDSA_WITH_SHA256 {
                return Err(AppError::InvalidInput);
            }
            use p256::ecdsa::signature::Verifier;
            let sig =
                p256::ecdsa::Signature::from_der(signature).map_err(|_| AppError::InvalidInput)?;
            key.verify(data, &sig).map_err(|_| AppError::InvalidInput)
        }
        PublicKey::P384(key) => {
            let sig =
                p384::ecdsa::Signature::from_der(signature).map_err(|_| AppError::InvalidInput)?;
            if sig_alg == oids::ECDSA_WITH_SHA256 {
                use p384::ecdsa::signature::hazmat::PrehashVerifier;
                key.verify_prehash(&Sha256::digest(data), &sig)
                    .map_err(|_| AppError::InvalidInput)
            } else if sig_alg == oids::ECDSA_WITH_SHA384 {
                use p384::ecdsa::signature::Verifier;
                key.verify(data, &sig).map_err(|_| AppError::InvalidInput)
            } else {
                Err(AppError::InvalidInput)
            }
        }
    }
}

/// The digest an RSA signature algorithm OID implies (PKCS#1 v1.5).
fn rsa_digest_for(sig_alg: const_oid::ObjectIdentifier) -> Option<DigestAlg> {
    match sig_alg {
        o if o == oids::SHA1_WITH_RSA => Some(DigestAlg::Sha1),
        o if o == oids::SHA256_WITH_RSA => Some(DigestAlg::Sha256),
        o if o == oids::SHA384_WITH_RSA => Some(DigestAlg::Sha384),
        o if o == oids::SHA512_WITH_RSA => Some(DigestAlg::Sha512),
        _ => None,
    }
}

/// The CMS signatureAlgorithm OID for a private key signing with SHA-256.
pub fn cms_signature_algorithm_oid(kind: PrivateKeyKind) -> const_oid::ObjectIdentifier {
    match kind {
        PrivateKeyKind::Rsa => oids::SHA256_WITH_RSA,
        PrivateKeyKind::P256 => oids::ECDSA_WITH_SHA256,
        PrivateKeyKind::P384 => oids::ECDSA_WITH_SHA256,
    }
}

/// Signs `data` with SHA-256 (RSA: PKCS#1 v1.5; EC: ECDSA over the matching hash).
pub fn sign_sha256(private: &PrivateKey, data: &[u8]) -> Result<Vec<u8>, AppError> {
    match private.kind() {
        PrivateKeyKind::Rsa => private.with_rsa(|key| {
            let hashed = Sha256::digest(data);
            key.sign(Pkcs1v15Sign::new::<Sha256>(), &hashed)
                .map_err(|_| AppError::Unavailable)
        }),
        PrivateKeyKind::P256 => private.with_p256(|key| {
            use p256::ecdsa::signature::Signer;
            let signing = p256::ecdsa::SigningKey::from(key);
            let sig: p256::ecdsa::Signature = signing.sign(data);
            Ok(sig.to_der().as_bytes().to_vec())
        }),
        PrivateKeyKind::P384 => private.with_p384(|key| {
            use p384::ecdsa::signature::hazmat::PrehashSigner;
            let signing = p384::ecdsa::SigningKey::from(key);
            let sig: p384::ecdsa::Signature = signing
                .sign_prehash(&Sha256::digest(data))
                .map_err(|_| AppError::Unavailable)?;
            Ok(sig.to_der().as_bytes().to_vec())
        }),
    }
}

/// RSA key transport encryption of a content-encryption key.
pub fn rsa_encrypt_key(
    public: &RsaPublicKey,
    cek: &[u8],
    oaep_sha256: bool,
) -> Result<Vec<u8>, AppError> {
    let mut rng = rand::rng();
    if oaep_sha256 {
        public
            .encrypt(&mut rng, rsa::Oaep::<Sha256>::new(), cek)
            .map_err(|_| AppError::Unavailable)
    } else {
        public
            .encrypt(&mut rng, Pkcs1v15Encrypt, cek)
            .map_err(|_| AppError::Unavailable)
    }
}

/// RSA key transport decryption of a content-encryption key.
pub fn rsa_decrypt_key(
    private: &PrivateKey,
    encrypted: &[u8],
    oaep_sha256: bool,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    private.with_rsa(|key| {
        let mut rng = rand::rng();
        let plain = if oaep_sha256 {
            key.decrypt_blinded(&mut rng, rsa::Oaep::<Sha256>::new(), encrypted)
        } else {
            key.decrypt_blinded(&mut rng, Pkcs1v15Encrypt, encrypted)
        }
        .map_err(|_| AppError::InvalidInput)?;
        Ok(Zeroizing::new(plain))
    })
}

/// The named curve of an EC public key, as its OID.
pub fn ec_curve_oid(public: &PublicKey) -> Option<const_oid::ObjectIdentifier> {
    match public {
        PublicKey::P256(_) => Some(oids::SECP256R1),
        PublicKey::P384(_) => Some(oids::SECP384R1),
        PublicKey::Rsa(_) => None,
    }
}

/// The uncompressed SEC1 point of an EC public key.
pub fn ec_public_point(public: &PublicKey) -> Option<Vec<u8>> {
    match public {
        PublicKey::P256(key) => Some(p256::PublicKey::from(key).to_sec1_bytes().to_vec()),
        PublicKey::P384(key) => Some(p384::PublicKey::from(key).to_sec1_bytes().to_vec()),
        PublicKey::Rsa(_) => None,
    }
}

/// Shared secret, ephemeral public point, and curve OID from ECDH.
pub type EcdhEphemeral = (Zeroizing<Vec<u8>>, Vec<u8>, const_oid::ObjectIdentifier);

/// ECDH ephemeral-static key agreement (RFC 5753): returns the shared secret Z,
/// the ephemeral public point to send as originator key, and the curve OID.
pub fn ecdh_ephemeral(recipient: &PublicKey) -> Result<EcdhEphemeral, AppError> {
    use p256::elliptic_curve::Generate as _;
    match recipient {
        PublicKey::P256(key) => {
            let ephemeral = p256::ecdh::EphemeralSecret::generate();
            let public_point = ephemeral.public_key().to_sec1_bytes().to_vec();
            let shared = ephemeral.diffie_hellman(&p256::PublicKey::from(key));
            Ok((
                Zeroizing::new(shared.raw_secret_bytes().to_vec()),
                public_point,
                oids::SECP256R1,
            ))
        }
        PublicKey::P384(key) => {
            let ephemeral = p384::ecdh::EphemeralSecret::generate();
            let public_point = ephemeral.public_key().to_sec1_bytes().to_vec();
            let shared = ephemeral.diffie_hellman(&p384::PublicKey::from(key));
            Ok((
                Zeroizing::new(shared.raw_secret_bytes().to_vec()),
                public_point,
                oids::SECP384R1,
            ))
        }
        PublicKey::Rsa(_) => Err(AppError::InvalidInput),
    }
}

/// ECDH with the own static private key and the sender's ephemeral point.
pub fn ecdh_static(
    private: &PrivateKey,
    ephemeral_point: &[u8],
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    match private.kind() {
        PrivateKeyKind::P256 => private.with_p256(|key| {
            let public = p256::PublicKey::from_sec1_bytes(ephemeral_point)
                .map_err(|_| AppError::InvalidInput)?;
            let shared = p256::ecdh::diffie_hellman(key.to_nonzero_scalar(), public.as_affine());
            Ok(Zeroizing::new(shared.raw_secret_bytes().to_vec()))
        }),
        PrivateKeyKind::P384 => private.with_p384(|key| {
            let public = p384::PublicKey::from_sec1_bytes(ephemeral_point)
                .map_err(|_| AppError::InvalidInput)?;
            let shared = p384::ecdh::diffie_hellman(key.to_nonzero_scalar(), public.as_affine());
            Ok(Zeroizing::new(shared.raw_secret_bytes().to_vec()))
        }),
        PrivateKeyKind::Rsa => Err(AppError::InvalidInput),
    }
}

/// ANSI X9.63 key derivation for CMS key agreement (RFC 5753).
pub fn x963_kdf(
    digest: DigestAlg,
    secret: &[u8],
    shared_info: &[u8],
    length: usize,
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    use ansi_x963_kdf::derive_key_into;

    let mut key = Zeroizing::new(vec![0; length]);
    match digest {
        DigestAlg::Sha1 => derive_key_into::<sha1::Sha1>(secret, shared_info, &mut key),
        DigestAlg::Sha256 => derive_key_into::<Sha256>(secret, shared_info, &mut key),
        DigestAlg::Sha384 => derive_key_into::<Sha384>(secret, shared_info, &mut key),
        DigestAlg::Sha512 => derive_key_into::<Sha512>(secret, shared_info, &mut key),
    }
    .map_err(|_| AppError::InvalidInput)?;
    Ok(key)
}

/// RFC 3394 AES key wrap with a 128-, 192- or 256-bit KEK.
pub fn aes_key_wrap(kek: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, AppError> {
    use aes_kw::{IV_LEN, KeyInit, KwAes128, KwAes192, KwAes256};

    if plaintext.len() < 2 * IV_LEN {
        return Err(AppError::InvalidInput);
    }
    let mut wrapped = vec![0; plaintext.len() + IV_LEN];
    match kek.len() {
        16 => KwAes128::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .wrap_key(plaintext, &mut wrapped),
        24 => KwAes192::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .wrap_key(plaintext, &mut wrapped),
        32 => KwAes256::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .wrap_key(plaintext, &mut wrapped),
        _ => return Err(AppError::InvalidInput),
    }
    .map_err(|_| AppError::InvalidInput)?;
    Ok(wrapped)
}

/// RFC 3394 AES key unwrap with integrity verification.
pub fn aes_key_unwrap(kek: &[u8], ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, AppError> {
    use aes_kw::{IV_LEN, KeyInit, KwAes128, KwAes192, KwAes256};

    if ciphertext.len() < 3 * IV_LEN {
        return Err(AppError::InvalidInput);
    }
    let mut plaintext = Zeroizing::new(vec![0; ciphertext.len() - IV_LEN]);
    match kek.len() {
        16 => KwAes128::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .unwrap_key(ciphertext, &mut plaintext),
        24 => KwAes192::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .unwrap_key(ciphertext, &mut plaintext),
        32 => KwAes256::new_from_slice(kek)
            .map_err(|_| AppError::InvalidInput)?
            .unwrap_key(ciphertext, &mut plaintext),
        _ => return Err(AppError::InvalidInput),
    }
    .map_err(|_| AppError::InvalidInput)?;
    Ok(plaintext)
}

/// ECC-CMS-SharedInfo (RFC 5753) for the KDF: wrap algorithm + key length.
pub fn ecc_cms_shared_info(
    wrap_alg_oid: const_oid::ObjectIdentifier,
    wrap_key_bits: u32,
    ukm: Option<&[u8]>,
) -> Result<Vec<u8>, AppError> {
    use der::asn1::OctetStringRef;
    use der::{Encode, Sequence};

    #[derive(Sequence)]
    struct SharedInfo<'a> {
        wrap_algorithm: spki::AlgorithmIdentifierRef<'a>,
        #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
        ukm: Option<&'a OctetStringRef>,
        #[asn1(context_specific = "2", tag_mode = "EXPLICIT")]
        key_length: &'a OctetStringRef,
    }

    let algorithm = spki::AlgorithmIdentifierRef {
        oid: wrap_alg_oid,
        parameters: None,
    };
    let bits = wrap_key_bits.to_be_bytes();
    let info = SharedInfo {
        wrap_algorithm: algorithm,
        ukm: ukm
            .map(OctetStringRef::new)
            .transpose()
            .map_err(|_| AppError::InvalidInput)?,
        key_length: OctetStringRef::new(&bits).map_err(|_| AppError::InvalidInput)?,
    };
    info.to_der().map_err(|_| AppError::InvalidInput)
}

/// Current time as a CMS `GeneralizedTime` (post-2049 safe).
pub fn generalized_time_now(now: SystemTime) -> Result<der::asn1::GeneralizedTime, AppError> {
    der::asn1::GeneralizedTime::from_system_time(now).map_err(|_| AppError::InvalidInput)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_key_wrap_rfc3394_vector() {
        // RFC 3394, 4.1: wrap 128 bits of key data with a 128-bit KEK.
        let kek = hex::decode("000102030405060708090A0B0C0D0E0F").expect("hex");
        let plain = hex::decode("00112233445566778899AABBCCDDEEFF").expect("hex");
        let wrapped = aes_key_wrap(&kek, &plain).expect("wrap");
        assert_eq!(
            hex::encode_upper(&wrapped),
            "1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5"
        );
        let unwrapped = aes_key_unwrap(&kek, &wrapped).expect("unwrap");
        assert_eq!(unwrapped.as_slice(), plain.as_slice());
        // Tampering must fail the integrity check.
        let mut bad = wrapped.clone();
        bad[0] ^= 1;
        assert!(aes_key_unwrap(&kek, &bad).is_err());
    }

    #[test]
    fn rsa_oaep_roundtrip() {
        let mut rng = rand::rng();
        let rsa_key = RsaPrivateKey::new(&mut rng, 2048).expect("key");
        use pkcs8::EncodePrivateKey;
        let pkcs8 = rsa_key.to_pkcs8_der().expect("pkcs8");
        let private = PrivateKey::from_pkcs8_der(pkcs8.as_bytes()).expect("private");
        let public = match private.public_key().expect("public") {
            PublicKey::Rsa(key) => key,
            _ => panic!("rsa key expected"),
        };
        let cek = [7u8; 32];
        let encrypted = rsa_encrypt_key(&public, &cek, true).expect("encrypt");
        let decrypted = rsa_decrypt_key(&private, &encrypted, true).expect("decrypt");
        assert_eq!(decrypted.as_slice(), &cek);
        let encrypted_v15 = rsa_encrypt_key(&public, &cek, false).expect("encrypt v15");
        let decrypted_v15 = rsa_decrypt_key(&private, &encrypted_v15, false).expect("decrypt v15");
        assert_eq!(decrypted_v15.as_slice(), &cek);
    }

    #[test]
    fn ecdsa_sign_verify_roundtrip() {
        use p256::elliptic_curve::Generate as _;
        let secret = p256::SecretKey::generate();
        use pkcs8::EncodePrivateKey;
        let pkcs8 = secret.to_pkcs8_der().expect("pkcs8");
        let private = PrivateKey::from_pkcs8_der(pkcs8.as_bytes()).expect("private");
        let public = private.public_key().expect("public");
        let data = b"hello smime";
        let sig = sign_sha256(&private, data).expect("sign");
        verify_signature(&public, oids::ECDSA_WITH_SHA256, data, &sig).expect("verify");
        assert!(verify_signature(&public, oids::ECDSA_WITH_SHA256, b"other", &sig).is_err());
    }

    #[test]
    fn p384_cms_signing_is_explicit_sha256() {
        use p384::elliptic_curve::Generate as _;
        let secret = p384::SecretKey::generate();
        use pkcs8::EncodePrivateKey;
        let pkcs8 = secret.to_pkcs8_der().expect("pkcs8");
        let private = PrivateKey::from_pkcs8_der(pkcs8.as_bytes()).expect("private");
        let public = private.public_key().expect("public");
        let data = b"hello p384";
        let sig = sign_sha256(&private, data).expect("sign");
        verify_signature(&public, oids::ECDSA_WITH_SHA256, data, &sig).expect("verify");
        assert!(verify_signature(&public, oids::ECDSA_WITH_SHA256, b"other", &sig).is_err());
    }

    #[test]
    fn ecdh_both_directions_agree() {
        use p256::elliptic_curve::Generate as _;
        let secret = p256::SecretKey::generate();
        use pkcs8::EncodePrivateKey;
        let pkcs8 = secret.to_pkcs8_der().expect("pkcs8");
        let private = PrivateKey::from_pkcs8_der(pkcs8.as_bytes()).expect("private");
        let recipient = private.public_key().expect("public");
        let (z_sender, ephemeral_point, _) = ecdh_ephemeral(&recipient).expect("ephemeral");
        let z_recipient = ecdh_static(&private, &ephemeral_point).expect("static");
        assert_eq!(z_sender.as_slice(), z_recipient.as_slice());
    }

    #[test]
    fn x963_kdf_matches_rfc5753_shape() {
        let z = [0u8; 32];
        let info = b"shared";
        let out = x963_kdf(DigestAlg::Sha256, &z, info, 32).expect("derive key");
        assert_eq!(out.len(), 32);
        let out2 = x963_kdf(DigestAlg::Sha256, &z, info, 64).expect("derive key");
        assert_eq!(&out2[..32], out.as_slice());
    }
}
