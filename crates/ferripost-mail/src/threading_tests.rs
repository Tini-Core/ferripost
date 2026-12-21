use super::*;

fn test_db() -> Connection {
    ferripost_db::open_in_memory().expect("in-memory db")
}

fn seed_account(db: &Connection) -> i64 {
    db.execute(
        "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
         VALUES('t','t@example.invalid','imap','password','localhost',993,'localhost',465,0)",
        [],
    )
    .expect("account");
    db.last_insert_rowid()
}

fn seed_folder(db: &Connection, account: i64) -> i64 {
    db.execute(
        "INSERT INTO folders(account_id,path) VALUES(?1,'INBOX')",
        params![account],
    )
    .expect("folder");
    db.last_insert_rowid()
}

struct SeedMsg<'a> {
    uid: i64,
    message_id: &'a str,
    thread_key: &'a str,
    in_reply_to: Option<&'a str>,
    refs: Option<&'a str>,
}

fn seed_message(db: &Connection, account: i64, folder: i64, msg: &SeedMsg) -> i64 {
    db.execute(
        "INSERT INTO messages(account_id,folder_id,uid,message_id,thread_key,in_reply_to,refs,subject)
         VALUES(?1,?2,?3,?4,?5,?6,?7,'subj')",
        params![
            account,
            folder,
            msg.uid,
            msg.message_id,
            msg.thread_key,
            msg.in_reply_to,
            msg.refs
        ],
    )
    .expect("message");
    db.last_insert_rowid()
}

#[test]
fn normalize_message_id_canonicalizes() {
    assert_eq!(normalize_message_id("<a@x>").as_deref(), Some("<a@x>"));
    assert_eq!(normalize_message_id("a@x").as_deref(), Some("<a@x>"));
    assert_eq!(normalize_message_id("  <a@x>  ").as_deref(), Some("<a@x>"));
    assert!(normalize_message_id("").is_none());
    assert!(normalize_message_id("<>").is_none());
}

#[test]
fn parse_tokens_extracts_exact_brackets() {
    let tokens = parse_message_id_tokens("<a@x> <b@y> plain <c@z>");
    assert_eq!(tokens, vec!["<a@x>", "<b@y>", "<c@z>"]);
    let tokens = parse_message_id_tokens("<100%@x> <a_b@y>");
    assert_eq!(tokens, vec!["<100%@x>", "<a_b@y>"]);
}

#[test]
fn gmail_thrid_wins() {
    let db = test_db();
    let account = seed_account(&db);
    let input = ThreadKeyInput {
        gm_thrid: Some("12345".to_owned()),
        subject: Some("Hello".to_owned()),
        ..Default::default()
    };
    let key = compute_thread_key(&db, account, &input).expect("key");
    assert_eq!(key, format!("{account}:gm:12345"));
}

#[test]
fn reference_graph_lookup_finds_existing_thread() {
    let db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);
    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<root@x>",
            thread_key: "existing-thread-key",
            in_reply_to: None,
            refs: None,
        },
    );
    let input = ThreadKeyInput {
        message_id: Some("<reply@x>".to_owned()),
        in_reply_to: Some("<root@x>".to_owned()),
        references: vec!["<root@x>".to_owned()],
        subject: Some("Re: Hello".to_owned()),
        ..Default::default()
    };
    let key = compute_thread_key(&db, account, &input).expect("key");
    assert_eq!(key, "existing-thread-key");
}

#[test]
fn late_parent_merge_unions_orphans() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<orphan1@x>",
            thread_key: "thread-a",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );
    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 2,
            message_id: "<orphan2@x>",
            thread_key: "thread-b",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<parent@x>", "thread-root").expect("merge");
    tx.commit().expect("commit");

    let merge = result.expect("should merge");
    assert_eq!(merge.surviving_key, "thread-root");
    assert!(merge.merged_keys.contains(&"thread-a".to_owned()));
    assert!(merge.merged_keys.contains(&"thread-b".to_owned()));

    let keys: Vec<String> = {
        let mut stmt = db
            .prepare("SELECT thread_key FROM messages ORDER BY uid")
            .expect("prepare");
        stmt.query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    };
    assert!(keys.iter().all(|k| k == "thread-root"));
}

#[test]
fn overlapping_message_id_substrings_do_not_merge() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<orphan@x>",
            thread_key: "thread-a",
            in_reply_to: Some("<aa@x>"),
            refs: Some("<aa@x>"),
        },
    );

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<a@x>", "thread-root").expect("merge");
    tx.commit().expect("commit");

    assert!(result.is_none(), "substring <a@x> must not match <aa@x>");

    let key: String = db
        .query_row("SELECT thread_key FROM messages WHERE uid = 1", [], |r| {
            r.get(0)
        })
        .expect("key");
    assert_eq!(key, "thread-a");
}

#[test]
fn literal_wildcards_in_message_id_do_not_merge() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<orphan@x>",
            thread_key: "thread-a",
            in_reply_to: Some("<100%@x>"),
            refs: Some("<100%@x>"),
        },
    );

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<100%@x>", "thread-root").expect("merge");
    tx.commit().expect("commit");
    assert!(result.is_some(), "exact % match should merge");

    let mut db2 = test_db();
    let account2 = seed_account(&db2);
    let folder2 = seed_folder(&db2, account2);
    seed_message(
        &db2,
        account2,
        folder2,
        &SeedMsg {
            uid: 1,
            message_id: "<orphan@x>",
            thread_key: "thread-a",
            in_reply_to: Some("<100%@x>"),
            refs: Some("<100%@x>"),
        },
    );
    let tx = db2.transaction().expect("tx");
    let result = merge_late_parent(&tx, account2, "<1000@x>", "thread-root").expect("merge");
    tx.commit().expect("commit");
    assert!(
        result.is_none(),
        "% must be literal — <1000@x> must not match <100%@x>"
    );
}

#[test]
fn late_grandparent_merges_entire_group() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<child@x>",
            thread_key: "thread-b",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );
    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 2,
            message_id: "<grandchild@x>",
            thread_key: "thread-b",
            in_reply_to: Some("<child@x>"),
            refs: Some("<parent@x> <child@x>"),
        },
    );
    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 3,
            message_id: "<orphan2@x>",
            thread_key: "thread-c",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<parent@x>", "thread-root").expect("merge");
    tx.commit().expect("commit");

    let merge = result.expect("should merge");
    assert_eq!(merge.surviving_key, "thread-root");
    assert!(merge.merged_keys.contains(&"thread-b".to_owned()));
    assert!(merge.merged_keys.contains(&"thread-c".to_owned()));
    assert_eq!(merge.updated_messages, 3);

    let keys: Vec<String> = {
        let mut stmt = db
            .prepare("SELECT thread_key FROM messages ORDER BY uid")
            .expect("prepare");
        stmt.query_map([], |r| r.get(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    };
    assert!(keys.iter().all(|k| k == "thread-root"));
}

#[test]
fn late_parent_no_orphans_is_noop() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);
    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<solo@x>",
            thread_key: "thread-solo",
            in_reply_to: None,
            refs: None,
        },
    );

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<unrelated@x>", "thread-new").expect("merge");
    tx.commit().expect("commit");
    assert!(result.is_none());
}

#[test]
fn injected_error_rolls_back() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<orphan@x>",
            thread_key: "thread-a",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );

    db.execute("DROP TABLE followups", []).expect("drop");

    let tx = db.transaction().expect("tx");
    let result = merge_late_parent(&tx, account, "<parent@x>", "thread-root");
    assert!(result.is_err(), "SQL error must propagate");
    drop(tx);

    let key: String = db
        .query_row("SELECT thread_key FROM messages WHERE uid = 1", [], |r| {
            r.get(0)
        })
        .expect("key");
    assert_eq!(key, "thread-a", "rollback must preserve original key");
}

/// P0-3: merging thread B into thread A when BOTH have drafts and followups
/// MUST preserve every byte of both drafts and all followups.
#[test]
fn late_parent_merge_preserves_colliding_drafts_and_followups() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);

    let root_msg = seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<parent@x>",
            thread_key: "thread-root",
            in_reply_to: None,
            refs: None,
        },
    );
    let orphan_msg = seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 2,
            message_id: "<child@x>",
            thread_key: "thread-b",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );

    ferripost_db::repos::drafts_outbox::upsert_draft(
        &db,
        "thread-root",
        "Draft A text — must survive",
        "<p>A</p>",
        1000,
    )
    .expect("draft A");
    ferripost_db::repos::drafts_outbox::upsert_draft(
        &db,
        "thread-b",
        "Draft B precious user text — must NOT be deleted",
        "<p>B</p>",
        2000,
    )
    .expect("draft B");
    db.execute(
        "INSERT INTO followups(message_id, thread_key, state) VALUES (?1, 'thread-root', 'waiting')",
        params![root_msg],
    )
    .expect("followup A");
    db.execute(
        "INSERT INTO followups(message_id, thread_key, state) VALUES (?1, 'thread-b', 'waiting')",
        params![orphan_msg],
    )
    .expect("followup B");

    let tx = db.transaction().expect("tx");
    let merged = merge_late_parent(&tx, account, "<parent@x>", "thread-root")
        .expect("merge")
        .expect("should merge");
    tx.commit().expect("commit");
    assert_eq!(merged.surviving_key, "thread-root");

    let draft_a = ferripost_db::repos::drafts_outbox::get_draft(&db, "thread-root")
        .expect("get A")
        .expect("draft A exists");
    assert_eq!(draft_a.text, "Draft A text — must survive");

    let conflicts = aux_tables::list_draft_conflicts(&db, "thread-root").expect("conflicts");
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        conflicts[0].text,
        "Draft B precious user text — must NOT be deleted"
    );
    assert_eq!(conflicts[0].html, "<p>B</p>");
    assert_eq!(conflicts[0].original_thread_key, "thread-b");

    let followup_count: i64 = db
        .query_row(
            "SELECT count(*) FROM followups WHERE thread_key = 'thread-root'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(followup_count, 2);
}

/// P1-6: late-parent lookup uses `idx_message_references_lookup` instead of
/// scanning all messages in the account.
#[test]
fn late_parent_lookup_uses_message_references_index() {
    let mut db = test_db();
    let account = seed_account(&db);
    let folder = seed_folder(&db, account);
    let msg_id = seed_message(
        &db,
        account,
        folder,
        &SeedMsg {
            uid: 1,
            message_id: "<child@x>",
            thread_key: "thread-b",
            in_reply_to: Some("<parent@x>"),
            refs: Some("<parent@x>"),
        },
    );
    index_message_references(
        &db,
        account,
        msg_id,
        Some("<parent@x>"),
        &["<parent@x>".to_owned()],
    )
    .expect("index");

    let plan: Vec<String> = {
        let mut stmt = db
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT DISTINCT m.thread_key
                   FROM message_references r
                   JOIN messages m ON m.id = r.message_id
                  WHERE r.account_id = ?1
                    AND r.ref_id = ?2
                    AND m.thread_key != ?3",
            )
            .expect("explain");
        stmt.query_map(params![account, "<parent@x>", "thread-root"], |r| {
            r.get::<_, String>(3)
        })
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect")
    };
    let joined = plan.join(" | ");
    assert!(
        joined.contains("message_references") && joined.contains("SEARCH"),
        "expected indexed SEARCH on message_references, got: {joined}"
    );
    assert!(
        !joined.contains("SCAN messages"),
        "must NOT full-scan messages table, got: {joined}"
    );

    let tx = db.transaction().expect("tx");
    let merged = merge_late_parent(&tx, account, "<parent@x>", "thread-root")
        .expect("merge")
        .expect("merged");
    tx.commit().expect("commit");
    assert_eq!(merged.updated_messages, 1);
}
