//! Message repository tests: envelope ingest, dedupe, FTS cleanup, backfill.

use super::*;
use crate::open_in_memory;
use rusqlite::params;

#[test]
fn envelope_ingest_and_gmail_dedupe() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let archive = make_folder(&db, acc, "Archive", Some("\\Archive"));

    let mut env = make_envelope(1, "thread-a", "Hello World", now());
    env.gm_msgid = Some("gm-123".to_string());
    let mid = insert_envelope(&db, acc, inbox, &env);

    // Same (folder, uid) again → Updated
    let out2 = upsert_envelope(&db, acc, inbox, &env).expect("upsert again");
    match out2 {
        EnvelopeOutcome::Updated { message_id, .. } => assert_eq!(message_id, mid),
        other => panic!("expected Updated, got {other:?}"),
    }

    // Same gm_msgid in a different folder → DuplicateGmailMessage
    let mut env_dup = make_envelope(1, "thread-a", "Hello World", now());
    env_dup.gm_msgid = Some("gm-123".to_string());
    let out3 = upsert_envelope(&db, acc, archive, &env_dup).expect("upsert dup");
    assert_eq!(out3, EnvelopeOutcome::DuplicateGmailMessage);

    // Different gm_msgid in different folder → Inserted
    let mut env_ok = make_envelope(2, "thread-b", "Other", now());
    env_ok.gm_msgid = Some("gm-456".to_string());
    let out4 = upsert_envelope(&db, acc, archive, &env_ok).expect("upsert ok");
    assert!(matches!(out4, EnvelopeOutcome::Inserted { .. }));

    // A label of the user does not hide a mail from the inbox.
    let label = make_folder(&db, acc, "Kunden", None);
    env.gm_msgid = Some("gm-789".to_string());
    env.uid = 8;
    insert_envelope(&db, acc, label, &env);
    let shown = upsert_envelope(&db, acc, inbox, &env).expect("upsert inbox");
    assert!(matches!(shown, EnvelopeOutcome::Inserted { .. }));
    let again = upsert_envelope(&db, acc, label, &env).expect("upsert label");
    assert_eq!(again, EnvelopeOutcome::DuplicateGmailMessage);
}

#[test]
fn store_body_updates_fts_and_embedding_state() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let env = make_envelope(1, "thread-a", "Hello", now());
    let mid = insert_envelope(&db, acc, folder, &env);

    let state: String = db
        .query_row(
            "SELECT body_state FROM messages WHERE id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("body_state");
    assert_eq!(state, "none");

    let body = BodyInput {
        text_plain: Some("This is the body text".to_string()),
        html_raw: Some("<p>This is the body text</p>".to_string()),
        snippet: Some("This is the body".to_string()),
        attachments: vec![AttachmentMeta {
            part_id: "1".to_string(),
            filename: Some("doc.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            size: Some(12345),
            content_id: None,
        }],
        has_visible_attachments: true,
    };
    store_body(&db, mid, &body).expect("store body");

    let state: String = db
        .query_row(
            "SELECT body_state FROM messages WHERE id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("body_state");
    assert_eq!(state, "full");

    let fts_count: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE rowid = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("fts count");
    assert_eq!(fts_count, 1);

    let hash: String = db
        .query_row(
            "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("content_hash");
    assert!(!hash.is_empty());
    assert_eq!(hash.len(), 64); // SHA-256 hex

    let att_count: i64 = db
        .query_row(
            "SELECT count(*) FROM attachments WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("att count");
    assert_eq!(att_count, 1);

    // Re-storing the same body keeps the same hash (no vector invalidation)
    store_body(&db, mid, &body).expect("store body again");
    let hash2: String = db
        .query_row(
            "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("content_hash2");
    assert_eq!(hash, hash2);

    // Changing the body changes the hash
    let body_changed = BodyInput {
        text_plain: Some("Changed body".to_string()),
        ..body.clone()
    };
    store_body(&db, mid, &body_changed).expect("store changed");
    let hash3: String = db
        .query_row(
            "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("content_hash3");
    assert_ne!(hash, hash3);
}

#[test]
fn delete_messages_cleans_fts_and_vectors() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let env = make_envelope(1, "thread-a", "Hello", now());
    let mid = insert_envelope(&db, acc, folder, &env);

    store_body(
        &db,
        mid,
        &BodyInput {
            text_plain: Some("body".to_string()),
            ..Default::default()
        },
    )
    .expect("store body");

    let fts_before: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE rowid = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("fts");
    assert_eq!(fts_before, 1);

    {
        let tx = db.transaction().expect("tx");
        delete_messages_by_ids(&tx, &[mid]).expect("delete");
        tx.commit().expect("commit");
    }

    let msg_count: i64 = db
        .query_row(
            "SELECT count(*) FROM messages WHERE id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("msg count");
    assert_eq!(msg_count, 0);

    let fts_after: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE rowid = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("fts after");
    assert_eq!(fts_after, 0);

    let state_after: i64 = db
        .query_row(
            "SELECT count(*) FROM message_embedding_state WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("state after");
    assert_eq!(state_after, 0);
}

#[test]
fn list_pending_body_backfill_uses_partial_index() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    for uid in 1..=3 {
        let env = make_envelope(
            uid,
            &format!("thread-{uid}"),
            &format!("Msg {uid}"),
            now() - uid * 1000,
        );
        let out = upsert_envelope(&db, acc, folder, &env).expect("upsert");
        if uid == 2
            && let EnvelopeOutcome::Inserted { message_id, .. } = out
        {
            store_body(
                &db,
                message_id,
                &BodyInput {
                    text_plain: Some("body".to_string()),
                    ..Default::default()
                },
            )
            .expect("store body");
        }
    }

    let pending = list_pending_body_backfill(&db, folder, 0, 10).expect("pending");
    assert_eq!(pending.len(), 2); // uid 1 and 3 (uid 2 has body)
    assert_eq!(pending[0].uid, 1);
    assert_eq!(pending[1].uid, 3);
}

#[test]
fn apply_flag_updates_returns_changed_threads() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let env = make_envelope(1, "thread-a", "Hello", now());
    upsert_envelope(&db, acc, folder, &env).expect("upsert");

    let tx = db.transaction().expect("tx");
    let changed = apply_flag_updates(
        &tx,
        folder,
        &[FlagUpdate {
            uid: 1,
            seen: true,
            flagged: false,
            answered: false,
        }],
    )
    .expect("apply flags");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0], "thread-a");

    let changed2 = apply_flag_updates(
        &tx,
        folder,
        &[FlagUpdate {
            uid: 1,
            seen: true,
            flagged: false,
            answered: false,
        }],
    )
    .expect("apply flags again");
    assert!(changed2.is_empty());
    tx.commit().expect("commit");
}

#[test]
fn html_to_text_keeps_only_visible_text() {
    for (html, expected) in [
        ("<p>Hallo <b>Welt</b></p>", "Hallo Welt"),
        (
            "<html><head><title>x</title><style>p{color:red}</style></head><body>Text</body>",
            "Text",
        ),
        ("a<script>var a = '<b>';</script>b", "a b"),
        ("a<!-- <b>hidden</b> -->b", "a b"),
        (
            "Gr&uuml;&szlig;e &amp; mehr&nbsp;5&#8364; &unknown; &",
            "Grüße & mehr 5€ &",
        ),
        ("1 < 2 und 3 > 2", "1 < 2 und 3 > 2"),
        ("<style>never closed", ""),
        ("Ende <a href=", "Ende"),
    ] {
        assert_eq!(html_to_text(html), expected, "{html}");
    }
}
