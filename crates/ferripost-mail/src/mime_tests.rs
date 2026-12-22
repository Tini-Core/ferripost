use super::*;

#[test]
fn normalize_subject_strips_prefixes() {
    assert_eq!(normalize_subject("Re: Hello"), "hello");
    assert_eq!(normalize_subject("Fwd: Re: AW: Hi"), "hi");
    assert_eq!(normalize_subject("[list] Re: Topic"), "topic");
    assert_eq!(normalize_subject("WG: [123] News"), "news");
    assert_eq!(normalize_subject("  Sv:  Test  "), "test");
    assert_eq!(normalize_subject("No prefix"), "no prefix");
}

#[test]
fn sanitize_filename_strips_traversal_and_bidi() {
    assert_eq!(sanitize_filename(Some("../../etc/passwd"), "x"), "passwd");
    assert_eq!(sanitize_filename(Some("..\\..\\evil.exe"), "x"), "evil.exe");
    assert_eq!(sanitize_filename(Some("a\u{202e}bcd.txt"), "x"), "abcd.txt");
    assert_eq!(sanitize_filename(Some("a\0b.txt"), "x"), "ab.txt");
    assert_eq!(sanitize_filename(Some("..."), "fallback"), "fallback");
    assert_eq!(sanitize_filename(None, "fallback"), "fallback");
    assert_eq!(sanitize_filename(Some("normal.pdf"), "x"), "normal.pdf");
    assert_eq!(sanitize_filename(Some("a/b/c.txt"), "x"), "c.txt");
}

#[test]
fn html_to_text_is_linear_and_strips_scripts() {
    let html = "<p>Hello</p><script>evil()</script><style>.x{}</style><b>World</b>";
    let text = html_to_text(html);
    assert!(!text.contains("evil"));
    assert!(!text.contains(".x{}"));
    assert!(text.contains("Hello"));
    assert!(text.contains("World"));
}

#[test]
fn parses_multipart_with_attachment_and_calendar() {
    let raw = b"From: Alice <alice@example.invalid>\r\n\
                To: Bob <bob@example.invalid>\r\n\
                Subject: Meeting\r\n\
                Message-ID: <m1@example.invalid>\r\n\
                References: <r1@example.invalid>\r\n\
                List-Unsubscribe: <mailto:unsub@example.invalid>\r\n\
                List-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\
                Content-Type: multipart/mixed; boundary=BB\r\n\
                \r\n\
                --BB\r\n\
                Content-Type: multipart/alternative; boundary=AA\r\n\
                \r\n\
                --AA\r\n\
                Content-Type: text/plain\r\n\
                \r\n\
                Hello plain\r\n\
                --AA\r\n\
                Content-Type: text/html\r\n\
                \r\n\
                <p>Hello html</p>\r\n\
                --AA--\r\n\
                --BB\r\n\
                Content-Type: text/calendar; method=REQUEST\r\n\
                \r\n\
                BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n\
                --BB\r\n\
                Content-Type: application/pdf; name=\"doc.pdf\"\r\n\
                Content-Disposition: attachment; filename=\"../../doc.pdf\"\r\n\
                Content-Transfer-Encoding: base64\r\n\
                \r\n\
                QUJD\r\n\
                --BB--\r\n";
    let parser = RichMimeParser::new();
    let rich = parser.parse_rich(raw);
    assert_eq!(rich.subject.as_deref(), Some("Meeting"));
    // mail-parser strips angle brackets from Message-ID.
    assert_eq!(rich.message_id.as_deref(), Some("m1@example.invalid"));
    assert_eq!(rich.references, vec!["<r1@example.invalid>".to_owned()]);
    assert_eq!(
        rich.from.as_ref().map(|f| f.address.as_str()),
        Some("alice@example.invalid")
    );
    assert!(
        rich.plain_text
            .as_deref()
            .is_some_and(|t| t.contains("Hello plain"))
    );
    assert!(
        rich.untrusted_html
            .as_deref()
            .is_some_and(|h| h.contains("Hello html"))
    );
    assert_eq!(rich.calendar_parts.len(), 1);
    assert_eq!(rich.calendar_parts[0].method.as_deref(), Some("REQUEST"));
    assert_eq!(rich.attachments.len(), 1);
    assert_eq!(rich.attachments[0].filename.as_deref(), Some("doc.pdf"));
    assert!(rich.list_unsubscribe_post);
    assert!(rich.list_unsubscribe.is_some());
}

#[test]
fn preserves_signed_part_raw_span() {
    let raw = b"From: a@b.c\r\n\
                Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; micalg=pgp-sha256; boundary=SS\r\n\
                \r\n\
                --SS\r\n\
                Content-Type: text/plain\r\n\
                \r\n\
                Signed content here\r\n\
                --SS\r\n\
                Content-Type: application/pgp-signature\r\n\
                \r\n\
                iQEzBAAB\r\n\
                --SS--\r\n";
    let parser = RichMimeParser::new();
    let rich = parser.parse_rich(raw);
    let span = rich.signed_span.expect("signed span");
    assert_eq!(span.protocol.as_deref(), Some("application/pgp-signature"));
    assert_eq!(span.micalg.as_deref(), Some("pgp-sha256"));
    assert!(String::from_utf8_lossy(&span.signed_bytes).contains("Signed content here"));
    assert!(String::from_utf8_lossy(&span.signature_bytes).contains("iQEzBAAB"));
}

#[test]
fn mime_parser_trait_impl() {
    use crate::MimeParser;
    let raw = b"From: a@b.c\r\nSubject: Hi\r\n\r\nBody text";
    let parser = RichMimeParser::new();
    let parsed = parser.parse(raw).expect("parse");
    assert_eq!(parsed.subject, "Hi");
    assert_eq!(parsed.from.as_str(), "a@b.c");
    assert_eq!(parsed.plain_text, "Body text");
}

#[test]
fn html_to_text_bounds_deep_dom_nesting_without_stack_overflow() {
    let mut deep = String::new();
    deep.push_str("<p>top</p>");
    for _ in 0..3_000 {
        deep.push_str("<div>");
    }
    deep.push_str("too deep");
    for _ in 0..3_000 {
        deep.push_str("</div>");
    }
    let text = html_to_text(&deep);
    assert!(text.contains("top"));
    assert!(
        !text.contains("too deep"),
        "content beyond MAX_HTML_TEXT_DEPTH must be bounded"
    );
}

#[test]
fn extract_attachment_matches_part_id_and_filename_fallback() {
    let raw = concat!(
        "From: alice@example.com\r\n",
        "To: bob@example.com\r\n",
        "Subject: With attachment\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"bnd\"\r\n\r\n",
        "--bnd\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\n",
        "Hello body.\r\n",
        "--bnd\r\n",
        "Content-Type: application/pdf; name=\"invoice.pdf\"\r\n",
        "Content-Disposition: attachment; filename=\"invoice.pdf\"\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\n",
        "JVBERi0xLjQgdGVzdA==\r\n",
        "--bnd--\r\n",
    )
    .as_bytes();

    let parser = RichMimeParser::new();
    let rich = parser.parse_rich(raw);
    assert_eq!(rich.attachments.len(), 1);
    let att = &rich.attachments[0];
    assert_eq!(att.filename.as_deref(), Some("invoice.pdf"));

    // Exact part_id lookup
    let by_part = parser
        .extract_attachment(raw, &att.part_id, None)
        .expect("extract by part_id");
    assert_eq!(by_part, b"%PDF-1.4 test");

    // Filename fallback when part_id differs
    let by_name = parser
        .extract_attachment(raw, "99.99", Some("invoice.pdf"))
        .expect("extract by filename");
    assert_eq!(by_name, b"%PDF-1.4 test");
}

#[test]
fn images_inside_the_text_are_not_listed_as_attachments() {
    let html = Some("<img src=\"cid:logo@x\">");
    let visible = |mime, name, cid| is_visible_attachment(Some(mime), name, cid, html);
    assert!(!visible("image/png", Some("logo.png"), Some("logo@x")));
    // The same kind of part that the text does not show can be opened.
    assert!(visible("image/png", Some("photo.png"), Some("photo@x")));
    assert!(visible("application/pdf", Some("a.pdf"), None));
    // Invitations are shown as a card; a file the sender named stays.
    assert!(!visible("text/calendar", None, None));
    assert!(visible("text/calendar", Some("plan.ics"), None));
}
