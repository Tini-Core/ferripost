//! Incoming OpenPGP: PGP/MIME, detached multipart signatures and inline PGP.
//!
//! Cryptographic failures are data, not panics: callers receive an honest
//! failed/unknown/invalid verdict and can still display the outer headers.

use std::io::Read as _;
use std::time::SystemTime;

use mail_parser::{Header, Message as MimeMessage};
use pgp::composed::{
    CleartextSignedMessage, Deserializable, DetachedSignature, Message, SignedPublicKey,
    SignedSecretKey,
};
use pgp::packet::Signature;
use pgp::types::{KeyDetails, Password};

use crate::mime;
use crate::security_types::SignatureResult;
use crate::vault::SecretVault;

use super::keystore::{
    self, PeerKeySource, PgpKeyStore, fingerprint_hex, key_addresses, unlocked_own_keys,
    upsert_peer_key, verification_keys_for,
};

/// Largest armored message accepted by the incoming parser.
pub const MAX_ARMORED_BYTES: usize = 25 * 1024 * 1024;
/// Largest decrypted literal accepted before streaming verification.
pub const MAX_DECRYPTED_BYTES: usize = 25 * 1024 * 1024;

/// Inputs needed while reading one message. `sender_domain_verified` is an
/// authentication result from the mail provider, not a property of the
/// OpenPGP header itself.
pub struct PgpIncoming<'a> {
    pub store: &'a dyn PgpKeyStore,
    pub vault: &'a dyn SecretVault,
    pub sender_domain_verified: bool,
    pub now: SystemTime,
}

/// Decrypted OpenPGP data and its signature verdict.
pub struct PgpDecrypted {
    pub data: Vec<u8>,
    pub signature: SignatureResult,
}

/// The result of processing a PGP/MIME or inline message.
pub struct PgpProcessResult {
    /// A complete message suitable for the normal MIME parser.
    pub source: Vec<u8>,
    /// The decrypted inner entity (or inline plaintext).
    pub inner_mime: Vec<u8>,
    pub protected_subject: Option<String>,
    pub signature: SignatureResult,
}

impl PgpIncoming<'_> {
    /// Keys that may verify this sender. Autocrypt is imported only after the
    /// caller has authenticated the sender domain; this is deliberately a
    /// separate gate from key parsing and signature verification.
    pub fn verification_keys(
        &self,
        from_addr: Option<&str>,
        fields: &[Header<'_>],
    ) -> Vec<SignedPublicKey> {
        let mut keys = verification_keys_for(self.store, from_addr);
        if let Some(key) = import_autocrypt(
            self.store,
            fields,
            from_addr,
            self.now,
            self.sender_domain_verified,
        ) {
            keys.push(key);
        }
        keys
    }

    /// Decrypts one armored message with all usable own keys. Verification
    /// keys are supplied by [`Self::verification_keys`].
    pub fn decrypt_armored(
        &self,
        armored: &str,
        from_addr: Option<&str>,
        fields: &[Header<'_>],
    ) -> Option<PgpDecrypted> {
        if armored.len() > MAX_ARMORED_BYTES || !armored.contains("-----BEGIN PGP MESSAGE-----") {
            return None;
        }
        let own = unlocked_own_keys(self.store, self.vault);
        if own.is_empty() {
            return None;
        }
        let (message, _) = Message::from_armor(armored.as_bytes()).ok()?;
        let passwords: Vec<Password> = own
            .iter()
            .map(|(_, passphrase)| Password::from(passphrase.as_str()))
            .collect();
        let password_refs: Vec<&Password> = passwords.iter().collect();
        let key_refs: Vec<&SignedSecretKey> = own.iter().map(|(key, _)| key).collect();
        let mut decrypted = message.decrypt_with_keys(password_refs, key_refs).ok()?;
        if decrypted.is_compressed() {
            decrypted = decrypted.decompress().ok()?;
        }
        let data = read_limited(&mut decrypted, MAX_DECRYPTED_BYTES)?;
        let verification = self.verification_keys(from_addr, fields);
        let signature = evaluate_message(&decrypted, &verification, from_addr);
        Some(PgpDecrypted { data, signature })
    }
}

/// Reads at most `limit + 1` bytes, rejecting an oversized literal before it
/// can grow without bound. The message is fully consumed on success, which is
/// required by rPGP before signature verification.
fn read_limited(message: &mut Message<'_>, limit: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut limited = message.take(u64::try_from(limit).ok()?.saturating_add(1));
    limited.read_to_end(&mut out).ok()?;
    (out.len() <= limit).then_some(out)
}

/// Imports exactly one Autocrypt header for the sender, but only when
/// `sender_domain_verified` is true. Multiple matching headers are ignored as
/// required by Autocrypt Level 1.
pub fn import_autocrypt(
    store: &dyn PgpKeyStore,
    fields: &[Header<'_>],
    from_addr: Option<&str>,
    now: SystemTime,
    sender_domain_verified: bool,
) -> Option<SignedPublicKey> {
    if !sender_domain_verified {
        return None;
    }
    let from = from_addr?.to_ascii_lowercase();
    let matching: Vec<_> = fields
        .iter()
        .filter(|field| field.name.as_str().eq_ignore_ascii_case("autocrypt"))
        .filter_map(|field| mime::parse_autocrypt_header(field.value.as_text()?))
        .filter(|header| header.addr == from)
        .collect();
    if matching.len() != 1 {
        return None;
    }
    let header = matching.first()?;
    let key = keystore::parse_public_key(&header.keydata).ok()?;
    upsert_peer_key(
        store,
        &from,
        &key,
        PeerKeySource::Autocrypt,
        header.prefer_encrypt_mutual,
        now,
    )?;
    Some(key)
}

/// Decrypts a complete `multipart/encrypted` PGP/MIME message.
pub fn decrypt_pgp_mime(
    source: &[u8],
    incoming: &PgpIncoming<'_>,
    from_addr: Option<&str>,
) -> Option<PgpProcessResult> {
    decrypt_parsed_mime(&mime::parse(source)?, incoming, from_addr)
}

pub(crate) fn decrypt_parsed_mime(
    outer: &MimeMessage<'_>,
    incoming: &PgpIncoming<'_>,
    from_addr: Option<&str>,
) -> Option<PgpProcessResult> {
    let root = outer.root_part();
    if !mime::media_is(root, "multipart", "encrypted")
        || !mime::param_is(root, "protocol", "application/pgp-encrypted")
    {
        return None;
    }
    let (_, version, payload) = mime::multipart_pair(outer)?;
    if !mime::media_is(version, "application", "pgp-encrypted")
        || !std::str::from_utf8(mime::payload(version)?)
            .ok()?
            .trim()
            .eq_ignore_ascii_case("Version: 1")
    {
        return None;
    }
    let armored = std::str::from_utf8(mime::payload(payload)?).ok()?;
    let decrypted = incoming.decrypt_armored(armored, from_addr, outer.headers())?;

    // Verify a nested detached signature when the OpenPGP message was unsigned.
    let mut signature = decrypted.signature;
    if signature.status == crate::security_types::SignatureStatus::None
        && let Some(inner) = mime::parse(&decrypted.data)
        && mime::media_is(inner.root_part(), "multipart", "signed")
        && mime::param_is(inner.root_part(), "protocol", "application/pgp-signature")
    {
        signature = verify_pgp_multipart_signed(
            &inner,
            &incoming.verification_keys(from_addr, outer.headers()),
            from_addr,
        );
    }
    let built = mime::build_decrypted_message(outer, &decrypted.data);
    Some(PgpProcessResult {
        source: built.source,
        inner_mime: decrypted.data,
        protected_subject: built.protected_subject,
        signature,
    })
}

/// Verifies an RFC 3156 detached signature over the exact first MIME part,
/// using the one canonical root parser for the trust-relevant shape.
pub fn verify_pgp_multipart_signed(
    message: &MimeMessage<'_>,
    verification_keys: &[SignedPublicKey],
    from_addr: Option<&str>,
) -> SignatureResult {
    let Some(structure) = mime::parse_root_mime_structure(message.raw_message()) else {
        return SignatureResult::invalid();
    };
    if structure.protocol != mime::RootSignedProtocol::PgpSignature {
        return SignatureResult::invalid();
    }
    let Ok((signature, _)) =
        DetachedSignature::from_reader_single(structure.signature_payload.as_slice())
    else {
        return SignatureResult::invalid();
    };
    evaluate_detached(
        &signature,
        &mime::to_crlf(structure.signed_wire),
        verification_keys,
        from_addr,
    )
}

/// Handles a body consisting solely of an inline armored PGP message or a
/// cleartext-signed message. Mixed content is deliberately not interpreted.
pub fn handle_inline_pgp(
    source: &[u8],
    incoming: &PgpIncoming<'_>,
    from_addr: Option<&str>,
) -> Option<PgpProcessResult> {
    handle_inline_message(&mime::parse(source)?, incoming, from_addr)
}

pub(crate) fn handle_inline_message(
    message: &MimeMessage<'_>,
    incoming: &PgpIncoming<'_>,
    from_addr: Option<&str>,
) -> Option<PgpProcessResult> {
    let fields = message.headers();
    let body = mime::payload(message.root_part())?;
    let trimmed = std::str::from_utf8(body).ok()?.trim();
    if trimmed.starts_with("-----BEGIN PGP MESSAGE-----")
        && trimmed.ends_with("-----END PGP MESSAGE-----")
    {
        let decrypted = incoming.decrypt_armored(trimmed, from_addr, fields)?;
        return Some(PgpProcessResult {
            source: decrypted.data.clone(),
            inner_mime: decrypted.data,
            protected_subject: None,
            signature: decrypted.signature,
        });
    }
    if trimmed.starts_with("-----BEGIN PGP SIGNED MESSAGE-----")
        && trimmed.ends_with("-----END PGP SIGNATURE-----")
    {
        let (message, _) = CleartextSignedMessage::from_string(trimmed).ok()?;
        let keys = incoming.verification_keys(from_addr, fields);
        let signature = evaluate_cleartext(&message, &keys, from_addr);
        let data = message.signed_text().into_bytes();
        return Some(PgpProcessResult {
            source: data.clone(),
            inner_mime: data,
            protected_subject: None,
            signature,
        });
    }
    None
}

/// Evaluates a decrypted rPGP message after its literal has been consumed.
fn evaluate_message(
    message: &Message<'_>,
    keys: &[SignedPublicKey],
    from_addr: Option<&str>,
) -> SignatureResult {
    if !message.is_signed() {
        return SignatureResult::none();
    }
    let Message::Signed { reader, .. } = message else {
        return SignatureResult::invalid();
    };
    let Ok(Some(signature)) = reader.signature(0) else {
        return SignatureResult::invalid();
    };
    evaluate_with_issuer(keys, signature, from_addr, |key| {
        message.verify(key).is_ok()
    })
}

fn evaluate_detached(
    signature: &DetachedSignature,
    content: &[u8],
    keys: &[SignedPublicKey],
    from_addr: Option<&str>,
) -> SignatureResult {
    evaluate_with_issuer(keys, &signature.signature, from_addr, |key| {
        signature.verify(key, content).is_ok()
    })
}

fn evaluate_cleartext(
    message: &CleartextSignedMessage,
    keys: &[SignedPublicKey],
    from_addr: Option<&str>,
) -> SignatureResult {
    let Some(signature) = message.signatures().first() else {
        return SignatureResult::invalid();
    };
    evaluate_with_issuer(keys, signature, from_addr, |key| {
        message.verify(key).is_ok()
    })
}

/// Runs verification only for keys named by the signature's issuer
/// subpackets. If no key matches, the signature is unknown rather than bad.
fn evaluate_with_issuer(
    keys: &[SignedPublicKey],
    signature: &Signature,
    from_addr: Option<&str>,
    verify: impl Fn(&SignedPublicKey) -> bool,
) -> SignatureResult {
    if keys.is_empty() {
        return SignatureResult::unknown_key();
    }
    let mut matching_key = false;
    for key in keys {
        if !key_matches_issuer(key, signature) {
            continue;
        }
        matching_key = true;
        if verify(key) {
            return signature_for_key(key, from_addr);
        }
    }
    if matching_key {
        SignatureResult::invalid()
    } else {
        SignatureResult::unknown_key()
    }
}

fn key_matches_issuer(key: &SignedPublicKey, signature: &Signature) -> bool {
    key_details_match(key, signature)
        || key
            .public_subkeys
            .iter()
            .any(|subkey| key_details_match(subkey, signature))
}

fn key_details_match(key: &impl KeyDetails, signature: &Signature) -> bool {
    let issuer_ids = signature.issuer_key_id();
    let issuer_fingerprints = signature.issuer_fingerprint();
    if issuer_ids.is_empty() && issuer_fingerprints.is_empty() {
        // Old signatures may not identify their issuer. In that case every
        // candidate must be tried; a bad signature is still reported invalid.
        return true;
    }
    let key_id = key.legacy_key_id();
    let fingerprint = key.fingerprint();
    issuer_ids
        .iter()
        .any(|issuer| issuer.as_ref() == key_id.as_ref())
        || issuer_fingerprints
            .iter()
            .any(|issuer| issuer.as_bytes() == fingerprint.as_bytes())
}

fn signature_for_key(key: &SignedPublicKey, from_addr: Option<&str>) -> SignatureResult {
    let addresses = key_addresses(key);
    let from = from_addr.map(str::to_ascii_lowercase);
    let matches = from.as_ref().is_some_and(|from| addresses.contains(from));
    SignatureResult {
        status: if matches {
            crate::security_types::SignatureStatus::Valid
        } else {
            crate::security_types::SignatureStatus::Mismatch
        },
        fingerprint: Some(fingerprint_hex(key)),
        address: if matches {
            from
        } else {
            addresses.first().cloned()
        },
    }
}
