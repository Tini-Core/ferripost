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
    assert_eq!(
        data,
        b"From: a@b.cd\r\n\r\n..line one\r\n...line two\r\nnormal\r\n"
    );
}

/// Every mail of up to seven pieces: the server reads back exactly what was
/// written, and no line of the mail ends it early.
#[test]
fn no_text_can_end_a_mail_early() {
    const PIECES: [&[u8]; 3] = [b".", b"a", b"\r\n"];
    for length in 0..=7u32 {
        for number in 0..PIECES.len().pow(length) {
            let mut rest = number;
            let mut raw = Vec::new();
            for _ in 0..length {
                raw.extend_from_slice(PIECES[rest % PIECES.len()]);
                rest /= PIECES.len();
            }
            let wire =
                String::from_utf8([dot_stuff(&raw), END_OF_MAIL.to_vec()].concat()).expect("ascii");
            let mut read = String::new();
            let mut lines = wire.split_inclusive("\r\n");
            for line in lines.by_ref().take_while(|line| *line != ".\r\n") {
                read.push_str(line.strip_prefix('.').unwrap_or(line));
            }
            assert_eq!(lines.next(), None, "ended early: {raw:?}");
            let mut expected = String::from_utf8(raw).expect("ascii");
            if !expected.ends_with("\r\n") {
                expected.push_str("\r\n");
            }
            assert_eq!(read, expected);
        }
    }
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

#[tokio::test]
async fn answers_of_the_server_are_read_strictly() {
    let read = async |answer: &str| {
        let mut reader = BufReader::new(answer.as_bytes());
        let cancel = CancellationToken::new();
        let phase = DeliveryPhase::PostData;
        let answer = read_smtp_response(&mut reader, &cancel, phase, SMTP_IO_TIMEOUT).await;
        answer
            .map(|(code, lines)| (code, lines.len()))
            .map_err(|failure| failure.kind)
    };
    assert_eq!(read("250 ok\r\n").await, Ok((250, 1)));
    assert_eq!(read("250\r\n").await, Ok((250, 1)));
    assert_eq!(read("250-a\r\n250-b\r\n250 c\r\n").await, Ok((250, 3)));
    let long = |length: usize| format!("250 {}\r\n", "x".repeat(length - 6));
    assert_eq!(read(&long(8_192)).await, Ok((250, 1)));
    let lines = |count: usize| "250-x\r\n".repeat(count - 1) + "250 x\r\n";
    assert_eq!(read(&lines(64)).await, Ok((250, 64)));
    // Nothing of this tells whether the server has the mail.
    let (too_long, too_many) = (long(8_193), lines(65));
    for answer in [
        "",
        "ok\r\n",
        "abc ok\r\n",
        "250-a\r\n",
        "250-a\r\n550 b\r\n",
        "25\u{e9} ok\r\n",
        "2\u{1f980} ok\r\n",
        too_long.as_str(),
        too_many.as_str(),
    ] {
        assert_eq!(
            read(answer).await,
            Err(SendFailureKind::Unknown),
            "{answer}"
        );
    }
    assert_eq!(read("250\u{e9} ok\r\n250 ok\r\n").await, Ok((250, 2)));
}

/// A server that can't be found is waited for. One that refuses was reached,
/// so the usual tries apply.
#[tokio::test]
async fn a_missing_connection_is_told_from_a_server_that_refuses() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let cancel = CancellationToken::new();
    assert!(can_reach("127.0.0.1", port, &cancel).await);
    drop(listener);
    let failure = |host: &'static str| {
        let cancel = cancel.clone();
        async move { connect(host, port, &cancel).await.expect_err("fails") }
    };
    let refused = failure("127.0.0.1").await;
    assert_eq!(refused.kind, SendFailureKind::Retry);
    assert!(can_reach("127.0.0.1", port, &cancel).await);

    let nowhere = failure("mail.example.invalid").await;
    assert_eq!(nowhere.kind, SendFailureKind::NoConnection);
    assert_eq!(nowhere.phase, DeliveryPhase::PreData);
    assert!(!can_reach("mail.example.invalid", port, &cancel).await);

    use std::io::{Error, ErrorKind};
    assert!(is_out_of_reach(&Error::from(ErrorKind::NetworkUnreachable)));
    assert!(!is_out_of_reach(&Error::from(ErrorKind::ConnectionReset)));

    cancel.cancel();
    assert_eq!(failure("127.0.0.1").await.kind, SendFailureKind::Retry);
}

#[tokio::test]
async fn a_line_without_an_end_is_not_read_into_memory() {
    // Never ends, so reading all of it would never return.
    let mut reader = BufReader::new(tokio::io::repeat(b'2'));
    let cancel = CancellationToken::new();
    let phase = DeliveryPhase::PreData;
    let answer = read_smtp_response(&mut reader, &cancel, phase, SMTP_IO_TIMEOUT).await;
    assert!(answer.is_err());
}
