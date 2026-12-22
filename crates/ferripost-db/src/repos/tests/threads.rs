//! Thread query engine tests: lazy K-way merge, filter-before-paging.

use super::*;
use crate::open_in_memory;
use rusqlite::params;

#[test]
fn thread_kway_merge_orders_correctly() {
    let db = open_in_memory().expect("open db");
    let acc1 = make_account(&db, "a1@example.com", "Account1");
    let acc2 = make_account(&db, "a2@example.com", "Account2");

    let inbox1 = make_folder(&db, acc1, "INBOX", Some("\\Inbox"));
    let inbox2 = make_folder(&db, acc2, "INBOX", Some("\\Inbox"));

    let base = now();
    for (uid, (tk, date)) in [("t1", 1000i64), ("t3", 3000), ("t5", 5000)]
        .iter()
        .enumerate()
    {
        let env = make_envelope(uid as i64 + 1, tk, &format!("Subject {tk}"), base + date);
        upsert_envelope(&db, acc1, inbox1, &env).expect("upsert");
    }
    for (uid, (tk, date)) in [("t2", 2000i64), ("t4", 4000), ("t6", 6000)]
        .iter()
        .enumerate()
    {
        let env = make_envelope(uid as i64 + 1, tk, &format!("Subject {tk}"), base + date);
        upsert_envelope(&db, acc2, inbox2, &env).expect("upsert");
    }

    let (keys, _) = select_top_thread_keys(&db, &[inbox1, inbox2], 10).expect("merge");
    assert_eq!(keys, vec!["t6", "t5", "t4", "t3", "t2", "t1"]);

    let (keys2, _) = select_top_thread_keys(&db, &[inbox1, inbox2], 3).expect("merge limit");
    assert_eq!(keys2, vec!["t6", "t5", "t4"]);

    let (keys3, _) = select_top_thread_keys(&db, &[inbox1], 10).expect("single");
    assert_eq!(keys3, vec!["t5", "t3", "t1"]);
}

#[test]
fn thread_merge_breaks_date_ties_by_thread_key_desc() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    // Three threads with the SAME effective date: order falls back to
    // thread_key DESC (byte order), matching the SQL ORDER BY.
    let base = now();
    for (uid, tk) in [(1i64, "b-thread"), (2, "a-thread"), (3, "c-thread")] {
        let env = make_envelope(uid, tk, "Tie", base);
        upsert_envelope(&db, acc, inbox, &env).expect("upsert");
    }

    let (keys, _) = select_top_thread_keys(&db, &[inbox], 10).expect("merge");
    assert_eq!(keys, vec!["c-thread", "b-thread", "a-thread"]);
}

#[test]
fn thread_merge_dedupes_threads_across_folders() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let archive = make_folder(&db, acc, "Archive", Some("\\Archive"));

    let base = now();
    // Same thread in two folders; its newest copy is in the archive.
    let env_inbox = make_envelope(1, "thread-a", "Old copy", base + 1000);
    upsert_envelope(&db, acc, inbox, &env_inbox).expect("upsert inbox");
    let env_archive = make_envelope(1, "thread-a", "New copy", base + 5000);
    upsert_envelope(&db, acc, archive, &env_archive).expect("upsert archive");
    let env_other = make_envelope(2, "thread-b", "Other", base + 3000);
    upsert_envelope(&db, acc, inbox, &env_other).expect("upsert other");

    // thread-a appears ONCE, at its newest position (base+5000).
    let (keys, _) = select_top_thread_keys(&db, &[inbox, archive], 10).expect("merge");
    assert_eq!(keys, vec!["thread-a", "thread-b"]);

    // And list_threads shows it once with the max date.
    let query = ThreadListQuery {
        folder_id: None,
        mailbox: Mailbox::Inbox,
        limit: 10,
        ..Default::default()
    };
    // Unified inbox only covers \Inbox folders; use explicit folder query
    // over both folders via two separate queries instead.
    let items_inbox = list_threads(
        &db,
        &ThreadListQuery {
            folder_id: Some(inbox),
            limit: 10,
            ..query.clone()
        },
    )
    .expect("inbox list");
    assert_eq!(items_inbox.len(), 2);
    let _ = items_inbox;
}

#[test]
fn thread_merge_handles_empty_folders() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let empty = make_folder(&db, acc, "Empty", Some("\\Archive"));

    let env = make_envelope(1, "thread-a", "Hello", now());
    upsert_envelope(&db, acc, inbox, &env).expect("upsert");

    // Empty folder among the cursors must not break the merge.
    let (keys, _) = select_top_thread_keys(&db, &[empty, inbox, empty], 10).expect("merge");
    assert_eq!(keys, vec!["thread-a"]);

    // All-empty folder set yields nothing.
    let (keys2, scanned2) = select_top_thread_keys(&db, &[empty], 10).expect("merge empty");
    assert!(keys2.is_empty());
    assert_eq!(scanned2, 0);

    // Empty folder id list yields nothing.
    let (keys3, _) = select_top_thread_keys(&db, &[], 10).expect("merge no folders");
    assert!(keys3.is_empty());
}

#[test]
fn thread_merge_is_lazy_for_small_limits() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    // 500 messages across 500 distinct threads.
    let base = now();
    for uid in 1..=500 {
        let env = make_envelope(
            uid,
            &format!("thread-{uid:04}"),
            &format!("Subject {uid}"),
            base + uid,
        );
        upsert_envelope(&db, acc, inbox, &env).expect("upsert");
    }

    // limit = 1 must not scan the whole folder.
    let (keys, scanned) = select_top_thread_keys(&db, &[inbox], 1).expect("merge limit 1");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0], "thread-0500");
    assert!(
        scanned < 50,
        "limit=1 must be lazy, scanned {scanned} rows of 500"
    );
}

#[test]
fn thread_list_items_hydrated() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let base = now();
    for uid in 1..=3 {
        let env = make_envelope(
            uid,
            &format!("thread-{uid}"),
            &format!("Subject {uid}"),
            base + uid * 1000,
        );
        upsert_envelope(&db, acc, inbox, &env).expect("upsert");
    }

    let query = ThreadListQuery {
        mailbox: Mailbox::Inbox,
        limit: 10,
        ..Default::default()
    };
    let items = list_threads(&db, &query).expect("list threads");
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].thread_key, "thread-3");
    assert_eq!(items[1].thread_key, "thread-2");
    assert_eq!(items[2].thread_key, "thread-1");
    assert_eq!(items[0].subject.as_deref(), Some("Subject 3"));
    assert!(items[0].from_names.contains(&"Alice".to_string()));
}

#[test]
fn thread_list_filters_before_paging() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    // 6 threads, newest first: t6..t1. Alternating read/unread:
    // t6 read, t5 unread, t4 read, t3 unread, t2 read, t1 unread.
    let base = now();
    for uid in 1..=6u32 {
        let mut env = make_envelope(
            uid as i64,
            &format!("t{uid}"),
            &format!("Subject {uid}"),
            base + uid as i64 * 1000,
        );
        env.seen = uid % 2 == 0; // even uid = read
        upsert_envelope(&db, acc, inbox, &env).expect("upsert");
    }

    // unread_only: eligible threads are t5, t3, t1 (in that order).
    let query = ThreadListQuery {
        mailbox: Mailbox::Inbox,
        unread_only: true,
        limit: 10,
        ..Default::default()
    };
    let items = list_threads(&db, &query).expect("unread only");
    let keys: Vec<&str> = items.iter().map(|i| i.thread_key.as_str()).collect();
    assert_eq!(keys, vec!["t5", "t3", "t1"]);

    // Filtered offset: offset=1 limit=1 must yield the SECOND eligible
    // thread (t3) — read threads must not consume offset slots.
    let page = list_threads(
        &db,
        &ThreadListQuery {
            unread_only: true,
            limit: 1,
            offset: 1,
            ..query.clone()
        },
    )
    .expect("filtered page");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].thread_key, "t3");

    // Unfiltered paging for comparison: offset=1 limit=1 yields t5.
    let unfiltered = list_threads(
        &db,
        &ThreadListQuery {
            mailbox: Mailbox::Inbox,
            limit: 1,
            offset: 1,
            ..Default::default()
        },
    )
    .expect("unfiltered page");
    assert_eq!(unfiltered[0].thread_key, "t5");
}

#[test]
fn thread_list_flagged_and_needs_you_filters_before_paging() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let base = now();
    // t3 (newest) flagged, t2 needs-reply, t1 plain.
    let mut env3 = make_envelope(3, "t3", "Flagged", base + 3000);
    env3.flagged = true;
    let mid3 = insert_envelope(&db, acc, inbox, &env3);
    let _ = mid3;
    let mid2 = insert_envelope(
        &db,
        acc,
        inbox,
        &make_envelope(2, "t2", "Needs reply", base + 2000),
    );
    insert_envelope(
        &db,
        acc,
        inbox,
        &make_envelope(1, "t1", "Plain", base + 1000),
    );

    let mut ann = annotation_input(mid2, "work");
    ann.needs_reply = true;
    ann.priority = 4;
    save_ai_annotation(&db, &ann).expect("annotate t2");
    let counts = sidebar_counts(&db).expect("sidebar counts");
    assert_eq!((counts.inbox, counts.needs_you), (3, 1));
    assert_eq!(counts.folders.len(), 1);
    assert_eq!(
        (counts.folders[0].threads, counts.folders[0].unread),
        (3, 3)
    );

    // flagged_only
    let flagged = list_threads(
        &db,
        &ThreadListQuery {
            mailbox: Mailbox::Inbox,
            flagged_only: true,
            limit: 10,
            ..Default::default()
        },
    )
    .expect("flagged");
    assert_eq!(flagged.len(), 1);
    assert_eq!(flagged[0].thread_key, "t3");

    // needs_you_only
    let needs_you = list_threads(
        &db,
        &ThreadListQuery {
            mailbox: Mailbox::Inbox,
            needs_you_only: true,
            limit: 10,
            ..Default::default()
        },
    )
    .expect("needs you");
    assert_eq!(needs_you.len(), 1);
    assert_eq!(needs_you[0].thread_key, "t2");
    assert!(needs_you[0].needs_reply);

    // needs_you_only with offset beyond the eligible set → empty page.
    let empty_page = list_threads(
        &db,
        &ThreadListQuery {
            mailbox: Mailbox::Inbox,
            needs_you_only: true,
            limit: 10,
            offset: 5,
            ..Default::default()
        },
    )
    .expect("empty page");
    assert!(empty_page.is_empty());
}

#[test]
fn thread_mailbox_counts() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let sent = make_folder(&db, acc, "Sent", Some("\\Sent"));

    let base = now();
    for uid in 1..=2 {
        let env = make_envelope(uid, &format!("inbox-{uid}"), "Inbox msg", base + uid);
        upsert_envelope(&db, acc, inbox, &env).expect("upsert");
    }
    let env = make_envelope(1, "sent-1", "Sent msg", base);
    upsert_envelope(&db, acc, sent, &env).expect("upsert");

    let counts = get_mailbox_counts(&db, None).expect("counts");
    assert_eq!(counts.inbox, 2);
    assert_eq!(counts.sent, 1);
    assert_eq!(counts.spam, 0);

    let counts_acc = get_mailbox_counts(&db, Some(acc)).expect("counts acc");
    assert_eq!(counts_acc.inbox, 2);
}

#[test]
fn thread_multi_account_unified_inbox() {
    let db = open_in_memory().expect("open db");
    let acc1 = make_account(&db, "a1@example.com", "Account1");
    let acc2 = make_account(&db, "a2@example.com", "Account2");
    let inbox1 = make_folder(&db, acc1, "INBOX", Some("\\Inbox"));
    let inbox2 = make_folder(&db, acc2, "INBOX", Some("\\Inbox"));

    let base = now();
    let env1 = make_envelope(1, "thread-a", "From A1", base + 1000);
    upsert_envelope(&db, acc1, inbox1, &env1).expect("upsert");
    let env2 = make_envelope(1, "thread-b", "From A2", base + 2000);
    upsert_envelope(&db, acc2, inbox2, &env2).expect("upsert");

    let query = ThreadListQuery {
        mailbox: Mailbox::Inbox,
        limit: 10,
        ..Default::default()
    };
    let items = list_threads(&db, &query).expect("unified");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].thread_key, "thread-b");
    assert_eq!(items[1].thread_key, "thread-a");

    let query_acc = ThreadListQuery {
        mailbox: Mailbox::Inbox,
        account_id: Some(acc1),
        limit: 10,
        ..Default::default()
    };
    let items_acc = list_threads(&db, &query_acc).expect("by account");
    assert_eq!(items_acc.len(), 1);
    assert_eq!(items_acc[0].thread_key, "thread-a");
}

#[test]
fn override_thread_category_uses_dedicated_setter() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let inbox = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let mid = insert_envelope(
        &db,
        acc,
        inbox,
        &make_envelope(1, "thread-a", "Hello", now()),
    );
    save_ai_annotation(&db, &annotation_input(mid, "work")).expect("annotate");

    override_thread_category(&db, "thread-a", Some("personal")).expect("override");
    let value: Option<String> = db
        .query_row(
            "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("override value");
    assert_eq!(value.as_deref(), Some("personal"));

    // Clearing works too.
    override_thread_category(&db, "thread-a", None).expect("clear");
    let cleared: Option<String> = db
        .query_row(
            "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("cleared value");
    assert_eq!(cleared, None);
}
