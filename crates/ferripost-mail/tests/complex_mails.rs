//! Made-up mails as real programs send them, from the wire to the document of
//! the mail view. Each one once lost something on the way.

use std::collections::HashMap;

use ferripost_mail::mime::{RichMimeParser, RichParsedMessage};
use ferripost_security::{
    InlineImage, MailHtmlSanitizer, SanitizeOptions, SanitizedMailHtml, build_mail_srcdoc,
};

macro_rules! mail {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/complex-mails/", $name, ".eml")).as_slice()
    };
}

struct Shown {
    parsed: RichParsedMessage,
    clean: SanitizedMailHtml,
    document: String,
}

fn show(wire: &[u8], remote_images_allowed: bool) -> Shown {
    let parser = RichMimeParser::new();
    let parsed = parser.parse_rich(wire);
    let mut inline_cid_images = HashMap::new();
    for part in &parsed.attachments {
        if let Some(name) = &part.content_id {
            let image = InlineImage {
                mime_type: part.mime_type.clone().unwrap_or_default(),
                bytes: parser
                    .extract_attachment(wire, &part.part_id, None)
                    .expect("part"),
            };
            inline_cid_images.insert(name.clone(), image);
        }
    }
    let html = parsed.untrusted_html.as_deref().expect("the mail has HTML");
    let clean = MailHtmlSanitizer::new()
        .sanitize_with_options(
            html,
            &SanitizeOptions {
                remote_images_allowed,
                inline_cid_images,
            },
        )
        .expect("clean");
    let document = build_mail_srcdoc(&clean, remote_images_allowed, 1.0);
    Shown {
        parsed,
        clean,
        document,
    }
}

#[test]
fn a_newsletter_keeps_its_design() {
    let shown = show(mail!("newsletter"), false);
    // The rules of its style sheet, for narrow views too, but not dark colors.
    for rule in [
        ".preheader{display:none !important",
        ".price > strong{color:#c2410c",
        "@media only screen and (max-width: 480px)",
    ] {
        assert!(shown.document.contains(rule), "{rule}");
    }
    assert!(!shown.document.contains("#111111"));
    assert!(shown.document.contains("<body bgcolor=\"#eaf1f6\""));
    // Six pictures, one spacer and the one behind the title.
    assert_eq!(shown.clean.blocked_remote_images, 8);
    assert_eq!(shown.clean.stripped_tracking_pixels, 2);
    assert!(!shown.document.contains("img.nordlicht.example"));

    let shown = show(mail!("newsletter"), true);
    let picture = |name: &str| format!("https://img.nordlicht.example/{name}.png");
    for name in ["hero", "slice4", "fjord", "hut"] {
        assert!(shown.document.contains(&picture(name)), "{name}");
    }
    for never in ["track.nordlicht", "fonts.nordlicht", "http://img"] {
        assert!(!shown.document.contains(never), "{never}");
    }
}

#[test]
fn a_mail_inside_of_a_form_in_windows_letters_is_readable() {
    let shown = show(mail!("order-wide-form"), false);
    assert!(
        shown
            .clean
            .html
            .contains("Schöne Grüße aus Köln – Ihr Müller")
    );
    assert!(shown.clean.html.contains("„Förde“"));
    assert!(shown.clean.html.contains("118,50 €"));
    assert!(!shown.clean.html.contains("<form"));
    assert!(!shown.clean.html.contains("<input"));
}

#[test]
fn a_word_mail_keeps_its_lines_and_pictures() {
    let shown = show(mail!("outlook-reply"), false);
    assert!(shown.document.contains("div.MsoNormal{margin:0cm;"));
    assert!(
        shown
            .document
            .contains("table.MsoNormalTable td{border:solid #8EAADB 1.0pt")
    );
    assert_eq!(shown.document.matches("data:image/png;base64,").count(), 2);
}

#[test]
fn all_parts_of_an_apple_mail_are_shown() {
    let shown = show(mail!("apple-mail-parts"), false);
    for text in ["Erster Teil", "Zweiter Teil", "Hafenliste &lt;liste"] {
        assert!(shown.clean.html.contains(text), "{text}");
    }
    assert_eq!(shown.parsed.attachments.len(), 1);
}

#[test]
fn a_long_exchange_is_complete() {
    let shown = show(mail!("long-thread"), false);
    assert!(shown.clean.html.contains("Die älteste Nachricht"));
}

#[test]
fn old_japanese_letters_are_readable() {
    let shown = show(mail!("japanese-legacy"), false);
    assert!(shown.clean.html.contains("会議は<b>月曜日</b>です"));
}

#[test]
fn a_mail_of_plain_text_stays_plain_text() {
    let mail = RichMimeParser::new().parse_rich(mail!("plain-text"));
    assert_eq!(mail.untrusted_html, None);
    let text = mail.plain_text.expect("text");
    assert!(text.contains("1 < 2 Uhr"));
    assert!(text.contains("> Wann?"));
}

#[test]
fn styles_cannot_load_or_run_anything() {
    let shown = show(mail!("hostile-styles"), false);
    // The only trace is the text that tried to break out, as a CSS string.
    let left = shown.document.replace(
        "<\\/style><img src=https://evil.example/breakout.png onerror=alert(1)>",
        "",
    );
    assert_ne!(left, shown.document);
    for never in [
        "evil.example",
        "alert",
        "@import",
        "@font-face",
        "expression",
    ] {
        assert!(!left.contains(never), "{never}");
    }

    // With pictures allowed, only ordinary ones may load.
    let shown = show(mail!("hostile-styles"), true);
    for never in [
        "a.css",
        "b.css",
        "nested.css",
        "f.woff",
        "set.png",
        "hover.png",
        "print.png",
        "svg.png",
        "poster.png",
        "v.mp4\" ",
        "evil.example/px",
        "evil.example/line",
        "evil.example/frame",
    ] {
        assert!(!shown.document.contains(never), "{never}");
    }
    assert!(shown.document.contains("https://evil.example/bg.png"));
}
