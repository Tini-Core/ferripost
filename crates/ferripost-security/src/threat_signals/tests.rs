use super::*;

fn analyzer() -> LocalThreatAnalyzer {
    LocalThreatAnalyzer::new()
}

/// Assembles a string from fragments (payloads are often built dynamically).
fn asm(parts: &[&str]) -> String {
    parts.concat()
}

fn brands() -> HashMap<String, Vec<String>> {
    let mut m = HashMap::new();
    m.insert("paypal".to_string(), vec!["paypal.com".to_string()]);
    m
}

#[test]
fn clean_mail_is_clear() {
    let input = ThreatInput {
        sender_name: Some("Bob".to_string()),
        sender_address: Some("bob@example.com".to_string()),
        spf: AuthResult::Pass,
        dkim: AuthResult::Pass,
        dmarc: AuthResult::Pass,
        subject: "Lunch tomorrow?".to_string(),
        text: "Are you free at noon?".to_string(),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.level == ThreatLevel::Clear,
        "expected Clear, score {}",
        a.score
    );
    assert!(a.signals.is_empty());
}

#[test]
fn reply_to_mismatch_is_suspicious() {
    let input = ThreatInput {
        sender_address: Some("alice@corp.example".to_string()),
        reply_to: Some("bob@evil.example".to_string()),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(a.level == ThreatLevel::Suspicious, "score {}", a.score);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::ReplyToMismatch)
    );
}

#[test]
fn forged_brand_mismatch_link_and_double_ext_is_dangerous() {
    let attachment = asm(&["invoice.pdf", ".exe"]);
    let input = ThreatInput {
        sender_name: Some("PayPal Support".to_string()),
        sender_address: Some("support@evil.example".to_string()),
        links: vec![(
            asm(&["https://paypal.com"]),
            asm(&["https://evil.example/phish"]),
        )],
        attachment_names: vec![attachment],
        brands: brands(),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(a.level == ThreatLevel::Dangerous, "score {}", a.score);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::BrandImpersonation)
    );
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::LinkMismatch)
    );
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::DangerousAttachment)
    );
}

#[test]
fn dmarc_failure_is_flagged() {
    let input = ThreatInput {
        sender_address: Some("a@example.com".to_string()),
        dmarc: AuthResult::Fail,
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::AuthFailure)
    );
}

#[test]
fn active_content_in_html_is_flagged() {
    let input = ThreatInput {
        html: asm(&["<scr", "ipt>alert(1)</scr", "ipt>"]),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::ScriptInHtml)
    );
}

// ----- P1: hosted-tenant sibling domains are NOT same-site (PSL-backed) -----

#[test]
fn sibling_hosted_tenants_are_not_same_domain() {
    // Direct unit checks of the PSL-backed same_domain rule: private
    // suffixes make each tenant its own registrable domain.
    assert!(!same_domain("evil.github.io", "trusted.github.io"));
    assert!(!same_domain("a.pages.dev", "b.pages.dev"));
    assert!(!same_domain("x.netlify.app", "y.netlify.app"));
    assert!(!same_domain("myapp.herokuapp.com", "other.herokuapp.com"));
    assert!(!same_domain("a.appspot.com", "b.appspot.com"));
    assert!(!same_domain(
        "bucket.s3.amazonaws.com",
        "other.s3.amazonaws.com"
    ));
    assert!(!same_domain("a.vercel.app", "b.vercel.app"));
    assert!(!same_domain("a.web.app", "b.web.app"));
    // Exact same tenant is still same-site.
    assert!(same_domain("evil.github.io", "evil.github.io"));
    // Non-hosted domains keep the registrable-domain behavior.
    assert!(same_domain("mail.paypal.com", "paypal.com"));
    assert!(same_domain("a.example.com", "b.example.com"));
    assert!(!same_domain("evil.example", "paypal.com"));
    // A lookalike that merely ends with the suffix string is not a tenant:
    // `notgithub.io` is its own registrable domain under the plain `io` rule.
    assert!(same_domain("notgithub.io", "notgithub.io"));
    assert!(same_domain("www.notgithub.io", "notgithub.io"));
}

#[test]
fn psl_handles_private_and_multi_label_suffixes() {
    // Regression tests for the real Public Suffix List (review finding 20):
    // private suffixes and multi-label public suffixes must not collapse
    // distinct sites into one registrable domain.
    assert_eq!(
        registrable_domain("evil.github.io").as_deref(),
        Some("evil.github.io")
    );
    assert_eq!(
        registrable_domain("bucket.s3.amazonaws.com").as_deref(),
        Some("bucket.s3.amazonaws.com")
    );
    assert_eq!(
        registrable_domain("service.co.uk").as_deref(),
        Some("service.co.uk")
    );
    assert_eq!(
        registrable_domain("www.service.co.uk").as_deref(),
        Some("service.co.uk")
    );
    assert_eq!(
        registrable_domain("a.service.co.uk").as_deref(),
        Some("service.co.uk")
    );
    // Subdomains of one registrable domain are same-site even under a
    // multi-label suffix; distinct registrable domains are not.
    assert!(same_domain("a.service.co.uk", "b.service.co.uk"));
    assert!(!same_domain("service.co.uk", "other.co.uk"));
    assert!(same_domain("mail.service.co.uk", "service.co.uk"));
    // Plain two-label domains behave as before.
    assert_eq!(
        registrable_domain("mail.paypal.com").as_deref(),
        Some("paypal.com")
    );
}

#[test]
fn sibling_github_io_tenant_link_mismatch_is_flagged() {
    // Link text shows a trusted github.io tenant; the href goes to a
    // sibling (attacker) tenant. Must be flagged, not treated as same-site.
    let input = ThreatInput {
        links: vec![(
            "https://trusted.github.io/project".to_string(),
            "https://evil.github.io/phish".to_string(),
        )],
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::LinkMismatch),
        "sibling github.io tenants must trigger LinkMismatch: {:?}",
        a.signals
    );
}

#[test]
fn sibling_hosted_tenant_reply_to_mismatch_is_flagged() {
    let input = ThreatInput {
        sender_address: Some("alice@trusted.github.io".to_string()),
        reply_to: Some("bob@evil.github.io".to_string()),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::ReplyToMismatch),
        "sibling hosted tenants must not count as same domain"
    );
}

// ----- P1: punycode/IDN homoglyph scoring -----

#[test]
fn punycode_idn_homoglyph_scores_suspicious_or_dangerous() {
    // `xn--pypal-4ve.com` decodes to `pаypal.com` with a Cyrillic `а`.
    // The punycode signal (1.0) plus the decoded mixed-script homoglyph
    // signal (4.0) must push the score well past Clear.
    let input = ThreatInput {
        links: vec![(
            "https://paypal.com".to_string(),
            "https://xn--pypal-4ve.com/".to_string(),
        )],
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.level == ThreatLevel::Suspicious || a.level == ThreatLevel::Dangerous,
        "punycode IDN homoglyph must not be Clear, got {:?} (score {})",
        a.level,
        a.score
    );
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::PunycodeLink),
        "punycode link signal expected"
    );
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::HomoglyphDomain),
        "decoded IDN must trigger the mixed-script homoglyph check: {:?}",
        a.signals
    );
}

#[test]
fn punycode_sender_domain_homoglyph_is_flagged() {
    // Sender domain is a punycode-encoded IDN lookalike of paypal.com.
    let input = ThreatInput {
        sender_address: Some("support@xn--pypal-4ve.com".to_string()),
        sender_name: Some("PayPal Support".to_string()),
        brands: brands(),
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::HomoglyphDomain),
        "IDN-decoded sender domain must trigger homoglyph check: {:?}",
        a.signals
    );
    assert!(
        a.level == ThreatLevel::Suspicious || a.level == ThreatLevel::Dangerous,
        "got {:?} (score {})",
        a.level,
        a.score
    );
}

#[test]
fn idn_decode_helper_decodes_punycode() {
    let decoded = decode_idn_host("xn--pypal-4ve.com");
    assert!(
        !decoded.is_ascii(),
        "decoded IDN must contain non-ASCII chars, got {decoded}"
    );
    // Plain ASCII hosts pass through unchanged.
    assert_eq!(decode_idn_host("example.com"), "example.com");
}

// ----- P1: `@` in URL path is NOT userinfo credentials -----

#[test]
fn url_path_at_user_is_not_flagged_as_credentials() {
    // `https://example.com/@user/post` has the `@` in the path, not in the
    // userinfo part. Proper URL parsing must not flag it.
    let input = ThreatInput {
        links: vec![(
            "https://example.com/@user/post".to_string(),
            "https://example.com/@user/post".to_string(),
        )],
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        !a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::UserinfoLink),
        "@ in URL path must not trigger userinfo detection: {:?}",
        a.signals
    );
}

#[test]
fn real_userinfo_credentials_are_still_flagged() {
    // `https://bank.example@evil.example/` puts the fake host in userinfo.
    let input = ThreatInput {
        links: vec![(
            "https://bank.example".to_string(),
            "https://bank.example@evil.example/".to_string(),
        )],
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals
            .iter()
            .any(|s| s.kind == ThreatSignalKind::UserinfoLink),
        "real userinfo credentials must still be flagged: {:?}",
        a.signals
    );
}

#[test]
fn raw_ip_link_is_flagged() {
    let input = ThreatInput {
        links: vec![("click".to_string(), "https://192.168.0.1/".to_string())],
        ..Default::default()
    };
    let a = analyzer().assess(&input);
    assert!(
        a.signals.iter().any(|s| s.kind == ThreatSignalKind::IpLink),
        "raw IP host must be flagged: {:?}",
        a.signals
    );
}
