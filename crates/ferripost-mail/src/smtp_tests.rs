use super::*;

#[test]
fn classify_errors() {
    assert_eq!(
        classify_send_error(Some(451), DeliveryPhase::PreData),
        SendErrorKind::Transient
    );
    assert_eq!(
        classify_send_error(Some(550), DeliveryPhase::PostData),
        SendErrorKind::Permanent
    );
    assert_eq!(
        classify_send_error(Some(535), DeliveryPhase::PreData),
        SendErrorKind::Permanent
    );
    assert_eq!(
        classify_send_error(None, DeliveryPhase::PostData),
        SendErrorKind::Unknown
    );
    assert_eq!(
        classify_send_error(None, DeliveryPhase::PreData),
        SendErrorKind::Transient
    );
}

#[test]
fn crlf_injection_rejected() {
    assert!(validate_address("bob@example.invalid").is_ok());
    assert!(validate_address("bob\r\nRCPT TO:<evil@evil>@example.invalid").is_err());
    assert!(validate_address("bob\n@example.invalid").is_err());
    assert!(validate_address("bob@example.invalid\u{0}").is_err());
    assert!(validate_address("bob <bob@example.invalid>").is_err());
    assert!(validate_address("a@b,c@d").is_err());
    assert!(validate_address("no-at-sign").is_err());
    assert!(validate_address("@no-local").is_err());
    assert!(validate_address("no-domain@").is_err());
    assert!(validate_address("").is_err());
}

#[test]
fn envelope_requires_recipients() {
    assert!(OutgoingEnvelope::new("a@b.cd", vec![], vec![], vec![]).is_err());
    let env = OutgoingEnvelope::new(
        "a@b.cd",
        vec!["x@y.zd".to_owned()],
        vec![],
        vec!["secret@hidden.example".to_owned()],
    )
    .expect("envelope");
    assert_eq!(env.all_recipients().len(), 2);
}

#[test]
fn envelope_rejects_crlf_in_any_role() {
    assert!(
        OutgoingEnvelope::new(
            "a@b.cd",
            vec!["x@y.zd\r\nBcc: evil@evil".to_owned()],
            vec![],
            vec![]
        )
        .is_err()
    );
    assert!(OutgoingEnvelope::new("a@b.cd", vec![], vec![], vec!["x@y.zd\n".to_owned()]).is_err());
}

#[test]
fn config_debug_is_redacted() {
    let config = SmtpConfig {
        host: "smtp.example.invalid".to_owned(),
        port: 465,
        implicit_tls: true,
        username: Some("user@example.invalid".to_owned()),
        credential: Some(Zeroizing::new("SYNTHETIC-SECRET-MARKER".to_owned())),
        xoauth2: false,
        loopback_verifier: None,
    };
    let debug = format!("{config:?}");
    assert!(!debug.contains("SYNTHETIC-SECRET-MARKER"));
    assert!(!debug.contains("user@example.invalid"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn envelope_debug_hides_bcc_addresses() {
    let env = OutgoingEnvelope::new(
        "a@b.cd",
        vec!["x@y.zd".to_owned()],
        vec![],
        vec!["secret-bcc@hidden.example".to_owned()],
    )
    .expect("envelope");
    let debug = format!("{env:?}");
    assert!(!debug.contains("secret-bcc@hidden.example"));
}

#[test]
fn dot_stuffing_is_byte_exact() {
    let raw = b"From: a@b.cd\r\n\r\n.line one\r\n..line two\r\nnormal\r\n";
    let data = dot_stuff(raw);
    assert!(data.starts_with(b"From: a@b.cd\r\n\r\n..line one\r\n...line two\r\n"));
    assert!(data.ends_with(b".\r\n"));
}

#[tokio::test]
async fn wire_transport_rejects_bare_cr_before_connect() {
    let transport = WireSmtpTransport::new();
    let config = SmtpConfig {
        host: "127.0.0.1".to_owned(),
        port: 1,
        implicit_tls: true,
        username: None,
        credential: None,
        xoauth2: false,
        loopback_verifier: None,
    };
    let env =
        OutgoingEnvelope::new("a@b.cd", vec!["x@y.zd".to_owned()], vec![], vec![]).expect("env");
    let err = transport
        .send_mail(
            &config,
            &env,
            b"From: a@b.cd\r\n\r\nbare\r.\r\n",
            &CancellationToken::new(),
        )
        .await
        .expect_err("bare CR must be rejected");
    assert_eq!(err.kind, SendFailureKind::Permanent);
    assert_eq!(err.phase, DeliveryPhase::PreData);
}
