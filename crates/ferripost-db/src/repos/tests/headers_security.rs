//! Sender domain verification (SEC-9) and remote-image allowlist tests.

use super::*;
use crate::open_in_memory;

#[test]
fn sender_domain_verified_accepts_trusted_dmarc_pass() {
    let raw = "Authentication-Results: mx.google.com; dmarc=pass header.from=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_untrusted_authserv_id() {
    let raw = "Authentication-Results: attacker.evil.com; dmarc=pass header.from=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_missing_authserv_id_when_trust_list_set() {
    let raw = "Authentication-Results: ; dmarc=pass header.from=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_empty_trust_list_fails_closed() {
    // An empty trust list must NEVER accept any authserv-id (fail closed).
    let raw = "Authentication-Results: anything.example.org; dmarc=pass header.from=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &[]
    ));
}

#[test]
fn sender_domain_verified_accepts_aligned_dkim() {
    let raw = "Authentication-Results: mx.google.com; dkim=pass header.d=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_accepts_aligned_dkim_parent_domain() {
    // header.d=example.com aligns with From domain mail.example.com
    // (relaxed alignment: signing domain is a parent of the From domain).
    let raw = "Authentication-Results: mx.google.com; dkim=pass header.d=example.com\r\n\
               From: Alice <alice@mail.example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(is_sender_domain_verified(
        &headers,
        Some("alice@mail.example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_dkim_subdomain_of_from() {
    // header.d=mail.example.com does NOT align with From domain example.com
    // (the signing domain is a subdomain, not a parent).
    let raw = "Authentication-Results: mx.google.com; dkim=pass header.d=mail.example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_unaligned_dkim() {
    let raw = "Authentication-Results: mx.google.com; dkim=pass header.d=evil.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_dkim_pass_without_signer_domain() {
    // dkim=pass without header.d/header.i cannot be aligned → reject.
    let raw = "Authentication-Results: mx.google.com; dkim=pass\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_comment_spoofing() {
    // Attacker hides a fake dkim=pass inside an RFC 5322 comment.
    let raw = "Authentication-Results: mx.google.com; dkim=fail (expected dkim=pass header.d=example.com)\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_quoted_reason_spoofing() {
    // A quoted reason string must not supply a bogus dmarc=pass result.
    let raw = "Authentication-Results: mx.google.com; dmarc=fail reason=\"dmarc=pass header.from=example.com\"\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_accepts_quoted_header_from_value() {
    // Quoted property VALUES are legitimate: header.from="example.com".
    let raw = "Authentication-Results: mx.google.com; dmarc=pass header.from=\"example.com\"\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_unfolds_folded_continuation_lines() {
    // The header.from property sits on a FOLDED continuation line; splitting
    // on CR/LF separately would drop it (and mis-parse the result).
    let raw = "Authentication-Results: mx.google.com;\r\n\tdmarc=pass\r\n\theader.from=example.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_folded_mismatched_header_from_rejected() {
    // Folded header.from=evil.com must still be seen and rejected.
    let raw = "Authentication-Results: mx.google.com; dmarc=pass\r\n\theader.from=evil.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_truncated_headers() {
    let mut headers = make_headers(
        "Authentication-Results: mx.google.com; dmarc=pass header.from=example.com\r\n\r\n",
    );
    headers.raw_headers_truncated = true;
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_dmarc_pass_with_mismatched_header_from() {
    let raw = "Authentication-Results: mx.google.com; dmarc=pass header.from=evil.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_rejects_bidi_and_control_chars() {
    let raw = "Authentication-Results: mx.google.com; dmarc=pass \u{202e}header.from=evil.com\u{202c}\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn sender_domain_verified_handles_non_ascii_without_panicking() {
    // Non-ASCII in the header value must not panic on byte offsets (the old
    // code sliced the original string at lowercased-string indices).
    let raw = "Authentication-Results: mx.google.com; dmarc=pass header.from=exämple.com\r\n\
               From: Alice <alice@example.com>\r\n\
               \r\n";
    let headers = make_headers(raw);
    assert!(!is_sender_domain_verified(
        &headers,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
    // Turkish dotted capital I lowercases to a multi-byte sequence — the
    // classic lowercased-index panic trigger.
    let raw2 = "Authentication-Results: mx.google.com; dmarc=pass header.from=İexample.com\r\n\
                From: Alice <alice@example.com>\r\n\
                \r\n";
    let headers2 = make_headers(raw2);
    assert!(!is_sender_domain_verified(
        &headers2,
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

// ---------------------------------------------------------------------------
// Remote images allowlist
// ---------------------------------------------------------------------------

#[test]
fn remote_images_always_blocked_for_e2e() {
    let headers = make_headers(
        "Authentication-Results: mx.google.com; dmarc=pass header.from=example.com\r\n\r\n",
    );
    assert!(!is_remote_images_allowed(
        false,
        true,
        false,
        true,
        true, // e2e_encrypted
        Some(&headers),
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

#[test]
fn remote_images_local_only_blocks_all() {
    assert!(!is_remote_images_allowed(
        true, // local_only
        true,
        false,
        true,
        false,
        None,
        Some("alice@example.com"),
        &[]
    ));
}

#[test]
fn remote_images_default_allow() {
    assert!(is_remote_images_allowed(
        false,
        true, // remote_default
        true,
        false,
        false,
        None,
        Some("alice@example.com"),
        &[]
    ));
}

#[test]
fn remote_images_allowlist_requires_verified_sender() {
    let good_headers = make_headers(
        "Authentication-Results: mx.google.com; dmarc=pass header.from=example.com\r\n\r\n",
    );
    let bad_headers = make_headers(
        "Authentication-Results: attacker.evil.com; dmarc=pass header.from=example.com\r\n\r\n",
    );

    // Allowlisted + verified → allowed
    assert!(is_remote_images_allowed(
        false,
        false,
        true, // verified_only
        true, // sender_allowlisted
        false,
        Some(&good_headers),
        Some("alice@example.com"),
        &["mx.google.com"]
    ));

    // Allowlisted but NOT verified (untrusted authserv-id) → blocked
    assert!(!is_remote_images_allowed(
        false,
        false,
        true,
        true,
        false,
        Some(&bad_headers),
        Some("alice@example.com"),
        &["mx.google.com"]
    ));

    // Allowlisted + verified_only=false → allowed without verification
    assert!(is_remote_images_allowed(
        false,
        false,
        false, // verified_only off
        true,
        false,
        Some(&bad_headers),
        Some("alice@example.com"),
        &["mx.google.com"]
    ));

    // Not allowlisted → blocked
    assert!(!is_remote_images_allowed(
        false,
        false,
        true,
        false, // not allowlisted
        false,
        Some(&good_headers),
        Some("alice@example.com"),
        &["mx.google.com"]
    ));
}

/// Stores mail with the given server name in its results, `None` without any.
fn deliver(db: &rusqlite::Connection, folder: i64, day: i64, sender: &str, server: Option<&str>) {
    let id: i64 = db
        .query_row(
            "INSERT INTO messages(account_id, folder_id, uid, thread_key, from_addr, internal_date)
             SELECT account_id, id, (SELECT count(*) FROM messages), 't', ?2, ?3
             FROM folders WHERE id = ?1 RETURNING id",
            rusqlite::params![folder, sender, day * 86_400_000],
            |row| row.get(0),
        )
        .expect("mail");
    let headers = MessageHeaderDetails {
        message_id: id,
        raw_headers: server.map_or_else(
            || "Subject: x\r\n".to_owned(),
            |server| format!("Authentication-Results: {server}; dmarc=pass\r\n"),
        ),
        ..Default::default()
    };
    store_message_header_details(db, id, &headers).expect("headers");
}

fn inbox(db: &rusqlite::Connection) -> (i64, i64) {
    let account = make_account(db, "alice@example.com", "Personal");
    (account, make_folder(db, account, "INBOX", Some("\\Inbox")))
}

#[test]
fn the_own_server_is_known_by_its_stamp_on_most_mail() {
    let db = open_in_memory().expect("db");
    let (account, folder) = inbox(&db);
    for day in 0..6 {
        // One mailbox is spread over several hosts.
        let host = format!("mx{}.provider.example", day % 2);
        deliver(&db, folder, day, &format!("a@s{day}.example"), Some(&host));
    }
    deliver(&db, folder, 6, "colleague@example.com", None);
    let mut ids = own_authserv_ids(&db, account).expect("ids");
    ids.sort();
    assert_eq!(ids, ["mx0.provider.example", "mx1.provider.example"]);
}

#[test]
fn a_flood_of_forged_stamps_does_not_make_a_server_trusted() {
    let db = open_in_memory().expect("db");
    let (account, folder) = inbox(&db);
    // This provider stamps nothing.
    for day in 0..20 {
        deliver(&db, folder, day, &format!("a@s{day}.example"), None);
    }
    for n in 0..500 {
        let sender = format!("x@evil{}.example", n % 7);
        deliver(&db, folder, 20 + n % 3, &sender, Some("mx.evil.example"));
    }
    assert!(own_authserv_ids(&db, account).expect("ids").is_empty());
}

#[test]
fn a_new_mailbox_cannot_be_taught_a_server_in_one_day() {
    let db = open_in_memory().expect("db");
    let (account, folder) = inbox(&db);
    for n in 0..60 {
        let sender = format!("x@evil{n}.example");
        deliver(&db, folder, 1, &sender, Some("mx.evil.example"));
    }
    assert!(own_authserv_ids(&db, account).expect("ids").is_empty());
}
