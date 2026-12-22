//! S/MIME wire-format construction for unified outgoing security.

use std::time::SystemTime;

use base64::Engine as _;
use ferripost_core::AppError;

use crate::mime;
use crate::smime::{
    encrypt_decrypt::{self, OutgoingCipher},
    sign::{self, SmimeSigner},
};

/// Builds an S/MIME multipart/signed message with a detached SHA-256 CMS
/// signature and CRLF-canonicalized signed content.
pub fn build_smime_signed_mail(
    inner: &[u8],
    signer: &SmimeSigner,
    now: SystemTime,
    autocrypt: Option<&str>,
) -> Result<Vec<u8>, AppError> {
    let content = body_entity(inner);
    let signed_entity = build_signed_entity(&content, signer, now)?;
    let mut out = routing_headers(inner);
    if let Some(autocrypt) = autocrypt {
        push_header(&mut out, "Autocrypt", autocrypt);
    }
    // The signed entity carries its own Content-Type; replace the root one.
    push_entity_content_headers(&mut out, &signed_entity);
    Ok(out)
}

/// Signs then encrypts an S/MIME message. The default cipher is
/// `AuthEnvelopedData` (AES-256-GCM); legacy CBC is only used when requested.
pub fn build_smime_encrypted_mail(
    inner: &[u8],
    signer: &SmimeSigner,
    recipients: &[Vec<u8>],
    cipher: OutgoingCipher,
    now: SystemTime,
    autocrypt: Option<&str>,
) -> Result<Vec<u8>, AppError> {
    let content = body_entity(inner);
    let signed_entity = build_signed_entity(&content, signer, now)?;
    let encrypted = encrypt_decrypt::encrypt_smime(&signed_entity, recipients, cipher)?;
    let smime_type = match cipher {
        OutgoingCipher::AuthEnvelopedAes256Gcm => "authenveloped-data",
        OutgoingCipher::LegacyEnvelopedAes256Cbc => "enveloped-data",
    };
    let mut out = routing_headers(inner);
    if let Some(autocrypt) = autocrypt {
        push_header(&mut out, "Autocrypt", autocrypt);
    }
    push_header(
        &mut out,
        "Content-Type",
        &format!("application/pkcs7-mime; smime-type={smime_type}; name=\"smime.p7m\""),
    );
    push_header(
        &mut out,
        "Content-Disposition",
        "attachment; filename=\"smime.p7m\"",
    );
    push_header(&mut out, "Content-Transfer-Encoding", "base64");
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(base64_lines(&encrypted).as_bytes());
    out.extend_from_slice(b"\r\n");
    Ok(out)
}

/// The one shared signed-entity construction (review finding P2 #2): a
/// `multipart/signed` entity with a detached SHA-256 CMS signature over the
/// CRLF-canonicalized content. Used by both the signed-only and the
/// sign-then-encrypt path so their signed bytes can never diverge.
///
/// Returns the complete entity including its `Content-Type` header line.
fn build_signed_entity(
    content: &[u8],
    signer: &SmimeSigner,
    now: SystemTime,
) -> Result<Vec<u8>, AppError> {
    let signature = sign::sign_detached(content, signer, now)?;
    let boundary = random_boundary("----ferripost-smime-s-")?;
    let mut entity = Vec::new();
    push_header(
        &mut entity,
        "Content-Type",
        &format!(
            "multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256; boundary=\"{boundary}\""
        ),
    );
    entity.extend_from_slice(b"\r\n");
    entity.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    entity.extend_from_slice(content);
    entity.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    entity.extend_from_slice(b"Content-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\n");
    entity.extend_from_slice(b"Content-Disposition: attachment; filename=\"smime.p7s\"\r\n");
    entity.extend_from_slice(b"Content-Transfer-Encoding: base64\r\n\r\n");
    entity.extend_from_slice(base64_lines(&signature).as_bytes());
    entity.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(entity)
}

/// Appends the signed entity to the routing headers: the entity's content
/// headers (its `Content-Type` becomes the message's root content type),
/// then the blank line and the entity body.
fn push_entity_content_headers(out: &mut Vec<u8>, entity: &[u8]) {
    let (headers, body) = mime::headers_and_body(entity);
    for header in headers
        .iter()
        .filter(|header| mime::is_content_header(&header.name))
    {
        mime::append_header(out, mime::raw_header(entity, header));
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
}

/// The signed body entity: content headers and body, without routing headers.
fn body_entity(inner: &[u8]) -> Vec<u8> {
    let (headers, body) = mime::headers_and_body(inner);
    let mut out = Vec::new();
    for header in headers
        .iter()
        .filter(|header| mime::is_content_header(&header.name))
    {
        mime::append_header(&mut out, mime::raw_header(inner, header));
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    mime::to_crlf(&out)
}

fn routing_headers(inner: &[u8]) -> Vec<u8> {
    let (headers, _) = mime::headers_and_body(inner);
    let mut out = Vec::new();
    for header in headers
        .iter()
        .filter(|header| !mime::is_content_header(&header.name))
    {
        mime::append_header(&mut out, mime::raw_header(inner, header));
    }
    out
}

pub(crate) fn push_header(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
}

fn base64_lines(data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    encoded
        .as_bytes()
        .chunks(76)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("\r\n")
}

fn random_boundary(prefix: &str) -> Result<String, AppError> {
    let mut random = [0u8; 12];
    getrandom::getrandom(&mut random).map_err(|_| AppError::Unavailable)?;
    Ok(format!("{prefix}{}", hex::encode(random)))
}
