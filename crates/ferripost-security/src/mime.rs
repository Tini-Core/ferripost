//! MIME parsing and byte offsets shared with the inbox parser.

use mail_parser::{
    Address, ContentType, Header, HeaderName, Message, MessageParser, MessagePart, PartType,
    parsers::MessageStream,
};

pub(crate) fn parse(raw: &[u8]) -> Option<Message<'_>> {
    u32::try_from(raw.len()).ok()?;
    MessageParser::default().parse(raw)
}

/// Header-only parsing for composing an entity while retaining its body bytes.
pub(crate) fn headers_and_body(raw: &[u8]) -> (Vec<Header<'_>>, &[u8]) {
    let mut stream = MessageStream::new(raw);
    let mut headers = Vec::new();
    if u32::try_from(raw.len()).is_err() {
        return (headers, raw);
    }
    let complete = stream.parse_headers(&MessageParser::default(), &mut headers);
    let body = if complete {
        &raw[stream.offset()..]
    } else if headers.is_empty() {
        raw
    } else {
        b""
    };
    (headers, body)
}

pub(crate) fn raw_header<'a>(raw: &'a [u8], header: &Header<'_>) -> &'a [u8] {
    &raw[header.offset_field as usize..header.offset_end as usize]
}

pub(crate) fn append_header(output: &mut Vec<u8>, raw: &[u8]) {
    output.extend_from_slice(&to_crlf(raw));
    if !raw.ends_with(b"\n") {
        output.extend_from_slice(b"\r\n");
    }
}

pub(crate) fn is_content_header(name: &HeaderName<'_>) -> bool {
    name == &HeaderName::MimeVersion || name.as_str().to_ascii_lowercase().starts_with("content-")
}

fn single_header<'a, 'm>(
    headers: &'a [Header<'m>],
    name: HeaderName<'_>,
) -> Option<&'a Header<'m>> {
    let mut matches = headers.iter().filter(|header| header.name == name);
    let header = matches.next()?;
    matches.next().is_none().then_some(header)
}

pub(crate) fn content_type<'a, 'm>(headers: &'a [Header<'m>]) -> Option<&'a ContentType<'m>> {
    single_header(headers, HeaderName::ContentType)?
        .value
        .as_content_type()
}

pub(crate) fn media_is(part: &MessagePart<'_>, main: &str, sub: &str) -> bool {
    content_type(part.headers()).is_some_and(|ct| {
        ct.ctype().eq_ignore_ascii_case(main)
            && ct
                .subtype()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(sub))
    })
}

pub(crate) fn parameter<'a>(content_type: &'a ContentType<'_>, name: &str) -> Option<&'a str> {
    let mut attrs = content_type
        .attributes()?
        .iter()
        .filter(|attr| attr.name.eq_ignore_ascii_case(name));
    let attr = attrs.next()?;
    attrs.next().is_none().then_some(attr.value.as_ref())
}

pub(crate) fn param_is(part: &MessagePart<'_>, name: &str, expected: &str) -> bool {
    content_type(part.headers())
        .and_then(|ct| parameter(ct, name))
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

pub(crate) fn sender(headers: &[Header<'_>]) -> Option<String> {
    single_header(headers, HeaderName::From)?
        .value
        .as_address()
        .and_then(single_mailbox)
}

fn single_mailbox(address: &Address<'_>) -> Option<String> {
    let [mailbox] = address.as_list()? else {
        return None;
    };
    let address = mailbox.address()?;
    let (local, domain) = address.rsplit_once('@')?;
    (!local.is_empty() && !domain.is_empty()).then(|| address.to_ascii_lowercase())
}

pub fn extract_address(value: Option<&str>) -> Option<String> {
    // The parser reads header lines: without the line end it drops an address
    // that has no angle brackets, as in "anna@example.org".
    let line = format!("{}\n", value?);
    let value = MessageStream::new(line.as_bytes()).parse_address();
    single_mailbox(value.as_address()?)
}

/// Uses the displayed parser's transfer decoding and rejects recovered or
/// ambiguous payloads before passing bytes to a cryptographic parser.
pub(crate) fn payload<'a>(part: &'a MessagePart<'_>) -> Option<&'a [u8]> {
    if part.is_encoding_problem
        || matches!(part.body, PartType::Multipart(_) | PartType::Message(_))
        || !valid_transfer_encoding(part)
    {
        return None;
    }
    Some(part.contents())
}

fn valid_transfer_encoding(part: &MessagePart<'_>) -> bool {
    let mut encodings = part
        .headers()
        .iter()
        .filter(|header| header.name == HeaderName::ContentTransferEncoding);
    let Some(header) = encodings.next() else {
        return true;
    };
    encodings.next().is_none()
        && header.value.as_text().is_some_and(|value| {
            ["7bit", "8bit", "binary", "base64", "quoted-printable"]
                .iter()
                .any(|known| value.eq_ignore_ascii_case(known))
        })
}

/// The exact first child and decoded second child of a two-part security
/// wrapper. Offsets exclude the line break that belongs to the delimiter.
pub(crate) fn multipart_pair<'a, 'm>(
    message: &'a Message<'m>,
) -> Option<(&'a [u8], &'a MessagePart<'m>, &'a MessagePart<'m>)> {
    let (start, end, first, second) = multipart_pair_offsets(message)?;
    let raw = message.raw_message();
    Some((raw.get(start..end)?, first, second))
}

/// Validates the exact two-part root shape of a security wrapper and returns
/// the first part's wire span as offsets into the raw message plus both
/// parts. Offset-based so callers can slice their own wire bytes.
pub(crate) fn multipart_pair_offsets<'a, 'm>(
    message: &'a Message<'m>,
) -> Option<(usize, usize, &'a MessagePart<'m>, &'a MessagePart<'m>)> {
    let root = message.root_part();
    let PartType::Multipart(parts) = &root.body else {
        return None;
    };
    let [first, second] = parts.as_slice() else {
        return None;
    };
    let first = message.parts.get(*first as usize)?;
    let second = message.parts.get(*second as usize)?;
    let raw = message.raw_message();
    let start = first.raw_header_offset() as usize;
    let end = first.raw_end_offset() as usize;
    let boundary = parameter(content_type(root.headers())?, "boundary")?.as_bytes();
    if boundary.is_empty()
        || boundary.len() > 70
        || !valid_transfer_encoding(root)
        || !validate_opening(raw.get(root.raw_body_offset() as usize..start)?, boundary)
        || !validate_delimiter(
            raw.get(end..second.raw_header_offset() as usize)?,
            boundary,
            false,
        )
        || !validate_delimiter(raw.get(second.raw_end_offset() as usize..)?, boundary, true)
    {
        return None;
    }
    Some((start, end, first, second))
}

// mail-parser accepts inline and prefix boundary matches for damaged mail.
// Verify only the delimiter lines adjacent to the parser's reported spans.
fn validate_opening(bytes: &[u8], boundary: &[u8]) -> bool {
    let Some(prefix) = bytes.strip_suffix(b"\n") else {
        return false;
    };
    prefix
        .rsplit(|byte| *byte == b'\n')
        .next()
        .is_some_and(|line| boundary_line(line, boundary, false))
}

fn validate_delimiter(bytes: &[u8], boundary: &[u8], closing: bool) -> bool {
    let Some(rest) = bytes
        .strip_prefix(b"\r\n")
        .or_else(|| bytes.strip_prefix(b"\n"))
    else {
        return false;
    };
    rest.split(|byte| *byte == b'\n')
        .next()
        .is_some_and(|line| boundary_line(line, boundary, closing))
}

fn boundary_line(line: &[u8], boundary: &[u8], closing: bool) -> bool {
    let Some(tail) = line
        .strip_prefix(b"--")
        .and_then(|line| line.strip_prefix(boundary))
    else {
        return false;
    };
    let tail = if closing {
        let Some(tail) = tail.strip_prefix(b"--") else {
            return false;
        };
        tail
    } else {
        tail
    };
    tail.strip_suffix(b"\r")
        .unwrap_or(tail)
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t'))
}

/// The security protocol of a `multipart/signed` root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootSignedProtocol {
    /// `application/pkcs7-signature` (S/MIME, RFC 8551).
    Pkcs7Signature,
    /// `application/pgp-signature` (PGP/MIME, RFC 3156).
    PgpSignature,
}

/// The trust-relevant root structure of a signed MIME message.
pub struct RootSignedStructure<'a> {
    pub protocol: RootSignedProtocol,
    /// Exact wire span of the signed first part (delimiters excluded),
    /// borrowed from the caller's wire bytes.
    pub signed_wire: &'a [u8],
    /// Transfer-decoded payload of the signature part. Owned because the
    /// decoded content can live in parser-owned memory (base64 parts).
    pub signature_payload: Vec<u8>,
}

/// The one canonical root MIME parser for trust decisions (review finding
/// 20). Parses `wire` with mail-parser and returns the exact two-part root
/// structure of a `multipart/signed` security wrapper — or `None` when the
/// root shape, protocol, boundary delimiters or transfer encodings are not
/// exact. Every consumer (incoming verification here, `ferripost-mail`'s
/// parser) must use this same function so their trust-relevant result
/// cannot disagree.
pub fn parse_root_mime_structure(wire: &[u8]) -> Option<RootSignedStructure<'_>> {
    let message = parse(wire)?;
    let root = message.root_part();
    if !media_is(root, "multipart", "signed") {
        return None;
    }
    let content_type = content_type(root.headers())?;
    let protocol = parameter(content_type, "protocol")?;
    let protocol = if protocol.eq_ignore_ascii_case("application/pkcs7-signature")
        || protocol.eq_ignore_ascii_case("application/x-pkcs7-signature")
    {
        RootSignedProtocol::Pkcs7Signature
    } else if protocol.eq_ignore_ascii_case("application/pgp-signature") {
        RootSignedProtocol::PgpSignature
    } else {
        return None;
    };
    let (start, end, _, signature_part) = multipart_pair_offsets(&message)?;
    let signature_matches = match protocol {
        RootSignedProtocol::Pkcs7Signature => {
            media_is(signature_part, "application", "pkcs7-signature")
                || media_is(signature_part, "application", "x-pkcs7-signature")
        }
        RootSignedProtocol::PgpSignature => {
            media_is(signature_part, "application", "pgp-signature")
        }
    };
    if !signature_matches {
        return None;
    }
    let signature_payload = payload(signature_part)?.to_vec();
    // Part offsets are relative to the parsed raw message; locate that
    // within the caller's wire (normally at offset 0) and slice the wire
    // directly so the returned span borrows from `wire`. Fail closed when
    // the layout is not a plain suffix.
    let raw = message.raw_message();
    let base = wire.len().checked_sub(raw.len())?;
    if wire.get(base..)? != raw {
        return None;
    }
    let signed_wire = wire.get(base + start..base + end)?;
    Some(RootSignedStructure {
        protocol,
        signed_wire,
        signature_payload,
    })
}

/// Returns the message with every `Bcc:` header field removed, preserving
/// all other bytes exactly. Bcc recipients must never reach signed or
/// encrypted wire bytes; the protection path strips
/// defensively and refuses messages whose header block does not parse.
///
/// Returns `None` when the header block cannot be parsed completely —
/// fail closed rather than risk leaving a `Bcc:` line in the wire bytes.
pub fn strip_bcc_header(raw: &[u8]) -> Option<Vec<u8>> {
    u32::try_from(raw.len()).ok()?;
    let mut stream = MessageStream::new(raw);
    let mut headers = Vec::new();
    if !stream.parse_headers(&MessageParser::default(), &mut headers) {
        return None;
    }
    let body_offset = stream.offset();
    let mut out = Vec::with_capacity(raw.len());
    let mut all_end = 0usize;
    for header in &headers {
        let start = header.offset_field as usize;
        let end = header.offset_end as usize;
        if header.name != HeaderName::Bcc {
            out.extend_from_slice(&raw[start..end]);
        }
        all_end = end;
    }
    // The blank line separating the header block from the body.
    out.extend_from_slice(&raw[all_end..body_offset]);
    out.extend_from_slice(&raw[body_offset..]);
    Some(out)
}

/// Canonicalizes line endings for wire serialization and detached signatures.
pub fn to_crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' if data.get(i + 1) == Some(&b'\n') => {
                out.extend_from_slice(b"\r\n");
                i += 2;
            }
            b'\r' | b'\n' => {
                out.extend_from_slice(b"\r\n");
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// True when `data` contains strictly CRLF line endings (no bare `\r` and no
/// bare `\n`). Enforced before SMTP DATA to prevent dot-stuffing smuggling.
pub fn has_strict_crlf(data: &[u8]) -> bool {
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' => {
                if data.get(i + 1) != Some(&b'\n') {
                    return false;
                }
                i += 2;
            }
            b'\n' => return false,
            _ => i += 1,
        }
    }
    true
}

/// The merged message and its inner subject, when marked protected.
pub struct DecryptedMessage {
    pub source: Vec<u8>,
    pub protected_subject: Option<String>,
}

pub(crate) fn build_decrypted_message(outer: &Message<'_>, inner: &[u8]) -> DecryptedMessage {
    let (inner_headers, body) = headers_and_body(inner);
    let subject = content_type(&inner_headers)
        .and_then(|ct| parameter(ct, "protected-headers"))
        .filter(|value| *value == "v1")
        .and_then(|_| single_header(&inner_headers, HeaderName::Subject));
    let protected_subject = subject
        .and_then(|header| header.value.as_text())
        .map(str::to_owned);

    let mut source = b"MIME-Version: 1.0\r\n".to_vec();
    for header in outer.headers() {
        if !(is_content_header(&header.name)
            || protected_subject.is_some() && header.name == HeaderName::Subject)
        {
            append_header(&mut source, raw_header(outer.raw_message(), header));
        }
    }
    for header in &inner_headers {
        if header.name != HeaderName::MimeVersion
            && (is_content_header(&header.name)
                || (protected_subject.is_some() && header.name == HeaderName::Subject))
        {
            append_header(&mut source, raw_header(inner, header));
        }
    }
    source.extend_from_slice(b"\r\n");
    source.extend_from_slice(body);
    DecryptedMessage {
        source,
        protected_subject,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutocryptHeader {
    pub addr: String,
    pub prefer_encrypt_mutual: bool,
    pub keydata: Vec<u8>,
}

/// Parses `addr=…; [prefer-encrypt=mutual;] keydata=…`.
/// Unknown critical attributes (no leading underscore) make the header invalid.
pub fn parse_autocrypt_header(value: &str) -> Option<AutocryptHeader> {
    let mut attrs: Vec<(String, String)> = Vec::new();
    for part in value.split(';') {
        let Some(eq) = part.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        attrs.push((
            part[..eq].trim().to_ascii_lowercase(),
            part[eq + 1..].trim().to_owned(),
        ));
    }
    let get = |name: &str| -> Option<&str> {
        attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    for (key, _) in &attrs {
        if !matches!(key.as_str(), "addr" | "prefer-encrypt" | "keydata" | "type")
            && !key.starts_with('_')
        {
            return None;
        }
    }
    if let Some(t) = get("type")
        && t != "1"
    {
        return None;
    }
    let addr = get("addr")?.to_ascii_lowercase();
    let keydata_b64: String = get("keydata")?
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if addr.is_empty() || keydata_b64.is_empty() {
        return None;
    }
    use base64::Engine;
    let keydata = base64::engine::general_purpose::STANDARD
        .decode(&keydata_b64)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&keydata_b64))
        .ok()?;
    if keydata.is_empty() {
        return None;
    }
    Some(AutocryptHeader {
        addr,
        prefer_encrypt_mutual: get("prefer-encrypt") == Some("mutual"),
        keydata,
    })
}

/// Formats an Autocrypt Level 1 header value, folded at 72 characters.
pub fn format_autocrypt_header(addr: &str, prefer_encrypt_mutual: bool, keydata: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(keydata);
    let mut folded = String::new();
    let mut rest = b64.as_str();
    while rest.len() > 72 {
        folded.push_str(&rest[..72]);
        folded.push_str("\r\n ");
        rest = &rest[72..];
    }
    folded.push_str(rest);
    let prefer = if prefer_encrypt_mutual {
        "prefer-encrypt=mutual; "
    } else {
        ""
    };
    format!(
        "addr={}; {}keydata=\r\n {}",
        addr.to_ascii_lowercase(),
        prefer,
        folded
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_multipart_uses_wire_span_for_nested_first_child() {
        let wire = b"Content-Type: multipart/alternative; boundary=inner\r\n\r\n--inner\r\nContent-Type: text/plain\r\n\r\nHello\r\n--inner--\r\n";
        let mut raw =
            b"Content-Type: multipart/signed; boundary=outer\r\n\r\npreamble\r\n--outer\r\n"
                .to_vec();
        raw.extend_from_slice(wire);
        raw.extend_from_slice(b"\r\n--outer\r\nContent-Type: application/pkcs7-signature\r\nContent-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--outer--\r\n");
        let message = parse(&raw).expect("message");
        let (part, _, signature) = multipart_pair(&message).expect("two complete parts");
        assert_eq!(part, wire);
        assert_eq!(payload(signature), Some(b"abc".as_slice()));
    }

    #[test]
    fn signed_multipart_rejects_recovered_delimiters() {
        for delimiter in ["--b-suffix", "--b", "stray--b--"] {
            let raw = format!(
                "Content-Type: multipart/signed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsigned\r\n--b\r\nContent-Type: application/pkcs7-signature\r\n\r\nsignature\r\n{delimiter}\r\n"
            );
            let message = parse(raw.as_bytes()).expect("message");
            assert!(multipart_pair(&message).is_none());
        }
    }

    #[test]
    fn decrypted_subject_is_decoded_and_inner_sender_is_ignored() {
        let outer = parse(b"From: outer@example.test\r\nSubject: ...\r\n\r\n").expect("outer");
        let inner = b"From: forwarded@example.test\r\nContent-Type: text/plain; protected-headers=\"v1\"\r\nSubject: =?utf-8?B?SGVsbG8=?=\r\n\r\nbody";
        let built = build_decrypted_message(&outer, inner);
        assert_eq!(built.protected_subject.as_deref(), Some("Hello"));
        let parsed = parse(&built.source).expect("merged message");
        assert_eq!(
            sender(parsed.headers()).as_deref(),
            Some("outer@example.test")
        );
        assert_eq!(parsed.subject(), Some("Hello"));
        assert_eq!(payload(parsed.root_part()), Some(b"body".as_slice()));
    }

    #[test]
    fn sender_requires_one_unambiguous_mailbox() {
        for raw in [
            b"From: a@example.test, b@example.test\r\n\r\n".as_slice(),
            b"From: a@example.test\r\nFrom: b@example.test\r\n\r\n".as_slice(),
        ] {
            let parsed = parse(raw).expect("message");
            assert!(sender(parsed.headers()).is_none());
        }
        assert_eq!(
            extract_address(Some("Anna Example <Anna@Example.ORG>")).as_deref(),
            Some("anna@example.org")
        );
        // GnuPG makes keys without a name when it is only given an address.
        assert_eq!(
            extract_address(Some("Anna@Example.ORG")).as_deref(),
            Some("anna@example.org")
        );
        for none in ["Anna Example", "a@example.test, b@example.test", ""] {
            assert_eq!(extract_address(Some(none)), None, "{none}");
        }
    }

    #[test]
    fn autocrypt_roundtrip_keeps_folded_keydata() {
        let packet = [1; 100];
        let header = format_autocrypt_header("Tim@Example.test", true, &packet);
        let parsed = parse_autocrypt_header(&header).expect("autocrypt");
        assert_eq!(parsed.addr, "tim@example.test");
        assert_eq!(parsed.keydata, packet);
        assert!(parsed.prefer_encrypt_mutual);
        assert!(parse_autocrypt_header("addr=a@b.c; keydata=AA==; foo=bar").is_none());
        assert!(parse_autocrypt_header("addr=a@b.c; keydata=AA==; _foo=bar").is_some());
    }

    // ----- Canonical root parser -----

    #[test]
    fn root_structure_enforces_exact_two_part_shape() {
        let raw = b"Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsigned\r\n--b\r\nContent-Type: application/pkcs7-signature\r\nContent-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--b--\r\n";
        let structure = parse_root_mime_structure(raw).expect("valid signed root");
        assert_eq!(structure.protocol, RootSignedProtocol::Pkcs7Signature);
        assert_eq!(structure.signature_payload, b"abc".to_vec());
        assert_eq!(
            structure.signed_wire,
            b"Content-Type: text/plain\r\n\r\nsigned".as_slice()
        );

        // A third unsigned sibling invalidates the root shape.
        let three = b"Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\none\r\n--b\r\nContent-Type: text/plain\r\n\r\ntwo\r\n--b\r\nContent-Type: application/pkcs7-signature\r\n\r\nsig\r\n--b--\r\n";
        assert!(parse_root_mime_structure(three).is_none());
        // Wrong protocol and non-signed roots are rejected.
        let wrong_protocol = b"Content-Type: multipart/signed; protocol=\"application/x-unknown\"; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nx\r\n--b\r\nContent-Type: application/pkcs7-signature\r\n\r\nsig\r\n--b--\r\n";
        assert!(parse_root_mime_structure(wrong_protocol).is_none());
        let plain = b"Content-Type: text/plain\r\n\r\nhello\r\n";
        assert!(parse_root_mime_structure(plain).is_none());
        // PGP/MIME protocol is recognized too.
        let pgp = b"Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nx\r\n--b\r\nContent-Type: application/pgp-signature\r\n\r\nsig\r\n--b--\r\n";
        let structure = parse_root_mime_structure(pgp).expect("pgp signed root");
        assert_eq!(structure.protocol, RootSignedProtocol::PgpSignature);
        // Protocol/part mismatch is rejected.
        let mismatch = b"Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nx\r\n--b\r\nContent-Type: application/pkcs7-signature\r\n\r\nsig\r\n--b--\r\n";
        assert!(parse_root_mime_structure(mismatch).is_none());
    }

    #[test]
    fn strip_bcc_removes_only_bcc_and_preserves_other_bytes() {
        let raw = b"From: a@example.test\r\nTo: b@example.test\r\nBcc: hidden@example.test\r\nX-Custom: keep\r\nContent-Type: text/plain\r\n\r\nBody\r\n";
        let stripped = strip_bcc_header(raw).expect("parses");
        let expected = b"From: a@example.test\r\nTo: b@example.test\r\nX-Custom: keep\r\nContent-Type: text/plain\r\n\r\nBody\r\n";
        assert_eq!(stripped, expected.as_slice());

        // No Bcc header: byte-identical output.
        let plain = b"From: a@example.test\r\n\r\nBody";
        assert_eq!(strip_bcc_header(plain).expect("parses"), plain.as_slice());

        // Header name matching is case-insensitive.
        let lower = b"From: a@example.test\r\nbcc: hidden@example.test\r\n\r\nBody";
        let stripped = strip_bcc_header(lower).expect("parses");
        assert!(!String::from_utf8_lossy(&stripped).contains("hidden@"));
        assert!(String::from_utf8_lossy(&stripped).contains("From: a@example.test"));
    }
}
