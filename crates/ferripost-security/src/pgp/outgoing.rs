//! Outgoing OpenPGP and PGP/MIME (RFC 3156), including protected headers and
//! Autocrypt Level 1 header emission.

use ferripost_core::AppError;
use pgp::composed::{MessageBuilder, SignedPublicKey, SignedSecretKey};
use pgp::crypto::{hash::HashAlgorithm, sym::SymmetricKeyAlgorithm};
use pgp::ser::Serialize;
use pgp::types::Password;
use zeroize::Zeroizing;

use mail_parser::HeaderName;

use super::encryption_key;
use crate::mime;

/// Encrypts and signs an inner MIME entity, returning an armored OpenPGP
/// message. `hide_recipients` selects wildcard (anonymous) recipient key IDs;
/// use it whenever Bcc recipients are present.
pub fn encrypt_armored(
    inner: &[u8],
    recipients: &[SignedPublicKey],
    signing_key: &SignedSecretKey,
    passphrase: &Zeroizing<String>,
    hide_recipients: bool,
) -> Result<String, AppError> {
    if recipients.is_empty() {
        return Err(AppError::InvalidInput);
    }
    let mut rng = rand08::thread_rng();
    let mut builder = MessageBuilder::from_bytes("", inner.to_vec())
        .seipd_v1(&mut rng, SymmetricKeyAlgorithm::AES256);
    let now = std::time::SystemTime::now();
    for key in recipients {
        let subkey = encryption_key::select(key, now).ok_or(AppError::InvalidInput)?;
        if hide_recipients {
            builder.encrypt_to_key_anonymous(&mut rng, subkey)
        } else {
            builder.encrypt_to_key(&mut rng, subkey)
        }
        .map_err(|_| AppError::InvalidInput)?;
    }
    builder.sign(
        &signing_key.primary_key,
        Password::from(passphrase.as_str()),
        HashAlgorithm::Sha256,
    );
    builder
        .to_armored_string(&mut rng, Default::default())
        .map_err(|_| AppError::Unavailable)
}

/// Builds a complete PGP/MIME message. The inner message retains its routing
/// headers and marks its root content type `protected-headers="v1"`; the
/// outside exposes only routing headers and the placeholder subject `...`.
pub fn build_encrypted_mail(
    inner: &[u8],
    recipients: &[SignedPublicKey],
    signing_key: &SignedSecretKey,
    passphrase: &Zeroizing<String>,
    bcc_present: bool,
    autocrypt: Option<&str>,
) -> Result<Vec<u8>, AppError> {
    let protected = add_protected_headers(inner)?;
    let armored = encrypt_armored(&protected, recipients, signing_key, passphrase, bcc_present)?;
    let (outer_headers, _) = mime::headers_and_body(inner);
    let boundary = random_boundary("----ferripost-pgp-")?;
    let mut out = Vec::new();
    out.extend_from_slice(b"MIME-Version: 1.0\r\n");
    for name in [
        "From",
        "To",
        "Cc",
        "Date",
        "Message-ID",
        "In-Reply-To",
        "References",
    ] {
        if let Some(header) = outer_headers
            .iter()
            .find(|header| header.name == HeaderName::from(name))
        {
            mime::append_header(&mut out, mime::raw_header(inner, header));
        }
    }
    push_header(&mut out, "Subject", "...");
    if let Some(autocrypt) = autocrypt {
        push_header(&mut out, "Autocrypt", autocrypt);
    }
    push_header(
        &mut out,
        "Content-Type",
        &format!(
            "multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"{boundary}\""
        ),
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(b"Content-Type: application/pgp-encrypted\r\n");
    out.extend_from_slice(b"Content-Description: PGP/MIME version identification\r\n");
    out.extend_from_slice(b"Content-Transfer-Encoding: 7bit\r\n\r\n");
    out.extend_from_slice(b"Version: 1\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(b"Content-Type: application/octet-stream; name=\"encrypted.asc\"\r\n");
    out.extend_from_slice(b"Content-Description: OpenPGP encrypted message\r\n");
    out.extend_from_slice(b"Content-Disposition: inline; filename=\"encrypted.asc\"\r\n");
    out.extend_from_slice(b"Content-Transfer-Encoding: 7bit\r\n\r\n");
    out.extend_from_slice(&mime::to_crlf(armored.as_bytes()));
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(out)
}

/// Emits an Autocrypt Level 1 header value containing binary public-key
/// packets (not an armored key) as required by the specification.
pub fn autocrypt_header(
    address: &str,
    key: &SignedPublicKey,
    prefer_encrypt_mutual: bool,
) -> Result<String, AppError> {
    let mut keydata = Vec::new();
    key.to_writer(&mut keydata)
        .map_err(|_| AppError::InvalidInput)?;
    Ok(mime::format_autocrypt_header(
        address,
        prefer_encrypt_mutual,
        &keydata,
    ))
}

/// Adds the protected-headers marker to the root content type while leaving
/// the body bytes untouched.
pub fn add_protected_headers(inner: &[u8]) -> Result<Vec<u8>, AppError> {
    let (headers, body) = mime::headers_and_body(inner);
    let mut out = Vec::with_capacity(inner.len() + 32);
    let mut found_type = false;
    for header in &headers {
        let wire = mime::raw_header(inner, header);
        if header.name != HeaderName::ContentType {
            mime::append_header(&mut out, wire);
            continue;
        }
        let content_type = header
            .value
            .as_content_type()
            .ok_or(AppError::InvalidInput)?;
        if found_type {
            return Err(AppError::InvalidInput);
        }
        found_type = true;
        if content_type.has_attribute("protected-headers") {
            if mime::parameter(content_type, "protected-headers") != Some("v1") {
                return Err(AppError::InvalidInput);
            }
            mime::append_header(&mut out, wire);
        } else {
            let line = wire
                .strip_suffix(b"\r\n")
                .or_else(|| wire.strip_suffix(b"\n"))
                .unwrap_or(wire);
            out.extend_from_slice(&mime::to_crlf(line));
            out.extend_from_slice(b"; protected-headers=\"v1\"\r\n");
        }
    }
    if !found_type {
        push_header(
            &mut out,
            "Content-Type",
            "text/plain; charset=utf-8; protected-headers=\"v1\"",
        );
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    Ok(out)
}

fn push_header(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
}

fn random_boundary(prefix: &str) -> Result<String, AppError> {
    let mut random = [0u8; 12];
    getrandom::getrandom(&mut random).map_err(|_| AppError::Unavailable)?;
    Ok(format!("{prefix}{}", hex::encode(random)))
}
