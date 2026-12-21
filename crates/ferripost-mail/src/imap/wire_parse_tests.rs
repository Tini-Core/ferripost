//! Unit tests for `wire_parse.rs` (extracted to keep files under 900 lines).

use ferripost_core::AppError;

use super::{
    MAX_IMAP_PAREN_DEPTH, check_paren_depth, decode_rfc2047_header, parse_frame,
    unescape_imap_quoted,
};

/// String helpers shared with the loopback mock-server tests.
pub(crate) mod testkit {
    /// Split a FETCH items list on spaces outside any () or [] nesting.
    pub fn split_tokens(s: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut depth = 0i32;
        let mut cur = String::new();
        for c in s.chars() {
            match c {
                '(' | '[' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' | ']' => {
                    depth -= 1;
                    cur.push(c);
                }
                ' ' if depth == 0 && !cur.is_empty() => tokens.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            }
        }
        if !cur.is_empty() {
            tokens.push(cur);
        }
        tokens
    }

    /// Extract the content of the first balanced parenthesized group.
    pub fn extract_parens(s: &str) -> Option<&str> {
        let start = s.find('(')?;
        let mut depth = 0i32;
        for (i, c) in s[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&s[start + 1..start + i]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Parse an IMAP UID set like `1,5:8` into inclusive ranges (`*` = u32::MAX).
    pub fn parse_set(set: &str) -> Vec<(u32, u32)> {
        set.split(',')
            .filter_map(|part| {
                let (a, b) = part.split_once(':').unwrap_or((part, part));
                let lo = if a == "*" { u32::MAX } else { a.parse().ok()? };
                let hi = if b == "*" { u32::MAX } else { b.parse().ok()? };
                Some((lo, hi))
            })
            .collect()
    }

    pub fn in_ranges(uid: u32, ranges: &[(u32, u32)]) -> bool {
        ranges.iter().any(|(lo, hi)| uid >= *lo && uid <= *hi)
    }
}

// --- P0-2a: Paren depth pre-scan -------------------------------------------

#[test]
fn paren_depth_within_limit_passes() {
    let frame = b"* 1 FETCH (UID 1 ENVELOPE (\"a\" \"b\" NIL NIL NIL NIL NIL NIL NIL NIL))\r\n";
    assert!(check_paren_depth(frame, MAX_IMAP_PAREN_DEPTH).is_ok());
}

#[test]
fn paren_depth_bomb_rejected_without_stack_overflow() {
    // 500-level nested BODYSTRUCTURE must fail cleanly, not abort the process.
    let mut frame = String::from("* 1 FETCH (BODYSTRUCTURE ");
    for _ in 0..500 {
        frame.push('(');
    }
    frame.push_str("\"TEXT\"");
    for _ in 0..500 {
        frame.push(')');
    }
    frame.push_str(")\r\n");
    assert!(matches!(
        parse_frame(frame.as_bytes()),
        Err(AppError::InvalidInput)
    ));
}

#[test]
fn paren_depth_skips_quoted_strings_and_literals() {
    // Parens inside quoted strings and literals must not count toward depth.
    let frame = b"* 1 FETCH (BODY[] {11}\r\n((((((((((\r\n UID 1)\r\n";
    assert!(check_paren_depth(frame, MAX_IMAP_PAREN_DEPTH).is_ok());
    let quoted = b"* OK \"((((\" hello\r\n";
    assert!(check_paren_depth(quoted, MAX_IMAP_PAREN_DEPTH).is_ok());
}

// --- P0-2b: Panic containment -----------------------------------------------

#[test]
fn internal_date_nil_no_panic() {
    // imap-proto unwraps on INTERNALDATE NIL; catch_unwind must contain it.
    let frame = b"* 1 FETCH (UID 1 INTERNALDATE NIL)\r\n";
    assert!(parse_frame(frame).is_err());
}

#[test]
fn internal_date_non_ascii_zone_no_panic() {
    // A 5-byte non-ASCII zone must not panic on char-boundary slicing.
    let frame = "* 1 FETCH (UID 1 INTERNALDATE \"06-May-2023 18:48:30 +నx\")\r\n";
    let _ = parse_frame(frame.as_bytes());
    // Reaching here without panic is the assertion.
}

// --- P1-8: RFC 2047 decode + IMAP quoted unescape ---------------------------

#[test]
fn rfc2047_q_decoding() {
    assert_eq!(decode_rfc2047_header("=?UTF-8?Q?M=C3=BCller?="), "Müller");
}

#[test]
fn rfc2047_b_decoding() {
    use base64::Engine;
    let encoded = format!(
        "=?UTF-8?B?{}?=",
        base64::engine::general_purpose::STANDARD.encode("Müller")
    );
    assert_eq!(decode_rfc2047_header(&encoded), "Müller");
}

#[test]
fn rfc2047_plain_ascii_passthrough() {
    assert_eq!(decode_rfc2047_header("Hello World"), "Hello World");
}

#[test]
fn imap_quoted_unescape() {
    assert_eq!(
        unescape_imap_quoted(b"He said \\\"hi\\\" from C:\\\\path"),
        b"He said \"hi\" from C:\\path"
    );
}

#[test]
fn imap_quoted_unescape_no_escapes() {
    assert_eq!(unescape_imap_quoted(b"plain"), b"plain");
}

// --- P1-9: Loopback TLS greeting probe --------------------------------------

#[tokio::test]
async fn probe_plaintext_greeting_detects_starttls() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.expect("accept");
        let _ = tcp
            .write_all(b"* OK [CAPABILITY IMAP4rev1] mock ready\r\n")
            .await;
        let _ = tcp.flush().await;
        std::future::pending::<()>().await;
    });
    let mode = crate::imap::probe_loopback_tls_mode(
        "127.0.0.1",
        port,
        std::time::Duration::from_secs(2),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(mode, crate::imap::ImapTlsMode::StartTls);
}

#[tokio::test]
async fn probe_silent_server_detects_implicit_tls() {
    use tokio::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let (_tcp, _) = listener.accept().await.expect("accept");
        // TLS-first server: never sends a plaintext greeting.
        std::future::pending::<()>().await;
    });
    let mode = crate::imap::probe_loopback_tls_mode(
        "127.0.0.1",
        port,
        std::time::Duration::from_millis(300),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(mode, crate::imap::ImapTlsMode::ImplicitTls);
}

#[tokio::test]
async fn probe_non_loopback_uses_port_inference() {
    let mode = crate::imap::probe_loopback_tls_mode(
        "imap.example.com",
        143,
        std::time::Duration::from_secs(1),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(mode, crate::imap::ImapTlsMode::StartTls);
    let mode = crate::imap::probe_loopback_tls_mode(
        "imap.example.com",
        993,
        std::time::Duration::from_secs(1),
        &tokio_util::sync::CancellationToken::new(),
    )
    .await;
    assert_eq!(mode, crate::imap::ImapTlsMode::ImplicitTls);
}

#[test]
fn literal_size_overflow_is_rejected_before_recursive_parse() {
    let frame = format!("* 1 FETCH (BODY[] {{{}}}\r\n", usize::MAX);
    assert!(check_paren_depth(frame.as_bytes(), MAX_IMAP_PAREN_DEPTH).is_err());
    assert!(check_paren_depth(&[b'('; 60], MAX_IMAP_PAREN_DEPTH).is_err());
}
