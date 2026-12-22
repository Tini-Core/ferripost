use super::domains::{is_homoglyph_host, lookalike_brand, same_domain};
use super::*;

fn from(name: &str, address: &str) -> ThreatInput {
    ThreatInput {
        sender_name: Some(name.to_owned()),
        sender_address: Some(address.to_owned()),
        ..ThreatInput::default()
    }
}

fn with_html(html: &str) -> ThreatInput {
    ThreatInput {
        html: html.to_owned(),
        text: "x".repeat(200),
        ..from("Bob", "bob@example.com")
    }
}

fn codes(input: &ThreatInput) -> Vec<String> {
    mail_signals(input).codes()
}

fn assess(input: &ThreatInput) -> ThreatAssessment {
    ThreatAssessment::new(mail_signals(input), None, false)
}

#[test]
fn an_ordinary_mail_has_no_signals() {
    let input = ThreatInput {
        subject: "Lunch tomorrow?".to_owned(),
        text: "Are you free at noon?".to_owned(),
        spf: AuthResult::Pass,
        dkim: AuthResult::Pass,
        dmarc: AuthResult::Pass,
        ..from("Bob", "bob@example.com")
    };
    assert_eq!(mail_signals(&input), MailSignals::default());
    assert_eq!(assess(&input).phishing.level, ThreatLevel::Clear);
}

#[test]
fn an_organization_newsletter_with_unsubscribe_text_stays_clear() {
    let input = ThreatInput {
        subject: "Our March digest".to_owned(),
        ..with_html(r#"<a href="https://news.example.com/x">Read more</a>"#)
    };
    assert!(codes(&input).is_empty());
}

#[test]
fn sender_checks() {
    let mut reply = from("Alice", "alice@corp.example");
    reply.reply_to = vec!["bob@evil.example".to_owned()];
    assert_eq!(codes(&reply), ["reply_to_differs"]);
    reply.reply_to = vec!["bob@mail.corp.example".to_owned()];
    assert!(codes(&reply).is_empty());

    for (name, address, expected) in [
        (
            "service@bank.example",
            "x@evil.example",
            "display_name_domain",
        ),
        ("PayPal Service", "service@gmail.com", "brand_freemail"),
        (
            "PayPal Service",
            "service@evil.example",
            "brand_other_domain",
        ),
        ("Anna Berg, CEO", "anna@gmx.de", "executive_freemail"),
        ("Support", "x@paypa1.com", "lookalike_sender"),
        ("Support", "x@xn--pypal-4ve.com", "homoglyph_sender"),
    ] {
        assert_eq!(codes(&from(name, address)), [expected], "{name} {address}");
    }
    for (name, address) in [
        ("PayPal", "service@mail.paypal.com"),
        ("Support", "x@paypal-community.com"),
        ("Почта", "x@xn--e1afmkfd.xn--p1ai"),
    ] {
        assert!(codes(&from(name, address)).is_empty(), "{name} {address}");
    }
}

#[test]
fn authentication_and_server_flags() {
    let mut input = from("Bob", "bob@example.com");
    input.spf = AuthResult::Softfail;
    assert_eq!(codes(&input), ["auth_fail"]);
    input.dmarc = AuthResult::Fail;
    input.server_spam_flag = true;
    assert_eq!(codes(&input), ["dmarc_fail", "server_spam"]);
}

#[test]
fn link_checks_count_their_findings() {
    for (html, expected) in [
        (
            r#"<a href="https://evil.example/a">https://paypal.com</a> <a class=x href='https://evil.example/b'><b>www.paypal.com</b></a>"#,
            "link_mismatch:2",
        ),
        (r#"<a href="http://192.0.2.7/login">Login</a>"#, "ip_link:1"),
        (
            r#"<a href="https://xn--mnchen-3ya.example/">x</a>"#,
            "punycode_link:1",
        ),
        (
            r#"<a href="https://xn--pypal-4ve.com/">x</a>"#,
            "homoglyph_link:1",
        ),
        (r#"<a href="https://g00gle.de/">x</a>"#, "lookalike_link:1"),
        (
            r#"<a href="https://bank.example@evil.example/">x</a>"#,
            "userinfo_link:1",
        ),
        (r#"<a href="javascript:alert(1)">x</a>"#, "script_link:1"),
        (r#"<a href="https://bit.ly/abc">x</a>"#, "shortener_link:1"),
    ] {
        assert_eq!(codes(&with_html(html)), [expected], "{html}");
    }
    // An `@` in the path is not a user name.
    assert!(
        codes(&with_html(
            r#"<a href="https://example.com/@user/post">x</a>"#
        ))
        .is_empty()
    );
}

#[test]
fn links_are_read_from_anchor_tags_only() {
    let links = extract_links(
        "<article><abbr href=\"x\">no</abbr><A HREF=\"https://a.example/?x=1&amp;y=2\">One&nbsp;<b>two</b></A><a name=x>no</a><a href=https://b.example>ü",
    );
    assert_eq!(
        links,
        [
            (
                "One two".to_owned(),
                "https://a.example/?x=1&y=2".to_owned()
            ),
            ("ü".to_owned(), "https://b.example".to_owned()),
        ]
    );
}

#[test]
fn hosted_tenants_are_different_sites() {
    for (a, b) in [
        ("evil.github.io", "trusted.github.io"),
        ("a.pages.dev", "b.pages.dev"),
        ("a.vercel.app", "b.vercel.app"),
        ("evil.example", "paypal.com"),
        ("shop.example.co.uk", "other.co.uk"),
    ] {
        assert!(!same_domain(a, b), "{a} {b}");
    }
    assert!(same_domain("mail.paypal.com", "paypal.com"));
    assert!(same_domain("evil.github.io", "evil.github.io"));
    assert_eq!(
        codes(&with_html(
            r#"<a href="https://evil.github.io/login">https://trusted.github.io</a>"#
        )),
        ["link_mismatch:1"]
    );
}

#[test]
fn text_tricks() {
    let mut input = from("Bob", "bob@example.com");
    input.subject = "P\u{430}ypal".to_owned();
    assert_eq!(codes(&input), ["mixed_script:1"]);
    input.subject = "Pass\u{200b}word".to_owned();
    assert_eq!(codes(&input), ["invisible_chars"]);
    input.subject = "Hello".to_owned();
    input.attachment_names = vec!["report\u{202e}fdp.exe".to_owned()];
    assert_eq!(codes(&input), ["bidi_control", "dangerous_attachment:1"]);
}

#[test]
fn attachments() {
    let names = ["a.exe", "b.docm", "c.html", "invoice.pdf.scr", "d.pdf"];
    let input = ThreatInput {
        attachment_names: names.map(str::to_owned).to_vec(),
        ..from("Bob", "bob@example.com")
    };
    assert_eq!(
        codes(&input),
        [
            "dangerous_attachment:2",
            "macro_attachment:1",
            "html_attachment:1",
            "double_extension:1"
        ]
    );
}

#[test]
fn pressure_requests_and_spam_wording() {
    let mut input = from("Bob", "bob@example.com");
    // Pressure alone is no signal; it needs a link.
    input.text = "Ihr Konto wurde gesperrt.".to_owned();
    assert!(codes(&input).is_empty());
    input.text.push_str(" https://example.com/x");
    assert_eq!(codes(&input), ["urgency_language"]);

    for (text, expected) in [
        ("Bitte senden Sie uns Ihre Kontodaten.", "sensitive_request"),
        (
            "The payment is confidential, tell nobody.",
            "confidential_payment",
        ),
        ("You have won the big prize", "spam_phrases:1"),
    ] {
        input.text = text.to_owned();
        assert_eq!(codes(&input), [expected], "{text}");
    }
    input.text = "Unsere Bankverbindung steht auf der Rechnung.".to_owned();
    assert!(codes(&input).is_empty());

    input.subject = "GEWINNEN SIE JETZT".to_owned();
    assert_eq!(codes(&input), ["shouting_subject"]);
}

#[test]
fn html_layout_signals() {
    let mut input = with_html("<form action=x><input type=password></form>");
    assert_eq!(codes(&input), ["credential_form"]);
    input.html = "<span style=\"font-size:0px;\">x</span>".repeat(5);
    assert_eq!(codes(&input), ["hidden_text"]);
    input.html = "<img src=x>".to_owned();
    input.text = "Hi".to_owned();
    assert_eq!(codes(&input), ["image_only"]);
}

#[test]
fn a_known_sender_lowers_only_the_spam_score() {
    let mut input = from("Bob", "bob@example.com");
    input.dmarc = AuthResult::Fail;
    let before = mail_signals(&input);
    input.known_sender = true;
    let after = mail_signals(&input);
    assert_eq!(before.phishing_score, after.phishing_score);
    assert_eq!((before.spam_score, after.spam_score), (2, 0));
}

#[test]
fn levels_combine_rules_and_model() {
    use ThreatLevel::{Clear, Dangerous, Suspicious};
    for (model, rules, expected) in [
        (None, 0, Clear),
        (None, 2, Clear),
        (None, 3, Suspicious),
        (None, 6, Dangerous),
        (Some(0.0), 3, Suspicious),
        (Some(0.79), 0, Clear),
        (Some(0.8), 0, Suspicious),
        (Some(0.8), 3, Dangerous),
        (Some(1.4), 0, Dangerous),
        (Some(f64::NAN), 0, Clear),
    ] {
        assert_eq!(
            combined_level(model, rules, RULES_PHISHING_HIGH),
            expected,
            "{model:?} {rules}"
        );
    }
}

#[test]
fn a_higher_score_never_lowers_the_level() {
    let rank = |level| match level {
        ThreatLevel::Clear => 0,
        ThreatLevel::Suspicious => 1,
        ThreatLevel::Dangerous => 2,
    };
    let models: Vec<Option<f64>> = std::iter::once(None)
        .chain((0..=20).map(|step| Some(f64::from(step) / 10.0)))
        .collect();
    for high in [RULES_PHISHING_HIGH, RULES_SPAM_HIGH] {
        for rules in 0..MAX_SCORE {
            for pair in models.windows(2) {
                assert!(
                    rank(combined_level(pair[0], rules, high))
                        <= rank(combined_level(pair[1], rules, high))
                );
            }
            for model in &models {
                assert!(
                    rank(combined_level(*model, rules, high))
                        <= rank(combined_level(*model, rules + 1, high))
                );
            }
        }
    }
}

#[test]
fn only_the_model_can_confirm_a_move_to_junk() {
    let mut input = from("PayPal", "x@paypa1.com");
    input.dmarc = AuthResult::Fail;
    let rules_only = assess(&input);
    assert_eq!(rules_only.phishing.level, ThreatLevel::Dangerous);
    assert!(!rules_only.phishing.confirmed_by_model());
    let confirmed = ThreatAssessment::new(
        mail_signals(&input),
        Some(("clef".to_owned(), Some(0.9), Some(0.1))),
        false,
    );
    assert!(confirmed.phishing.confirmed_by_model());
    assert!(!confirmed.spam.confirmed_by_model());
}

#[test]
fn hostile_input_is_bounded() {
    let input = ThreatInput {
        html: "<a href=ü".repeat(100_000),
        text: "ü".repeat(100_000),
        subject: "<a".repeat(1_000),
        sender_name: Some("ü".repeat(10_000)),
        sender_address: Some("@".repeat(100)),
        ..ThreatInput::default()
    };
    let signals = mail_signals(&input);
    assert!(signals.phishing_score <= MAX_SCORE && signals.spam_score <= MAX_SCORE);
}

#[test]
fn lookalike_helpers() {
    assert_eq!(lookalike_brand("rnicrosoft-login.net"), Some("microsoft"));
    assert_eq!(lookalike_brand("microsoft.com"), None);
    assert!(is_homoglyph_host("p\u{430}ypal.com"));
    assert!(!is_homoglyph_host("пример.рф"));
}
