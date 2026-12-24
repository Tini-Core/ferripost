//! Accounts, folders, UIDVALIDITY reset / durable relink staging, and
//! account-delete search cleanup tests.

use super::*;
use crate::DbError;
use crate::open_in_memory;
use rusqlite::params;

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

struct Staged {
    kind: String,
    message_id_header: Option<String>,
    gm_msgid: Option<String>,
    task_id: Option<i64>,
}

/// What an account still keeps for mail that the server numbered anew.
fn staged_metadata(db: &rusqlite::Connection, account: i64) -> Vec<Staged> {
    db.prepare(
        "SELECT kind, message_id_header, gm_msgid, task_id
         FROM uidvalidity_relink_staging WHERE account_id = ?1 ORDER BY id",
    )
    .and_then(|mut rows| {
        rows.query_map([account], |row| {
            Ok(Staged {
                kind: row.get(0)?,
                message_id_header: row.get(1)?,
                gm_msgid: row.get(2)?,
                task_id: row.get(3)?,
            })
        })?
        .collect()
    })
    .expect("staged metadata")
}

#[test]
fn accounts_crud_and_unique_nocase() {
    let db = open_in_memory().expect("open db");

    let id1 = make_account(&db, "alice@example.com", "Personal");
    let id2 = make_account(&db, "bob@example.com", "Work");
    assert_ne!(id1, id2);

    let all = list_accounts(&db).expect("list");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].email, "alice@example.com");
    assert_eq!(all[0].account_name, "Personal");

    let acc = get_account(&db, id1).expect("get").expect("exists");
    assert_eq!(acc.email, "alice@example.com");
    assert_eq!(acc.provider, Provider::Imap);
    assert!(acc.ai_enabled);

    // unique nocase on account_name
    let dup = insert_account(
        &db,
        &NewAccount {
            email: "carol@example.com".to_string(),
            account_name: "personal".to_string(),
            display_name: None,
            provider: Provider::Imap,
            credential_type: CredentialType::Password,
            imap_host: "imap.example.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.example.com".to_string(),
            smtp_port: 465,
            tls_fingerprint256: None,
            ai_enabled: true,
            color: None,
            signature: None,
            sync_days: None,
            created_at: now(),
        },
    );
    assert!(matches!(dup, Err(DbError::NameTaken)), "{dup:?}");

    assert!(account_name_taken(&db, "PERSONAL", None).expect("taken"));
    assert!(!account_name_taken(&db, "Personal", Some(id1)).expect("taken excl"));
    assert!(!account_name_taken(&db, "Nonexistent", None).expect("not taken"));

    let updated = update_account(
        &db,
        id1,
        &AccountUpdate {
            account_name: Some("Private".to_string()),
            sync_days: Some(Some(30)),
            signature: Some(Some("-- \nAlice".to_string())),
            ..Default::default()
        },
    )
    .expect("update");
    assert!(updated);
    let acc = get_account(&db, id1).expect("get").expect("exists");
    assert_eq!(acc.account_name, "Private");
    assert_eq!(acc.sync_days, Some(30));
    assert_eq!(acc.signature.as_deref(), Some("-- \nAlice"));

    assert!(delete_account(&db, id2).expect("delete"));
    assert_eq!(list_accounts(&db).expect("list").len(), 1);
    assert!(!delete_account(&db, id2).expect("delete again"));
}

#[test]
fn delete_account_cleans_fts_vectors_and_embedding_state() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let other = make_account(&db, "bob@example.com", "Work");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let other_folder = make_folder(&db, other, "INBOX", Some("\\Inbox"));

    // Message of the deleted account, with body (FTS + embedding state) and
    // a vector row.
    let env = make_envelope(1, "thread-a", "Uniquezebra subject", now());
    let mid = insert_envelope(&db, acc, folder, &env);
    store_body(
        &db,
        mid,
        &BodyInput {
            text_plain: Some("uniquezebra body text".to_string()),
            ..Default::default()
        },
    )
    .expect("store body");
    db.execute(
        "INSERT INTO message_vectors (message_id, vector) VALUES (?1, zeroblob(768))",
        params![mid],
    )
    .expect("insert vector");

    // Control message of the OTHER account must survive the delete.
    let other_env = make_envelope(1, "thread-b", "Other account mail", now());
    let other_mid = insert_envelope(&db, other, other_folder, &other_env);
    store_body(
        &db,
        other_mid,
        &BodyInput {
            text_plain: Some("other body".to_string()),
            ..Default::default()
        },
    )
    .expect("store other body");

    // Sanity: searchable before the delete.
    let hits: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1",
            params!["uniquezebra"],
            |r| r.get(0),
        )
        .expect("fts match before");
    assert_eq!(hits, 1, "message must be searchable before delete");

    assert!(delete_account(&db, acc).expect("delete account"));

    // Messages cascaded, and NO searchable / vector / embedding rows remain.
    let msg_count: i64 = db
        .query_row(
            "SELECT count(*) FROM messages WHERE account_id = ?1",
            params![acc],
            |r| r.get(0),
        )
        .expect("msg count");
    assert_eq!(msg_count, 0);

    let fts_hits: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1",
            params!["uniquezebra"],
            |r| r.get(0),
        )
        .expect("fts match after");
    assert_eq!(
        fts_hits, 0,
        "deleted account mail must be unsearchable in FTS5"
    );

    for table in ["messages_fts", "message_words"] {
        let orphans: i64 = db
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE rowid = ?1"),
                params![mid],
                |r| r.get(0),
            )
            .expect("fts orphans");
        assert_eq!(orphans, 0, "{table}");
    }

    let vec_orphans: i64 = db
        .query_row(
            "SELECT count(*) FROM message_vectors WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("vec orphans");
    assert_eq!(vec_orphans, 0, "deleted account mail must leave no vectors");

    let state_orphans: i64 = db
        .query_row(
            "SELECT count(*) FROM message_embedding_state WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("state orphans");
    assert_eq!(state_orphans, 0);

    // The other account's mail is untouched and still searchable.
    let other_hits: i64 = db
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1",
            params!["other"],
            |r| r.get(0),
        )
        .expect("other fts");
    assert_eq!(other_hits, 1);
    let other_msg: i64 = db
        .query_row(
            "SELECT count(*) FROM messages WHERE id = ?1",
            params![other_mid],
            |r| r.get(0),
        )
        .expect("other msg");
    assert_eq!(other_msg, 1);
}

// ---------------------------------------------------------------------------
// Folders + UIDVALIDITY reset
// ---------------------------------------------------------------------------

#[test]
fn folders_crud_and_cursors() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let sent = make_folder(&db, acc, "Sent", Some("\\Sent"));
    assert_ne!(inbox, sent);

    let folders = list_folders(&db, acc).expect("list");
    assert_eq!(folders.len(), 2);

    let f = get_folder(&db, inbox).expect("get").expect("exists");
    assert_eq!(f.path, "INBOX");
    assert_eq!(f.role.as_deref(), Some("\\Inbox"));
    assert_eq!(f.sync_mode, SyncMode::Full);
    assert_eq!(f.delimiter.as_deref(), Some("/"));

    let same = upsert_folder(
        &db,
        &UpsertFolder {
            account_id: acc,
            path: "INBOX".to_string(),
            delimiter: Some("/".to_string()),
            role: Some("\\Inbox".to_string()),
            sync_mode: SyncMode::Flags,
        },
    )
    .expect("upsert again");
    assert_eq!(same, inbox);
    let f = get_folder(&db, inbox).expect("get").expect("exists");
    assert_eq!(f.sync_mode, SyncMode::Flags);

    update_sync_cursors(
        &db,
        inbox,
        &SyncCursors {
            uidvalidity: Some(Some(12345)),
            uidnext: Some(Some(100)),
            highest_modseq: Some(Some(42)),
            ..Default::default()
        },
    )
    .expect("update cursors");
    let f = get_folder(&db, inbox).expect("get").expect("exists");
    assert_eq!(f.uidvalidity, Some(12345));
    assert_eq!(f.uidnext, Some(100));
    assert_eq!(f.highest_modseq, Some(42));

    update_sync_cursors(
        &db,
        inbox,
        &SyncCursors {
            uidnext: Some(None),
            ..Default::default()
        },
    )
    .expect("clear cursor");
    let f = get_folder(&db, inbox).expect("get").expect("exists");
    assert_eq!(f.uidnext, None);
    assert_eq!(f.uidvalidity, Some(12345));
}

#[test]
fn uidvalidity_reset_stages_metadata_durably_and_detaches_tasks() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    update_sync_cursors(
        &db,
        folder,
        &SyncCursors {
            uidvalidity: Some(Some(100)),
            uidnext: Some(Some(50)),
            envelope_backfill_since: Some(Some(now() - 86_400_000)),
            body_backfill_since: Some(Some(now() - 86_400_000)),
            ..Default::default()
        },
    )
    .expect("set cursors");

    // Message with RFC Message-ID + gm_msgid identity and all metadata kinds.
    let mut env = make_envelope(1, "thread-a", "Hello", now() - 1000);
    env.message_id = Some("<m1@example.com>".to_string());
    env.gm_msgid = Some("gm-1".to_string());
    let mid = insert_envelope(&db, acc, folder, &env);

    save_ai_annotation(&db, &annotation_input(mid, "work")).expect("save annotation");
    set_user_override_category(&db, mid, Some("personal")).expect("user override");
    upsert_followup(
        &db,
        mid,
        "thread-a",
        FollowupState::Waiting,
        Some(true),
        Some(now()),
    )
    .expect("upsert followup");
    let task_id = insert_task(
        &db,
        &NewTask {
            source_kind: "mail".to_string(),
            source_id: Some(mid),
            account_id: Some(acc),
            title: "Reply to Alice".to_string(),
            notes: None,
            due_date: Some("2026-01-01".to_string()),
            created_at: now(),
        },
    )
    .expect("insert task")
    .expect("task id");
    db.execute(
        "INSERT INTO message_security
           (message_id, format, encrypted, decryption, signature, checked_at)
         VALUES (?1, 'inline', 0, 'none', 'valid', ?2)",
        params![mid, now()],
    )
    .expect("insert message_security");

    // Ops: stamped setFlags (stale after reset), stamped append (exempt),
    // and a malformed legacy row (must be quarantined, not abort the reset).
    enqueue_op(
        &db,
        acc,
        OpKind::SetFlags,
        &serde_json::json!({"folderId": folder, "uids": [1]}).to_string(),
    )
    .expect("enqueue setFlags");
    enqueue_op(
        &db,
        acc,
        OpKind::Append,
        &serde_json::json!({"folderId": folder, "message": "raw"}).to_string(),
    )
    .expect("enqueue append");
    db.execute(
        "INSERT INTO op_queue (account_id, kind, payload_json, created_at)
         VALUES (?1, 'delete', 'not json{', ?2)",
        params![acc, now()],
    )
    .expect("insert malformed op");

    // Reset inside one transaction.
    let reset = {
        let tx = db.transaction().expect("tx");
        let r = reset_folder_uidvalidity(&tx, folder, 200).expect("reset");
        tx.commit().expect("commit");
        r
    };

    assert_eq!(reset.deleted_messages, 1);
    // annotation + followup + security + task staged durably
    assert_eq!(reset.staged_rows, 4);
    assert_eq!(reset.detached_tasks, 1);
    // malformed row + stale stamped setFlags dead-lettered; append exempt
    assert_eq!(reset.dead_lettered_ops, 2);

    // Folder cursors reset.
    let f = get_folder(&db, folder).expect("get").expect("exists");
    assert_eq!(f.uidvalidity, Some(200));
    assert_eq!(f.uidnext, None);
    assert_eq!(f.envelope_backfill_since, None);
    assert_eq!(f.body_backfill_since, None);

    // The task survived with detached source_id (no FK cascade).
    let task = get_task(&db, task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(task.source_id, None, "task source_id must be detached");
    assert_eq!(task.title, "Reply to Alice");

    // Staging rows are durable and keyed by RFC identity, not row ids.
    let staged = staged_metadata(&db, acc);
    assert_eq!(staged.len(), 4);
    let kinds: Vec<&str> = staged.iter().map(|s| s.kind.as_str()).collect();
    assert!(kinds.contains(&"ai_annotation"));
    assert!(kinds.contains(&"followup"));
    assert!(kinds.contains(&"message_security"));
    assert!(kinds.contains(&"task"));
    let task_row = staged.iter().find(|s| s.kind == "task").expect("task row");
    assert_eq!(task_row.task_id, Some(task_id));
    assert_eq!(
        task_row.message_id_header.as_deref(),
        Some("<m1@example.com>")
    );
    assert_eq!(task_row.gm_msgid.as_deref(), Some("gm-1"));

    // Dead ops are visible; the append op is still pending.
    let dead = list_dead_ops(&db, acc).expect("list dead");
    assert_eq!(dead.len(), 2);
    let ready = list_ready_ops(&db, acc, now()).expect("ready ops");
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].kind, OpKind::Append);
}

#[test]
fn uidvalidity_relink_matches_within_account_by_message_id() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let other = make_account(&db, "bob@example.com", "Work");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let other_folder = make_folder(&db, other, "INBOX", Some("\\Inbox"));

    // Original message with metadata.
    let mut env = make_envelope(1, "thread-a", "Hello", now());
    env.message_id = Some("<m1@example.com>".to_string());
    let old_mid = insert_envelope(&db, acc, folder, &env);
    save_ai_annotation(&db, &annotation_input(old_mid, "work")).expect("save annotation");
    set_user_override_category(&db, old_mid, Some("personal")).expect("override");
    let task_id = insert_task(
        &db,
        &NewTask {
            source_kind: "mail".to_string(),
            source_id: Some(old_mid),
            account_id: Some(acc),
            title: "Reply to Alice".to_string(),
            notes: None,
            due_date: None,
            created_at: now(),
        },
    )
    .expect("insert task")
    .expect("task id");

    // Reset.
    {
        let tx = db.transaction().expect("tx");
        reset_folder_uidvalidity(&tx, folder, 200).expect("reset");
        tx.commit().expect("commit");
    }

    // Resync: the "same" message arrives with a NEW row id (force a
    // different id by inserting a filler first), plus an unrelated message
    // of the OTHER account sharing the same Message-ID (cross-account
    // mis-link trap).
    let filler = make_envelope(99, "thread-filler", "Filler", now());
    insert_envelope(&db, acc, folder, &filler);
    let mut env_new = make_envelope(1, "thread-a", "Hello", now());
    env_new.message_id = Some("<m1@example.com>".to_string());
    let new_mid = insert_envelope(&db, acc, folder, &env_new);
    assert_ne!(old_mid, new_mid, "test requires a different row id");

    let mut other_env = make_envelope(1, "thread-x", "Other", now());
    other_env.message_id = Some("<m1@example.com>".to_string());
    insert_envelope(&db, other, other_folder, &other_env);

    // Relink for account 1: matches only within account 1.
    let linked = {
        let tx = db.transaction().expect("tx");
        let n = relink_staged_metadata(&tx, acc).expect("relink");
        tx.commit().expect("commit");
        n
    };
    assert_eq!(linked, 2, "annotation + task relinked");

    // Annotation restored on the NEW message, override preserved.
    let (cat, user_override): (String, Option<String>) = db
        .query_row(
            "SELECT category, user_override_category FROM ai_annotations WHERE message_id = ?1",
            params![new_mid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("annotation on new message");
    assert_eq!(cat, "work");
    assert_eq!(user_override.as_deref(), Some("personal"));

    // No annotation leaked to the other account's message with same Message-ID.
    let other_ann: i64 = db
        .query_row(
            "SELECT count(*) FROM ai_annotations a
             JOIN messages m ON m.id = a.message_id WHERE m.account_id = ?1",
            params![other],
            |r| r.get(0),
        )
        .expect("other account annotations");
    assert_eq!(other_ann, 0, "cross-account mis-link must not happen");

    // Task re-attached IN PLACE: same task id, no duplicate row.
    let task = get_task(&db, task_id)
        .expect("get task")
        .expect("task exists");
    assert_eq!(task.source_id, Some(new_mid));
    let task_count: i64 = db
        .query_row(
            "SELECT count(*) FROM tasks WHERE title = 'Reply to Alice'",
            [],
            |r| r.get(0),
        )
        .expect("task count");
    assert_eq!(task_count, 1, "relink must not duplicate tasks");

    // Staging rows consumed.
    assert!(staged_metadata(&db, acc).is_empty());
}

#[test]
fn uidvalidity_relink_rejects_ambiguous_and_keeps_unmatched_staged() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let archive = make_folder(&db, acc, "Archive", Some("\\Archive"));

    // Two original messages sharing one Message-ID (ambiguous identity).
    let mut env1 = make_envelope(1, "thread-a", "One", now());
    env1.message_id = Some("<dup@example.com>".to_string());
    let mid1 = insert_envelope(&db, acc, folder, &env1);
    save_ai_annotation(&db, &annotation_input(mid1, "work")).expect("save annotation");

    let mut env2 = make_envelope(2, "thread-b", "Two", now());
    env2.message_id = Some("<solo@example.com>".to_string());
    let mid2 = insert_envelope(&db, acc, folder, &env2);
    save_ai_annotation(&db, &annotation_input(mid2, "personal")).expect("save annotation 2");

    {
        let tx = db.transaction().expect("tx");
        reset_folder_uidvalidity(&tx, folder, 200).expect("reset");
        tx.commit().expect("commit");
    }
    assert_eq!(staged_metadata(&db, acc).len(), 2);

    // Resync: TWO current rows share <dup@example.com> (ambiguous), and no
    // row carries <solo@example.com> (unmatched).
    for (uid, tk) in [(1u64, "thread-a"), (2, "thread-c")] {
        let mut env = make_envelope(uid as i64, tk, "Resynced", now());
        env.message_id = Some("<dup@example.com>".to_string());
        insert_envelope(&db, acc, folder, &env);
    }
    let _ = archive;

    let linked = {
        let tx = db.transaction().expect("tx");
        let n = relink_staged_metadata(&tx, acc).expect("relink");
        tx.commit().expect("commit");
        n
    };
    assert_eq!(linked, 0, "ambiguous and unmatched rows must not relink");

    // Both staging rows survive (durable across restarts until
    // matched), and no annotation was attached to either ambiguous candidate.
    assert_eq!(staged_metadata(&db, acc).len(), 2);
    let ann_count: i64 = db
        .query_row("SELECT count(*) FROM ai_annotations", [], |r| r.get(0))
        .expect("ann count");
    assert_eq!(ann_count, 0);
}

#[test]
fn uidvalidity_relink_message_security_requires_content_hash_match() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    // Original message with a body (content hash) and verified security.
    let mut env = make_envelope(1, "thread-a", "Hello", now());
    env.message_id = Some("<sec@example.com>".to_string());
    let old_mid = insert_envelope(&db, acc, folder, &env);
    store_body(
        &db,
        old_mid,
        &BodyInput {
            text_plain: Some("original body".to_string()),
            ..Default::default()
        },
    )
    .expect("store body");
    db.execute(
        "INSERT INTO message_security
           (message_id, format, encrypted, decryption, signature, checked_at)
         VALUES (?1, 'inline', 0, 'none', 'valid', ?2)",
        params![old_mid, now()],
    )
    .expect("insert security");

    {
        let tx = db.transaction().expect("tx");
        reset_folder_uidvalidity(&tx, folder, 200).expect("reset");
        tx.commit().expect("commit");
    }

    // Resync with DIFFERENT content (hash mismatch): verified status must
    // not be re-attached, staging row stays.
    let mut env_new = make_envelope(1, "thread-a", "Hello", now());
    env_new.message_id = Some("<sec@example.com>".to_string());
    let new_mid = insert_envelope(&db, acc, folder, &env_new);
    store_body(
        &db,
        new_mid,
        &BodyInput {
            text_plain: Some("changed body".to_string()),
            ..Default::default()
        },
    )
    .expect("store new body");

    let linked = {
        let tx = db.transaction().expect("tx");
        let n = relink_staged_metadata(&tx, acc).expect("relink");
        tx.commit().expect("commit");
        n
    };
    assert_eq!(linked, 0, "hash mismatch must block security relink");
    let sec_count: i64 = db
        .query_row(
            "SELECT count(*) FROM message_security WHERE message_id = ?1",
            params![new_mid],
            |r| r.get(0),
        )
        .expect("sec count");
    assert_eq!(sec_count, 0);
    assert_eq!(staged_metadata(&db, acc).len(), 1);

    // Resync with IDENTICAL content: hash match restores the row.
    let mut env_same = make_envelope(2, "thread-a", "Hello", now());
    env_same.message_id = Some("<sec@example.com>".to_string());
    // Remove the mismatched message so the identity match is unambiguous.
    {
        let tx = db.transaction().expect("tx");
        delete_messages_by_ids(&tx, &[new_mid]).expect("delete mismatched");
        tx.commit().expect("commit");
    }
    let same_mid = insert_envelope(&db, acc, folder, &env_same);
    store_body(
        &db,
        same_mid,
        &BodyInput {
            text_plain: Some("original body".to_string()),
            ..Default::default()
        },
    )
    .expect("store same body");

    let linked2 = {
        let tx = db.transaction().expect("tx");
        let n = relink_staged_metadata(&tx, acc).expect("relink 2");
        tx.commit().expect("commit");
        n
    };
    assert_eq!(linked2, 1, "hash match restores security state");
    let signature: String = db
        .query_row(
            "SELECT signature FROM message_security WHERE message_id = ?1",
            params![same_mid],
            |r| r.get(0),
        )
        .expect("signature");
    assert_eq!(signature, "valid");
    assert!(staged_metadata(&db, acc).is_empty());
}

#[test]
fn uidvalidity_reset_dead_letters_stale_uid_ops_and_exempts_append() {
    let mut db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    update_sync_cursors(
        &db,
        folder,
        &SyncCursors {
            uidvalidity: Some(Some(100)),
            ..Default::default()
        },
    )
    .expect("set uidvalidity");

    // Stamped with the OLD uidvalidity (100) — stale after reset to 200.
    let stale = enqueue_op(
        &db,
        acc,
        OpKind::Delete,
        &serde_json::json!({"folderId": folder, "uids": [1], "uidValidity": 100}).to_string(),
    )
    .expect("enqueue stale delete");
    // Unstamped legacy row for this folder.
    db.execute(
        "INSERT INTO op_queue (account_id, kind, payload_json, created_at)
         VALUES (?1, 'move', ?2, ?3)",
        params![
            acc,
            serde_json::json!({"folderId": folder, "uids": [2]}).to_string(),
            now()
        ],
    )
    .expect("insert unstamped move");
    // Matching stamp (200) — survives.
    let matching = enqueue_op(
        &db,
        acc,
        OpKind::SetFlags,
        &serde_json::json!({"folderId": folder, "uids": [3], "uidValidity": 200}).to_string(),
    )
    .expect("enqueue matching setFlags");
    // append is UID-independent — always exempt.
    let append = enqueue_op(
        &db,
        acc,
        OpKind::Append,
        &serde_json::json!({"folderId": folder, "message": "raw", "uidValidity": 100}).to_string(),
    )
    .expect("enqueue append");

    let reset = {
        let tx = db.transaction().expect("tx");
        let r = reset_folder_uidvalidity(&tx, folder, 200).expect("reset");
        tx.commit().expect("commit");
        r
    };
    assert_eq!(reset.dead_lettered_ops, 2, "stale delete + unstamped move");

    let dead = list_dead_ops(&db, acc).expect("dead");
    assert_eq!(dead.len(), 2);
    let ready = list_ready_ops(&db, acc, now()).expect("ready");
    let ready_ids: Vec<i64> = ready.iter().map(|o| o.id).collect();
    assert!(ready_ids.contains(&matching));
    assert!(ready_ids.contains(&append));
    assert!(!ready_ids.contains(&stale));
}

#[test]
fn enqueue_op_rejects_malformed_payloads() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    assert!(enqueue_op(&db, acc, OpKind::Delete, "not json{").is_err());
    assert!(enqueue_op(&db, acc, OpKind::Delete, "[1,2,3]").is_err());
    assert!(enqueue_op(&db, acc, OpKind::Delete, "\"string\"").is_err());
    // Valid object payloads pass.
    assert!(enqueue_op(&db, acc, OpKind::Delete, "{}").is_ok());
}
