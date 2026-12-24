//! Canonical outgoing RFC 5322 MIME message builder (Review 4 P1-7).
//!
//! Replaces the hand-rolled header concatenation in `ferripost-app`'s
//! `build_plain_wire_entity`. Security & correctness invariants:
//! - **No Bcc by construction**: [`OutgoingMessageInput`] has no `bcc`
//!   field, so a `Bcc:` header is structurally unrepresentable.
//! - **Header-injection proof**: CR/LF are rejected in every header field.
//! - **RFC 2047**: non-ASCII subjects and display names are Base64-encoded
//!   as `=?UTF-8?B?...?=` encoded-words.
//! - **Line-length safe**: bodies are Base64-encoded with 76-char CRLF
//!   wrapping; every line satisfies RFC 5321's 998-octet limit.
//! - **CSPRNG boundaries**: multipart boundaries come from
//!   `uuid::Uuid::new_v4()` — never derived from the Message-ID.
//! - **Strict CRLF**: output is validated with
//!   `ferripost_security::mime::has_strict_crlf` before returning.

use base64::Engine;
use ferripost_core::AppError;

use crate::outbox::{CalendarMessage, OutboxAttachment};

/// Input for [`build_rfc5322_message`]. Note there is deliberately NO `bcc`
/// field — Bcc recipients belong only in the SMTP envelope, never in headers.
pub struct OutgoingMessageInput<'a> {
    pub from_name: Option<&'a str>,
    pub from_addr: &'a str,
    pub to: &'a [String],
    pub cc: &'a [String],
    pub subject: &'a str,
    pub message_id: &'a str,
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
    pub date_unix_secs: i64,
    pub text_body: &'a str,
    pub html_body: Option<&'a str>,
    pub attachments: &'a [OutboxAttachment],
    pub calendar: Option<&'a CalendarMessage>,
}

/// Reject CR/LF/NUL in a header field value (injection guard).
fn reject_header_crlf(value: &str, field: &str) -> Result<(), AppError> {
    if value.contains(['\r', '\n', '\0']) {
        let _ = field; // field name aids debugging without leaking values
        return Err(AppError::InvalidInput);
    }
    Ok(())
}

/// Each encoded-word is at most 75 octets, with whole UTF-8 characters.
/// Adjacent encoded-words separated by folding whitespace decode losslessly.
fn encode_header_value(mut value: &str) -> String {
    if value.is_ascii() && value.len() <= 68 {
        return value.to_owned();
    }
    let mut words = Vec::new();
    while !value.is_empty() {
        let end = value.floor_char_boundary(42.min(value.len()));
        let (part, rest) = value.split_at(end);
        words.push(format!(
            "=?UTF-8?B?{}?=",
            base64::engine::general_purpose::STANDARD.encode(part)
        ));
        value = rest;
    }
    words.join("\r\n ")
}

/// Format a mailbox as `display-name <addr>` or bare `addr`, RFC 2047-encoding
/// the display name when non-ASCII.
fn format_mailbox(name: Option<&str>, addr: &str) -> String {
    match name {
        Some(n) if !n.is_empty() => format!("{} <{}>", encode_header_value(n), addr),
        _ => addr.to_owned(),
    }
}

/// Format a unix timestamp as an RFC 2822 UTC date:
/// `Day, DD Mon YYYY HH:MM:SS +0000`.
fn format_rfc2822_date(unix_secs: i64) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    // Civil-from-days algorithm (Howard Hinnant). 1970-01-01 was a Thursday.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    // Weekday: 1970-01-01 (day 0) was Thursday (index 3 in Mon-first list).
    let weekday = (days + 3).rem_euclid(7) as usize;
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
        DAYS[weekday],
        day,
        MONTHS[(month - 1) as usize],
        year,
        hour,
        minute,
        second
    )
}

/// Base64-encode `data` with 76-character CRLF-wrapped lines (RFC 2045).
fn base64_wrapped(data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 76 * 2 + 2);
    let mut rest = encoded.as_str();
    while rest.len() > 76 {
        out.push_str(&rest[..76]);
        out.push_str("\r\n");
        rest = &rest[76..];
    }
    out.push_str(rest);
    out.push_str("\r\n");
    out
}

/// Generate a CSPRNG multipart boundary (never derived from Message-ID).
fn generate_boundary() -> String {
    format!("=-ferripost-{}", uuid::Uuid::new_v4().simple())
}

/// Build a complete RFC 5322 message from [`OutgoingMessageInput`].
///
/// Structure:
/// - No attachments, text only → singlepart `text/plain`
/// - No attachments, text+HTML → `multipart/alternative`
/// - Attachments → `multipart/mixed` wrapping (alternative or singlepart)
///   plus one `application/octet-stream` (or declared type) part each.
pub fn build_rfc5322_message(input: &OutgoingMessageInput<'_>) -> Result<Vec<u8>, AppError> {
    // --- Header-injection guards (P1-7) ---
    reject_header_crlf(input.from_addr, "from")?;
    reject_header_crlf(input.subject, "subject")?;
    reject_header_crlf(input.message_id, "message_id")?;
    if let Some(name) = input.from_name {
        reject_header_crlf(name, "from_name")?;
    }
    for addr in input.to.iter().chain(input.cc.iter()) {
        reject_header_crlf(addr, "recipient")?;
    }
    if let Some(irt) = input.in_reply_to {
        reject_header_crlf(irt, "in_reply_to")?;
    }
    for reference in input.references {
        reject_header_crlf(reference, "references")?;
    }
    for att in input.attachments {
        reject_header_crlf(&att.filename, "filename")?;
        reject_header_crlf(&att.mime_type, "mime_type")?;
    }

    let mut out = String::new();

    // --- Headers ---
    out.push_str("From: ");
    out.push_str(&format_mailbox(input.from_name, input.from_addr));
    out.push_str("\r\n");
    for (name, addresses) in [("To", input.to), ("Cc", input.cc)] {
        if !addresses.is_empty() {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(&addresses.join(",\r\n "));
            out.push_str("\r\n");
        }
    }
    out.push_str("Date: ");
    out.push_str(&format_rfc2822_date(input.date_unix_secs));
    out.push_str("\r\n");
    out.push_str("Message-ID: ");
    out.push_str(input.message_id);
    out.push_str("\r\n");
    if let Some(irt) = input.in_reply_to {
        out.push_str("In-Reply-To: ");
        out.push_str(irt);
        out.push_str("\r\n");
    }
    if !input.references.is_empty() {
        out.push_str("References: ");
        let refs = input.references.join(" ");
        if refs.len() <= 65 {
            out.push_str(&refs);
        } else {
            out.push_str(&input.references.join("\r\n "));
        }
        out.push_str("\r\n");
    }
    out.push_str("Subject: ");
    out.push_str(&encode_header_value(input.subject));
    out.push_str("\r\n");
    out.push_str("MIME-Version: 1.0\r\n");

    // --- Body ---
    let mut versions = vec![text_part("text/plain; charset=\"utf-8\"", input.text_body)];
    if let Some(html) = input.html_body {
        let (html, mut images) = detach_images(html);
        let mut related = vec![text_part("text/html; charset=\"utf-8\"", &html)];
        related.append(&mut images);
        versions.push(multipart("related", related));
    }
    let mut files = Vec::new();
    for att in input.attachments {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(att.bytes_b64.as_bytes())
            .map_err(|_| AppError::InvalidInput)?;
        files.push(attachment_part(&att.filename, &att.mime_type, &bytes));
    }
    if let Some(calendar) = input.calendar {
        if !calendar.method.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(AppError::InvalidInput);
        }
        // As a version of the text for mail programs with a calendar, and as
        // a file for all others (RFC 6047).
        let kind = format!(
            "text/calendar; charset=\"utf-8\"; method={}",
            calendar.method
        );
        versions.push(text_part(&kind, &calendar.content));
        files.push(attachment_part(
            "invite.ics",
            "application/ics",
            calendar.content.as_bytes(),
        ));
    }
    let body = multipart("alternative", versions);
    let mut parts = vec![body];
    parts.append(&mut files);
    out.push_str(&multipart("mixed", parts));

    let bytes = out.into_bytes();
    // Final strict-CRLF validation before returning (P1-7).
    if !ferripost_security::mime::has_strict_crlf(&bytes)
        || bytes
            .split(|b| *b == b'\n')
            .any(|line| line.strip_suffix(b"\r").unwrap_or(line).len() > 998)
    {
        return Err(AppError::InvalidInput);
    }
    Ok(bytes)
}

fn text_part(kind: &str, text: &str) -> String {
    format!(
        "Content-Type: {kind}\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
        base64_wrapped(text.as_bytes())
    )
}

/// Takes the images out of the HTML and makes parts of them. Many mail
/// programs, Gmail and Outlook among them, don't show a `data:` image.
fn detach_images(html: &str) -> (String, Vec<String>) {
    const START: &str = "src=\"data:image/";
    let mut rest = html;
    let mut out = String::with_capacity(html.len());
    let mut parts = Vec::new();
    while let Some(start) = rest.find(START) {
        let uri = &rest[start + "src=\"data:".len()..];
        let Some(end) = uri.find('"') else { break };
        let image = uri[..end].split_once(";base64,").and_then(|(mime, data)| {
            let plain = mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/+-.".contains(&b));
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .ok()?;
            plain.then_some((mime, bytes))
        });
        let after = start + "src=\"data:".len() + end;
        match image {
            Some((mime, bytes)) => {
                let id = format!("{}@ferripost", uuid::Uuid::new_v4().simple());
                out.push_str(&rest[..start]);
                out.push_str(&format!("src=\"cid:{id}"));
                parts.push(format!(
                    "Content-Type: {mime}\r\n\
                     Content-Transfer-Encoding: base64\r\n\
                     Content-ID: <{id}>\r\n\
                     Content-Disposition: inline\r\n\r\n{}",
                    base64_wrapped(&bytes)
                ));
            }
            None => out.push_str(&rest[..after]),
        }
        rest = &rest[after..];
    }
    out.push_str(rest);
    (out, parts)
}

/// Joins parts to one multipart. A single part stays as it is.
fn multipart(kind: &str, mut parts: Vec<String>) -> String {
    if parts.len() == 1 {
        return parts.remove(0);
    }
    let boundary = generate_boundary();
    let mut out = format!("Content-Type: multipart/{kind}; boundary=\"{boundary}\"\r\n\r\n");
    for part in parts {
        out.push_str(&format!("--{boundary}\r\n{part}"));
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    out
}

/// A file. CR and LF in its name and type were refused before.
fn attachment_part(filename: &str, mime_type: &str, bytes: &[u8]) -> String {
    let mime = if mime_type.is_ascii() && !mime_type.contains(['"', '\\']) {
        mime_type
    } else {
        "application/octet-stream"
    };
    let name = filename.replace(['"', '\\'], "_");
    format!(
        "Content-Type: {mime}; name=\"{name}\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         Content-Disposition: attachment; filename=\"{name}\"\r\n\r\n{}",
        base64_wrapped(bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input<'a>(
        to: &'a [String],
        cc: &'a [String],
        references: &'a [String],
        attachments: &'a [OutboxAttachment],
    ) -> OutgoingMessageInput<'a> {
        OutgoingMessageInput {
            from_name: Some("Alice"),
            from_addr: "alice@example.com",
            to,
            cc,
            subject: "Hello",
            message_id: "<m1@example.com>",
            in_reply_to: None,
            references,
            date_unix_secs: 1_683_398_910, // 2023-05-06T18:48:30Z
            text_body: "Hello World",
            html_body: None,
            attachments,
            calendar: None,
        }
    }

    fn default_to() -> Vec<String> {
        vec!["bob@example.net".to_owned()]
    }

    #[test]
    fn date_header_is_rfc2822_utc() {
        let to = default_to();
        let input = base_input(&to, &[], &[], &[]);
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(
            text.contains("Date: Sat, 06 May 2023 18:48:30 +0000\r\n"),
            "{text}"
        );
    }

    #[test]
    fn in_reply_to_and_references_present() {
        let to = default_to();
        let references = vec![
            "<m0@example.com>".to_owned(),
            "<m00@example.com>".to_owned(),
        ];
        let input = OutgoingMessageInput {
            in_reply_to: Some("<m0@example.com>"),
            ..base_input(&to, &[], &references, &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("In-Reply-To: <m0@example.com>\r\n"), "{text}");
        assert!(
            text.contains("References: <m0@example.com> <m00@example.com>\r\n"),
            "{text}"
        );
    }

    #[test]
    fn non_ascii_subject_is_rfc2047_encoded_and_roundtrips() {
        let to = default_to();
        let input = OutgoingMessageInput {
            subject: "Müller",
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("Subject: =?UTF-8?B?"), "{text}");
        // Round-trip through mail-parser.
        let message = mail_parser::MessageParser::default()
            .parse(&raw)
            .expect("parse");
        assert_eq!(message.subject(), Some("Müller"));
    }

    #[test]
    fn non_ascii_display_name_is_rfc2047_encoded() {
        let to = default_to();
        let input = OutgoingMessageInput {
            from_name: Some("Müller"),
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("From: =?UTF-8?B?"), "{text}");
    }

    #[test]
    fn attachment_roundtrips_through_mail_parser() {
        let to = default_to();
        let attachments = vec![OutboxAttachment {
            filename: "doc.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 synthetic"),
        }];
        let input = base_input(&to, &[], &[], &attachments);
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/mixed"), "{text}");
        assert!(
            text.contains("Content-Disposition: attachment; filename=\"doc.pdf\""),
            "{text}"
        );
        // Verify the base64 content is present in the output.
        assert!(
            text.contains("JVBERi0xLjQgc3ludGhldGlj"),
            "attachment content missing"
        );
        // Round-trip: mail-parser must parse the full message cleanly.
        let message = mail_parser::MessageParser::default()
            .parse(&raw)
            .expect("parse");
        assert_eq!(message.subject(), Some("Hello"));
    }

    #[test]
    fn all_lines_within_998_octets() {
        let to = default_to();
        let long_body = "A".repeat(5000);
        let input = OutgoingMessageInput {
            text_body: &long_body,
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        for line in raw.split(|&b| b == b'\n') {
            assert!(line.len() <= 998, "line too long: {} bytes", line.len());
        }
    }

    #[test]
    fn long_multibyte_subject_folds_and_roundtrips() {
        let subject = "Grüße 🦀 ".repeat(250);
        let encoded = encode_header_value(&subject);
        assert!(encoded.lines().all(|l| l.trim().len() <= 75));
        let raw = format!("Subject: {encoded}\r\n\r\nbody");
        let message = mail_parser::MessageParser::default()
            .parse(raw.as_bytes())
            .expect("message");
        assert_eq!(message.subject(), Some(subject.as_str()));
    }

    #[test]
    fn strict_crlf_throughout() {
        let to = default_to();
        let input = base_input(&to, &[], &[], &[]);
        let raw = build_rfc5322_message(&input).expect("build");
        assert!(ferripost_security::mime::has_strict_crlf(&raw));
    }

    #[test]
    fn zero_bcc_header() {
        let to = default_to();
        let input = base_input(&to, &[], &[], &[]);
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.to_ascii_lowercase().contains("bcc:"), "{text}");
    }

    #[test]
    fn crlf_injection_rejected() {
        let to = default_to();
        let input = OutgoingMessageInput {
            subject: "Hi\r\nBcc: evil@attacker.com",
            ..base_input(&to, &[], &[], &[])
        };
        assert!(build_rfc5322_message(&input).is_err());
        let input = OutgoingMessageInput {
            from_addr: "alice@example.com\r\n",
            ..base_input(&to, &[], &[], &[])
        };
        assert!(build_rfc5322_message(&input).is_err());
    }

    #[test]
    fn html_alternative_structure() {
        let to = default_to();
        let input = OutgoingMessageInput {
            html_body: Some("<p>Hello</p>"),
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/alternative"), "{text}");
        assert!(text.contains("text/plain"), "{text}");
        assert!(text.contains("text/html"), "{text}");
    }

    #[test]
    fn boundaries_are_random_not_derived_from_message_id() {
        let to = default_to();
        let attachments = vec![OutboxAttachment {
            filename: "a.bin".to_owned(),
            mime_type: "application/octet-stream".to_owned(),
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(b"x"),
        }];
        let input = base_input(&to, &[], &[], &attachments);
        let raw1 = build_rfc5322_message(&input).expect("build1");
        let raw2 = build_rfc5322_message(&input).expect("build2");
        // Two builds of the same input must produce different boundaries.
        assert_ne!(raw1, raw2, "boundaries must be CSPRNG-random");
    }

    #[test]
    fn an_invitation_is_readable_with_and_without_a_calendar() {
        let to = default_to();
        let calendar = CalendarMessage {
            method: "REQUEST".to_owned(),
            content: "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n".to_owned(),
        };
        let input = OutgoingMessageInput {
            html_body: Some("<p>Hello</p>"),
            calendar: Some(&calendar),
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let message = mail_parser::MessageParser::default()
            .parse(&raw)
            .expect("parse");
        let kinds: Vec<String> = message
            .parts
            .iter()
            .filter_map(|part| {
                use mail_parser::MimeHeaders;
                let kind = part.content_type()?;
                Some(format!("{}/{}", kind.ctype(), kind.subtype()?))
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "multipart/mixed",
                "multipart/alternative",
                "text/plain",
                "text/html",
                "text/calendar",
                "application/ics"
            ]
        );
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("method=REQUEST\r\n"), "{text}");

        let bad = CalendarMessage {
            method: "REQUEST\r\nBcc: x@example.invalid".to_owned(),
            ..calendar
        };
        let input = OutgoingMessageInput {
            calendar: Some(&bad),
            ..base_input(&to, &[], &[], &[])
        };
        assert!(build_rfc5322_message(&input).is_err());
    }

    #[test]
    fn an_image_in_the_html_becomes_a_part_of_the_mail() {
        let to = default_to();
        let html = "<p>Hi</p><img src=\"data:image/png;base64,iVBORw==\" alt=\"\">\
                    <img src=\"data:image/png;base64,%%\">";
        let input = OutgoingMessageInput {
            html_body: Some(html),
            ..base_input(&to, &[], &[], &[])
        };
        let raw = build_rfc5322_message(&input).expect("build");
        let message = mail_parser::MessageParser::default()
            .parse(&raw)
            .expect("parse");
        use mail_parser::MimeHeaders;
        let image = message
            .parts
            .iter()
            .find(|part| part.content_id().is_some())
            .expect("image part");
        assert_eq!(image.contents(), b"\x89PNG");
        let id = image.content_id().expect("id");
        let sent = message.body_html(0).expect("html");
        assert!(sent.contains(&format!("src=\"cid:{id}\" alt")), "{sent}");
        // What is no image stays as it was.
        assert!(sent.contains("data:image/png;base64,%%"), "{sent}");
        assert_eq!(
            message
                .attachments()
                .filter(|p| p.content_id().is_none())
                .count(),
            0
        );
    }
}
