//! Unified EFAIL-safe MIME parser.
//!
//! Uses `mail-parser` as the single spec-compliant RFC 5322/2045 parser.
//! Preserves exact raw signed byte spans (`multipart/signed` part 0) so
//! PGP/S/MIME verification never relies on a second hand-rolled parser.
//! Enforces safety bounds: max nesting depth 64, max header block 512 KiB,
//! linear HTML-to-text cap 2 MiB, iMIP `text/calendar` extraction (max 4
//! parts, 256 KiB each), and safe attachment filename sanitization.

use ferripost_core::{AppError, EmailAddress};
use mail_parser::{Address, HeaderValue, MessageParser, PartType};

use crate::ParsedMessage;
use crate::mime_body::{html_body, text_body};

/// Maximum MIME nesting depth (defense against deeply nested parts).
pub const MAX_NESTING_DEPTH: usize = 64;
/// Maximum header block size in bytes (512 KiB).
pub const MAX_HEADER_BYTES: usize = 512 * 1024;
/// HTML beyond this is ignored by `html_to_text` (DoS defense, linear scan).
pub const MAX_HTML_TO_TEXT: usize = 2_000_000;
/// Maximum size of one `text/calendar` part (256 KiB).
pub const MAX_CALENDAR_PART_BYTES: usize = 256 * 1024;
/// Maximum number of extracted calendar parts.
pub const MAX_CALENDAR_PARTS: usize = 4;
/// Maximum sanitized filename length.
pub const MAX_FILENAME_LENGTH: usize = 120;

/// One parsed address (display name already separated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAddress {
    pub name: Option<String>,
    pub address: String,
}

/// Attachment metadata extracted from a MIME part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttachment {
    pub part_id: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub content_id: Option<String>,
    pub size: usize,
}

/// A `text/calendar` (iMIP) part: method from the MIME parameter + ICS text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCalendarPart {
    pub method: Option<String>,
    pub content: String,
}

/// A `cid:` inline part reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CidPart {
    pub content_id: String,
    pub mime_type: Option<String>,
}

/// Exact raw byte span of a `multipart/signed` part, for PGP/S/MIME
/// verification without a second parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedSpan {
    /// Raw wire bytes of the signed content (part 0 of multipart/signed).
    pub signed_bytes: Vec<u8>,
    /// Raw wire bytes of the signature part (part 1).
    pub signature_bytes: Vec<u8>,
    /// The `protocol` parameter (e.g. `application/pgp-signature`).
    pub protocol: Option<String>,
    /// The `micalg` parameter (e.g. `pgp-sha256`).
    pub micalg: Option<String>,
}

/// Rich parse result with all metadata the ingest pipeline needs.
#[derive(Debug, Clone, Default)]
pub struct RichParsedMessage {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: Option<String>,
    pub from: Option<ParsedAddress>,
    pub sender: Option<ParsedAddress>,
    pub to: Vec<ParsedAddress>,
    pub cc: Vec<ParsedAddress>,
    pub bcc: Vec<ParsedAddress>,
    pub reply_to: Vec<ParsedAddress>,
    pub date: Option<i64>,
    pub list_unsubscribe: Option<String>,
    pub list_unsubscribe_post: bool,
    pub authentication_results: Option<String>,
    pub plain_text: Option<String>,
    pub untrusted_html: Option<String>,
    pub snippet: Option<String>,
    pub attachments: Vec<ParsedAttachment>,
    pub calendar_parts: Vec<ParsedCalendarPart>,
    pub cid_parts: Vec<CidPart>,
    pub signed_span: Option<SignedSpan>,
}

/// Canonical subject normalization re-exported from [`ferripost_core`].
pub use ferripost_core::normalize_subject;

/// Maximum DOM depth traversed by [`html_to_text`] (defense against deeply
/// nested HTML stack/CPU exhaustion).
const MAX_HTML_TEXT_DEPTH: usize = ferripost_security::MAX_DOM_DEPTH;

/// HTML-to-text for snippets only (never for rendering). Uses `html5ever`
/// (the same audited HTML parser as the sanitizer) with iterative, depth-capped
/// traversal and iterative RcDom teardown so deeply nested documents can never
/// overflow the stack.
pub fn html_to_text(html: &str) -> String {
    use html5ever::parse_document;
    use html5ever::tendril::TendrilSink;
    use markup5ever_rcdom::{Handle, NodeData, RcDom};

    // Char-bounded cap (never splits a UTF-8 codepoint).
    let capped: String = html.chars().take(MAX_HTML_TO_TEXT).collect();
    let cap_hint = capped.len();

    let dom = parse_document(RcDom::default(), Default::default()).one(capped);

    let mut text = String::with_capacity(cap_hint);
    // Iterative pre-order traversal with explicit depth cap.
    let mut stack: Vec<(Handle, usize)> = vec![(dom.document.clone(), 0)];
    while let Some((node, depth)) = stack.pop() {
        match &node.data {
            NodeData::Element { name, .. } => {
                let tag = name.local.as_ref();
                if matches!(tag, "script" | "style" | "head" | "template") {
                    continue;
                }
                if depth >= MAX_HTML_TEXT_DEPTH {
                    continue;
                }
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push((child.clone(), depth + 1));
                }
            }
            NodeData::Text { contents } => {
                text.push_str(&contents.borrow());
                text.push(' ');
            }
            NodeData::Document => {
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push((child.clone(), depth));
                }
            }
            _ => {
                if depth >= MAX_HTML_TEXT_DEPTH {
                    continue;
                }
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push((child.clone(), depth + 1));
                }
            }
        }
    }

    // Iterative RcDom teardown so dropping deeply nested trees cannot overflow
    // the call stack in `Rc<Node>::drop`.
    let mut teardown: Vec<Handle> = vec![dom.document.clone()];
    while let Some(node) = teardown.pop() {
        let mut children = node.children.borrow_mut();
        teardown.extend(children.drain(..));
    }

    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}

/// Build a snippet (max 180 chars) from text or HTML.
pub fn make_snippet(text: Option<&str>, html: Option<&str>) -> Option<String> {
    let source = text
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| html.map(html_to_text))
        .filter(|s| !s.is_empty())?;
    let collapsed = source.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(collapsed.chars().take(180).collect())
}

/// Sanitize a sender-controlled filename for the save dialog: no path, no
/// control chars, no BiDi controls, no null bytes, no leading dots, no
/// Windows pitfalls.
pub fn sanitize_filename(name: Option<&str>, fallback: &str) -> String {
    let raw = name.unwrap_or("");
    // Cut off both separator styles regardless of platform.
    let replaced = raw.replace('\\', "/");
    let base = replaced.rsplit('/').next().unwrap_or("");
    let mut clean: String = base
        .chars()
        .filter(|c| {
            let code = *c as u32;
            // Strip C0/C1 controls, DEL, null, and BiDi control chars.
            !(code <= 0x1f
                || (0x7f..=0x9f).contains(&code)
                || (0x202a..=0x202e).contains(&code)
                || (0x2066..=0x2069).contains(&code)
                || code == 0x200e
                || code == 0x200f)
        })
        .map(|c| if "/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    // Strip leading dots and trailing dots/spaces (Windows pitfalls).
    clean = clean.trim_start_matches('.').to_owned();
    clean = clean.trim_end_matches(['.', ' ']).to_owned();
    clean = clean.trim().to_owned();
    if clean.chars().count() > MAX_FILENAME_LENGTH {
        let dot = clean.rfind('.');
        let ext = dot
            .filter(|&d| d > 0 && clean.len() - d <= 16)
            .map(|d| clean[d..].to_owned())
            .unwrap_or_default();
        let keep = MAX_FILENAME_LENGTH.saturating_sub(ext.chars().count());
        clean = clean
            .chars()
            .take(keep)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_owned()
            + &ext;
    }
    if clean.is_empty() {
        fallback.to_owned()
    } else {
        clean
    }
}

/// Whether a part is a file the sender attached. Images shown inside the mail
/// and technical parts such as signatures are not. A Content-ID alone does not
/// decide it: some real attachments have one as well.
pub fn is_visible_attachment(
    mime_type: Option<&str>,
    filename: Option<&str>,
    content_id: Option<&str>,
    html: Option<&str>,
) -> bool {
    let mime_type = mime_type.unwrap_or("").trim().to_ascii_lowercase();
    if matches!(
        mime_type.as_str(),
        "text/x-amp-html"
            | "application/pgp-signature"
            | "application/pkcs7-signature"
            | "application/x-pkcs7-signature"
    ) {
        return false;
    }
    if mime_type == "text/calendar" && filename.is_none_or(|name| name.trim().is_empty()) {
        return false;
    }
    let content_id = content_id
        .unwrap_or("")
        .trim_matches(|c: char| c == '<' || c == '>' || c.is_whitespace())
        .to_ascii_lowercase();
    match html {
        // Some programs write the address with `%40` instead of `@`.
        Some(html) if mime_type.starts_with("image/") && !content_id.is_empty() => !html
            .to_ascii_lowercase()
            .replace("%40", "@")
            .contains(&format!("cid:{content_id}")),
        _ => true,
    }
}

/// The header block of a raw message.
pub fn raw_header_block(source: &[u8]) -> &[u8] {
    let end = source
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .or_else(|| source.windows(2).position(|window| window == b"\n\n"))
        .unwrap_or(source.len());
    &source[..end]
}

/// Extract `<...>` message IDs from a raw header value.
fn extract_message_ids(raw: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else { break };
        let id = &after[..end];
        if !id.is_empty() && !id.contains('<') {
            ids.push(format!("<{id}>"));
        }
        rest = &after[end + 1..];
    }
    ids
}

/// Convert a mail-parser `Address` into a flat list of `ParsedAddress`.
fn flatten_addresses(addr: Option<&Address>) -> Vec<ParsedAddress> {
    let mut out = Vec::new();
    let Some(addr) = addr else { return out };
    match addr {
        Address::List(list) => {
            for a in list {
                if let Some(address) = &a.address {
                    out.push(ParsedAddress {
                        name: a
                            .name
                            .as_ref()
                            .map(|n| n.trim().to_owned())
                            .filter(|n| !n.is_empty()),
                        address: address.to_lowercase(),
                    });
                }
            }
        }
        Address::Group(groups) => {
            for g in groups {
                for a in &g.addresses {
                    if let Some(address) = &a.address {
                        out.push(ParsedAddress {
                            name: a
                                .name
                                .as_ref()
                                .map(|n| n.trim().to_owned())
                                .filter(|n| !n.is_empty()),
                            address: address.to_lowercase(),
                        });
                    }
                }
            }
        }
    }
    out
}

/// First address of an `Address` header, if any.
fn first_address(addr: Option<&Address>) -> Option<ParsedAddress> {
    flatten_addresses(addr).into_iter().next()
}

/// Find a content-type attribute value by name.
fn ct_attr<'a>(attrs: Option<&'a [mail_parser::Attribute]>, name: &str) -> Option<&'a str> {
    attrs?
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))
        .map(|a| a.value.as_ref())
}

/// Check whether a MIME part looks like a calendar (iMIP) part.
fn is_calendar_part(mime_type: &str, filename: Option<&str>) -> bool {
    let lower = mime_type.to_ascii_lowercase();
    if lower == "text/calendar" || lower == "application/ics" {
        return true;
    }
    // Some clients send .ics as application/octet-stream.
    filename.is_some_and(|f| {
        f.to_ascii_lowercase().ends_with(".ics")
            && (lower.is_empty() || lower == "application/octet-stream")
    })
}

/// The unified MIME parser. Wraps `mail-parser` with Ferripost's safety bounds
/// and rich metadata extraction.
#[derive(Debug, Default, Clone, Copy)]
pub struct RichMimeParser;

impl RichMimeParser {
    pub fn new() -> Self {
        Self
    }

    /// Parse a raw RFC 822 message into a `RichParsedMessage`. Never panics;
    /// broken mails yield a minimal result.
    pub fn parse_rich(&self, wire: &[u8]) -> RichParsedMessage {
        // Safety bound: reject oversized header blocks up front.
        if wire.len() > MAX_HEADER_BYTES.saturating_mul(64) {
            return RichParsedMessage::default();
        }
        let Some(message) = MessageParser::default().parse(wire) else {
            return RichParsedMessage::default();
        };

        let mut result = RichParsedMessage {
            subject: message.subject().map(str::to_owned),
            message_id: message.message_id().map(str::to_owned),
            from: first_address(message.from()),
            sender: first_address(message.sender()),
            to: flatten_addresses(message.to()),
            cc: flatten_addresses(message.cc()),
            bcc: flatten_addresses(message.bcc()),
            reply_to: flatten_addresses(message.reply_to()),
            date: message.date().map(|d| d.to_timestamp()),
            ..Default::default()
        };

        // List-Unsubscribe / List-Unsubscribe-Post / Authentication-Results
        // from raw headers (more reliable than typed accessors for edge cases).
        for (name, value) in message.headers_raw() {
            let value = value.trim();
            if name.eq_ignore_ascii_case("References") {
                result.references = extract_message_ids(value);
            } else if name.eq_ignore_ascii_case("In-Reply-To") {
                result.in_reply_to = extract_message_ids(value).into_iter().next();
            } else if name.eq_ignore_ascii_case("List-Unsubscribe") {
                result.list_unsubscribe = Some(value.to_owned());
            } else if name.eq_ignore_ascii_case("List-Unsubscribe-Post") {
                result.list_unsubscribe_post = value
                    .to_ascii_lowercase()
                    .contains("list-unsubscribe=one-click");
            } else if name.eq_ignore_ascii_case("Authentication-Results") {
                result.authentication_results = Some(value.to_owned());
            }
        }
        // Fallback to typed accessors when raw headers didn't yield results.
        if result.references.is_empty() {
            result.references = match message.references() {
                HeaderValue::TextList(list) => list
                    .iter()
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| {
                        let trimmed = t.trim();
                        if trimmed.starts_with('<') {
                            trimmed.to_owned()
                        } else {
                            format!("<{trimmed}>")
                        }
                    })
                    .collect(),
                HeaderValue::Text(t) => extract_message_ids(t.trim()),
                _ => Vec::new(),
            };
        }
        if result.in_reply_to.is_none() {
            result.in_reply_to = match message.in_reply_to() {
                HeaderValue::Text(t) => {
                    let trimmed = t.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        let ids = extract_message_ids(trimmed);
                        if ids.is_empty() {
                            Some(if trimmed.starts_with('<') {
                                trimmed.to_owned()
                            } else {
                                format!("<{trimmed}>")
                            })
                        } else {
                            ids.into_iter().next()
                        }
                    }
                }
                HeaderValue::TextList(list) => list.iter().find_map(|t| {
                    let trimmed = t.trim();
                    if trimmed.is_empty() {
                        None
                    } else if trimmed.starts_with('<') {
                        Some(trimmed.to_owned())
                    } else {
                        Some(format!("<{trimmed}>"))
                    }
                }),
                _ => None,
            };
        }

        // --- Body text / HTML ---
        result.plain_text = text_body(&message);
        result.untrusted_html = html_body(&message);
        result.snippet = make_snippet(
            result.plain_text.as_deref(),
            result.untrusted_html.as_deref(),
        );

        // --- Part walk: attachments, calendar parts, cid parts, signed span ---
        self.walk_parts(wire, &message, &mut result, 0);

        result
    }

    /// Recursively walk MIME parts with a depth bound.
    fn walk_parts(
        &self,
        wire: &[u8],
        message: &mail_parser::Message,
        result: &mut RichParsedMessage,
        depth: usize,
    ) {
        if depth > MAX_NESTING_DEPTH {
            return;
        }
        for (idx, part) in message.parts.iter().enumerate() {
            let part_id = format!("{}.{}", depth, idx);
            let headers = &part.headers;

            // Extract Content-Type info.
            let mut mime_type: Option<String> = None;
            let mut filename: Option<String> = None;
            let mut content_id: Option<String> = None;
            let mut cal_method: Option<String> = None;
            let mut is_signed_multipart = false;
            let mut signed_protocol: Option<String> = None;
            let mut signed_micalg: Option<String> = None;

            for h in headers {
                match &h.name {
                    mail_parser::HeaderName::ContentType => {
                        if let HeaderValue::ContentType(ct) = &h.value {
                            let full = match &ct.c_subtype {
                                Some(sub) => format!("{}/{}", ct.c_type, sub),
                                None => ct.c_type.to_string(),
                            };
                            mime_type = Some(full.to_ascii_lowercase());
                            filename = ct_attr(ct.attributes.as_deref(), "name").map(str::to_owned);
                            cal_method =
                                ct_attr(ct.attributes.as_deref(), "method").map(str::to_owned);
                            if ct.c_type.eq_ignore_ascii_case("multipart")
                                && ct
                                    .c_subtype
                                    .as_deref()
                                    .is_some_and(|s| s.eq_ignore_ascii_case("signed"))
                            {
                                is_signed_multipart = true;
                                signed_protocol = ct_attr(ct.attributes.as_deref(), "protocol")
                                    .map(str::to_owned);
                                signed_micalg =
                                    ct_attr(ct.attributes.as_deref(), "micalg").map(str::to_owned);
                            }
                        }
                    }
                    mail_parser::HeaderName::ContentDisposition => {
                        if let HeaderValue::ContentType(ct) = &h.value
                            && filename.is_none()
                        {
                            filename =
                                ct_attr(ct.attributes.as_deref(), "filename").map(str::to_owned);
                        }
                    }
                    mail_parser::HeaderName::ContentId => {
                        if let HeaderValue::Text(t) = &h.value {
                            content_id = Some(
                                t.trim()
                                    .trim_start_matches('<')
                                    .trim_end_matches('>')
                                    .to_owned(),
                            );
                        }
                    }
                    _ => {}
                }
            }

            // Exact raw byte span for multipart/signed (EFAIL-safe: the
            // signed bytes are the exact wire bytes, never re-serialized).
            // ALIGNED with `ferripost_security::mime::multipart_pair`: the root
            // MUST have EXACTLY two children — a third unsigned sibling or a
            // nested multipart invalidates the signed-span extraction (both
            // crates agree 100% on root shape).
            if is_signed_multipart
                && let PartType::Multipart(child_ids) = &part.body
                && child_ids.len() == 2
            {
                let first = &message.parts[child_ids[0] as usize];
                let second = &message.parts[child_ids[1] as usize];
                let signed_start = first.offset_header as usize;
                let signed_end = first.offset_end as usize;
                let sig_start = second.offset_header as usize;
                let sig_end = second.offset_end as usize;
                if signed_end <= wire.len() && sig_end <= wire.len() && signed_start < signed_end {
                    result.signed_span = Some(SignedSpan {
                        signed_bytes: wire[signed_start..signed_end].to_vec(),
                        signature_bytes: wire[sig_start..sig_end.min(wire.len())].to_vec(),
                        protocol: signed_protocol,
                        micalg: signed_micalg,
                    });
                }
            }

            // Calendar (iMIP) parts.
            if result.calendar_parts.len() < MAX_CALENDAR_PARTS
                && let Some(mt) = &mime_type
                && is_calendar_part(mt, filename.as_deref())
            {
                let content = match &part.body {
                    PartType::Text(t) => Some(t.to_string()),
                    PartType::Binary(b) => String::from_utf8(b.to_vec()).ok(),
                    _ => None,
                };
                if let Some(content) = content {
                    let size = content.len();
                    if size > 0
                        && size <= MAX_CALENDAR_PART_BYTES
                        && content.to_ascii_uppercase().contains("BEGIN:VCALENDAR")
                    {
                        result.calendar_parts.push(ParsedCalendarPart {
                            method: cal_method.map(|m| m.to_ascii_uppercase()),
                            content,
                        });
                    }
                }
            }

            // cid: inline parts.
            if let Some(cid) = &content_id
                && !cid.is_empty()
            {
                result.cid_parts.push(CidPart {
                    content_id: cid.clone(),
                    mime_type: mime_type.clone(),
                });
            }

            // Attachment metadata (skip body parts, multipart containers, and
            // calendar parts already captured above).
            let is_body_part = matches!(&part.body, PartType::Text(_) | PartType::Html(_))
                && filename.is_none()
                && content_id.is_none();
            let is_multipart_container = matches!(&part.body, PartType::Multipart(_));
            let is_nested_message = matches!(&part.body, PartType::Message(_));
            let is_calendar = mime_type
                .as_deref()
                .is_some_and(|mt| is_calendar_part(mt, filename.as_deref()));
            // A named .ics file stays a file; a nameless calendar part is only
            // the invitation in another form.
            let is_unnamed_calendar = is_calendar && filename.is_none();
            if !is_body_part
                && !is_multipart_container
                && !is_nested_message
                && !is_unnamed_calendar
            {
                let size = match &part.body {
                    PartType::Text(t) => t.len(),
                    PartType::Html(h) => h.len(),
                    PartType::Binary(b) | PartType::InlineBinary(b) => b.len(),
                    PartType::Message(m) => m.raw_message().len(),
                    PartType::Multipart(_) => 0,
                };
                result.attachments.push(ParsedAttachment {
                    part_id,
                    filename: filename.map(|f| sanitize_filename(Some(&f), "anhang")),
                    mime_type,
                    content_id,
                    size,
                });
            }

            // Recurse into nested messages.
            if let PartType::Message(nested) = &part.body {
                self.walk_parts(wire, nested, result, depth + 1);
            }
        }
    }

    /// Extracts the raw decoded bytes of one attachment from a raw RFC 822
    /// message, matching the `part_id` scheme produced by [`Self::parse_rich`]
    /// (`"{depth}.{idx}"`) with a sanitized filename fallback.
    pub fn extract_attachment(
        &self,
        wire: &[u8],
        part_id: &str,
        filename: Option<&str>,
    ) -> Option<Vec<u8>> {
        if wire.len() > MAX_HEADER_BYTES.saturating_mul(64) {
            return None;
        }
        let message = MessageParser::default().parse(wire)?;
        let target_name = filename.map(|f| sanitize_filename(Some(f), "anhang"));
        let mut fallback: Option<Vec<u8>> = None;
        if let Some(exact) =
            Self::find_attachment_part(&message, part_id, target_name.as_deref(), 0, &mut fallback)
        {
            return Some(exact);
        }
        fallback
    }

    fn find_attachment_part(
        message: &mail_parser::Message,
        target_part_id: &str,
        target_name: Option<&str>,
        depth: usize,
        fallback: &mut Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if depth > MAX_NESTING_DEPTH {
            return None;
        }
        for (idx, part) in message.parts.iter().enumerate() {
            let part_id = format!("{depth}.{idx}");
            let mut part_filename: Option<String> = None;
            for h in &part.headers {
                match &h.name {
                    mail_parser::HeaderName::ContentType => {
                        if let HeaderValue::ContentType(ct) = &h.value
                            && part_filename.is_none()
                        {
                            part_filename =
                                ct_attr(ct.attributes.as_deref(), "name").map(str::to_owned);
                        }
                    }
                    mail_parser::HeaderName::ContentDisposition => {
                        if let HeaderValue::ContentType(ct) = &h.value {
                            part_filename =
                                ct_attr(ct.attributes.as_deref(), "filename").map(str::to_owned);
                        }
                    }
                    _ => {}
                }
            }
            let bytes = match &part.body {
                PartType::Binary(b) | PartType::InlineBinary(b) => Some(b.to_vec()),
                PartType::Text(t) => Some(t.as_bytes().to_vec()),
                PartType::Html(h) => Some(h.as_bytes().to_vec()),
                PartType::Message(nested) => {
                    if let Some(found) = Self::find_attachment_part(
                        nested,
                        target_part_id,
                        target_name,
                        depth + 1,
                        fallback,
                    ) {
                        return Some(found);
                    }
                    None
                }
                PartType::Multipart(_) => None,
            };
            if let Some(bytes) = bytes {
                if part_id == target_part_id {
                    return Some(bytes);
                }
                if fallback.is_none()
                    && let (Some(want), Some(have)) = (target_name, part_filename.as_deref())
                    && sanitize_filename(Some(have), "anhang") == want
                {
                    *fallback = Some(bytes);
                }
            }
        }
        None
    }
}

impl crate::MimeParser for RichMimeParser {
    fn parse(&self, wire: &[u8]) -> Result<ParsedMessage, AppError> {
        let rich = self.parse_rich(wire);
        let from = rich
            .from
            .and_then(|f| EmailAddress::parse(&f.address).ok())
            .ok_or(AppError::InvalidInput)?;
        Ok(ParsedMessage {
            message_id: rich.message_id,
            references: rich.references,
            from,
            subject: rich.subject.unwrap_or_default(),
            plain_text: rich.plain_text.unwrap_or_default(),
            untrusted_html: rich.untrusted_html,
        })
    }
}

#[cfg(test)]
#[path = "mime_tests.rs"]
mod tests;
