use crate::mime::{RichMimeParser, RichParsedMessage};

fn parse(content_type: &str, body: &[u8]) -> RichParsedMessage {
    let mut wire = format!(
        "From: a@example.org\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: {content_type}\r\n\r\n"
    )
    .into_bytes();
    wire.extend_from_slice(body);
    RichMimeParser::new().parse_rich(&wire)
}

fn html(content_type: &str, body: &[u8]) -> String {
    parse(content_type, body).untrusted_html.unwrap_or_default()
}

#[test]
fn a_mail_without_html_has_none() {
    let mail = parse("text/plain; charset=utf-8", b"1 < 2\r\n> quoted");
    assert_eq!(mail.untrusted_html, None);
    assert_eq!(mail.plain_text.as_deref(), Some("1 < 2\r\n> quoted"));
}

#[test]
fn letters_without_a_declared_charset_are_readable() {
    // Nothing declared: Windows letters.
    assert_eq!(
        html("text/html", b"<p>Gr\xfc\xdfe \x80</p>"),
        "<p>Grüße €</p>"
    );
    // Nothing declared, but valid UTF-8, whatever the mail says inside.
    let utf8 = "<meta charset=iso-8859-1><p>Grüße</p>";
    assert_eq!(html("text/html", utf8.as_bytes()), utf8);
    // Declared only inside.
    let mut mail = b"<META http-equiv=Content-Type content=\"text/html; charset=koi8-r\">".to_vec();
    mail.extend_from_slice(b"\xf0\xd2\xc9\xd7\xc5\xd4");
    assert!(html("text/html", &mail).ends_with("Привет"));
    // Declared wrong.
    assert_eq!(html("text/html; charset=us-ascii", b"Gr\xfc\xdfe"), "Grüße");
    assert_eq!(html("text/html; charset=utf-8", b"Gr\xfc\xdfe"), "Grüße");
    assert_eq!(
        html("text/html; charset=iso-8859-1", b"\x84Hi\x93 \x96 5 \x80"),
        "„Hi“ – 5 €"
    );
}

#[test]
fn one_damaged_letter_does_not_spoil_the_others() {
    let mut mail = "Grüße aus Köln".as_bytes().to_vec();
    mail.push(0xc3);
    assert_eq!(
        html("text/html; charset=utf-8", &mail),
        "Grüße aus Köln\u{fffd}"
    );
}

#[test]
fn encoded_parts_are_repaired_too() {
    let quoted = b"--b\r\nContent-Type: text/html\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>Gr=FC=DFe</p>\r\n--b--\r\n";
    assert_eq!(html("multipart/mixed; boundary=b", quoted), "<p>Grüße</p>");
    // "Grüße" in Latin-1.
    let base64 = b"--b\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\nR3L832U=\r\n--b--\r\n";
    let mail = parse("multipart/mixed; boundary=b", base64);
    assert_eq!(mail.plain_text.as_deref(), Some("Grüße"));
}

#[test]
fn every_part_of_the_text_is_shown() {
    let mail = parse(
        "multipart/mixed; boundary=b",
        b"--b\r\nContent-Type: text/plain\r\n\r\nbefore\r\n--b\r\nContent-Type: image/png\r\n\r\nx\r\n--b\r\nContent-Type: text/plain\r\n\r\nafter\r\n--b--\r\n",
    );
    assert_eq!(mail.plain_text.as_deref(), Some("before\n\nafter"));
    assert_eq!(mail.untrusted_html, None);
}

/// The other form of the same text must not appear a second time.
#[test]
fn alternatives_are_not_joined() {
    let mail = parse(
        "multipart/mixed; boundary=b",
        b"--b\r\nContent-Type: multipart/alternative; boundary=c\r\n\r\n--c\r\nContent-Type: text/plain\r\n\r\nplain\r\n--c\r\nContent-Type: text/html\r\n\r\n<p>rich</p>\r\n--c--\r\n--b\r\nContent-Type: text/plain\r\n\r\na < list\r\n--b--\r\n",
    );
    assert_eq!(
        mail.untrusted_html.as_deref(),
        Some("<p>rich</p>\n<div style=\"white-space:pre-wrap\">a &lt; list</div>")
    );
    assert_eq!(mail.plain_text.as_deref(), Some("plain\n\na < list"));
}
