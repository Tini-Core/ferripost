//! Contact stats, rules, followups, tasks and settings tests.

use super::*;
use crate::open_in_memory;

// ---------------------------------------------------------------------------
// Contact stats + LIKE wildcard escaping
// ---------------------------------------------------------------------------

#[test]
fn address_books_add_people_and_names() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    record_contact_interaction(&db, acc, "bob@example.com", true, now()).expect("record");
    db.execute_batch(
        "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
           VALUES(1,'A','https://dav.example.com','https://dav.example.com/','a',0);
         INSERT INTO addressbooks(id,account_id,url,display_name,enabled)
           VALUES(1,1,'https://dav.example.com/on/','On',1),
                 (2,1,'https://dav.example.com/off/','Off',0);
         INSERT INTO dav_contacts(id,addressbook_id,href,uid,full_name,search_text,updated_at)
           VALUES(1,1,'/1','1','Bob Öztürk','bob öztürk',0),
                 (2,1,'/2','2','Jacob Bobbin','jacob bobbin',0),
                 (3,1,'/3','3','Alice','alice bob',0),
                 (4,2,'/4','4','Bobby Off','bobby off',0);
         INSERT INTO dav_contact_emails(contact_id,email,pref)
           VALUES(1,'bob@example.com',0),(1,'bob@home.example.com',1),
                 (2,'jacob@example.com',0),(3,'alice@example.com',0),(4,'off@example.com',0);",
    )
    .expect("address books");
    let suggest = |query| {
        let found = suggest_contacts(&db, query, 10).expect("suggest");
        found
            .into_iter()
            .map(|contact| (contact.addr, contact.name.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let person = |addr: &str, name: &str| (addr.to_owned(), name.to_owned());
    assert_eq!(
        suggest("bob"),
        [
            person("bob@example.com", "Bob Öztürk"),
            person("bob@home.example.com", "Bob Öztürk"),
            person("jacob@example.com", "Jacob Bobbin"),
        ]
    );
    assert_eq!(suggest("Özt").len(), 2);
}

#[test]
fn contact_stats_record_and_suggest() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    record_contact_interaction(&db, acc, "bob@example.com", true, now()).expect("record sent");
    record_contact_interaction(&db, acc, "bob@example.com", true, now()).expect("record sent 2");
    record_contact_interaction(&db, acc, "carol@example.com", false, now()).expect("record recv");

    assert!(is_known_contact(&db, acc, "bob@example.com").expect("known"));
    assert!(is_known_contact(&db, acc, "BOB@example.com").expect("known case-insensitive"));
    assert!(!is_known_contact(&db, acc, "nobody@example.com").expect("unknown"));

    let suggestions = suggest_contacts(&db, "bob", 10).expect("suggest");
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].addr, "bob@example.com");

    // Own address never appears
    let suggestions = suggest_contacts(&db, "alice", 10).expect("suggest own");
    assert!(suggestions.is_empty());
}

#[test]
fn contact_suggest_escapes_like_wildcards() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    // Competing VALID addresses: an unescaped `_` would match `userXexample`,
    // an unescaped `%` would match everything. (The old fixture used
    // "userXexample.com" — no `@`, never actually recorded — which made the
    // test vacuous.)
    record_contact_interaction(&db, acc, "user_example@example.com", true, now())
        .expect("record underscore addr");
    record_contact_interaction(&db, acc, "userXexample@example.com", true, now())
        .expect("record competing addr");
    record_contact_interaction(&db, acc, "100%@example.com", true, now()).expect("record percent");
    record_contact_interaction(&db, acc, "user@example.com", true, now()).expect("record plain");

    // Sanity: all four were really recorded (fixture must not be vacuous).
    for addr in [
        "user_example@example.com",
        "userXexample@example.com",
        "100%@example.com",
        "user@example.com",
    ] {
        assert!(
            is_known_contact(&db, acc, addr).expect("known"),
            "fixture address {addr} must be recorded"
        );
    }

    // Searching for "user_example" (with underscore) must match the literal
    // address and NOT the competing "userXexample" (which `_` would match
    // as a wildcard).
    let suggestions = suggest_contacts(&db, "user_example", 10).expect("suggest underscore");
    let addrs: Vec<&str> = suggestions.iter().map(|s| s.addr.as_str()).collect();
    assert!(
        addrs.contains(&"user_example@example.com"),
        "literal underscore address must match"
    );
    assert!(
        !addrs.contains(&"userXexample@example.com"),
        "underscore must be escaped, not treated as wildcard"
    );

    // Searching for "100%" must match literally, not as a wildcard.
    let suggestions = suggest_contacts(&db, "100%", 10).expect("suggest percent");
    let addrs: Vec<&str> = suggestions.iter().map(|s| s.addr.as_str()).collect();
    assert!(addrs.contains(&"100%@example.com"));
    assert_eq!(
        addrs.len(),
        1,
        "percent must be escaped — an unescaped % would match everything: {addrs:?}"
    );
}

#[test]
fn normalize_contact_addr_handles_reversed_brackets_without_panicking() {
    // `>` before `<` must not panic on a reversed slice.
    assert_eq!(normalize_contact_addr("a>b<c"), None);
    assert_eq!(normalize_contact_addr("><"), None);
    // Normal extraction still works.
    assert_eq!(
        normalize_contact_addr("Bob <Bob@Example.com>").as_deref(),
        Some("bob@example.com")
    );
    assert_eq!(
        normalize_contact_addr("bob@example.com").as_deref(),
        Some("bob@example.com")
    );
    // Invalid addresses are rejected.
    assert_eq!(normalize_contact_addr("not-an-address"), None);
    assert_eq!(normalize_contact_addr("a@b"), None);
}

#[test]
fn contact_preferred_account() {
    let db = open_in_memory().expect("open db");
    let acc1 = make_account(&db, "a1@example.com", "Account1");
    let acc2 = make_account(&db, "a2@example.com", "Account2");

    record_contact_interaction(&db, acc1, "bob@example.com", true, now() - 1000)
        .expect("record old");
    record_contact_interaction(&db, acc2, "bob@example.com", true, now()).expect("record new");

    let preferred = preferred_account_for_contact(&db, "bob@example.com").expect("preferred");
    assert_eq!(preferred, Some(acc2));
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[test]
fn rules_crud() {
    let db = open_in_memory().expect("open db");

    let id1 = insert_rule(
        &db,
        "Newsletter",
        Some("Move newsletters"),
        "newsletter rule",
        "{}",
        false,
    )
    .expect("insert rule");
    let id2 =
        insert_rule(&db, "Important", None, "important rule", "{}", true).expect("insert rule 2");

    let rules = list_rules(&db).expect("list");
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].id, id2);
    assert_eq!(rules[1].id, id1);

    let enabled = list_enabled_rules(&db).expect("enabled");
    assert_eq!(enabled.len(), 2);

    set_rule_enabled(&db, id1, false).expect("disable");
    let enabled = list_enabled_rules(&db).expect("enabled after disable");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, id2);

    let rule = get_rule(&db, id1).expect("get").expect("exists");
    assert!(!rule.enabled);
    assert_eq!(rule.name, "Newsletter");

    record_rule_hit(&db, id1).expect("hit");
    let rule = get_rule(&db, id1).expect("get").expect("exists");
    assert_eq!(rule.hits, 1);

    assert!(delete_rule(&db, id1).expect("delete"));
    assert_eq!(list_rules(&db).expect("list").len(), 1);
}

// ---------------------------------------------------------------------------
// Followups
// ---------------------------------------------------------------------------

#[test]
fn followups_crud() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "Sent", Some("\\Sent"));

    let env = make_envelope(1, "thread-a", "Question", now());
    let mid = insert_envelope(&db, acc, folder, &env);

    upsert_followup(
        &db,
        mid,
        "thread-a",
        FollowupState::Waiting,
        Some(true),
        Some(now()),
    )
    .expect("upsert followup");

    let open = list_open_followups(&db).expect("open");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].message_id, mid);

    cache_nudge_draft(&db, mid, "Just following up...").expect("cache nudge");
    let fu = get_followup(&db, mid).expect("get").expect("exists");
    assert_eq!(fu.nudge_draft.as_deref(), Some("Just following up..."));

    mark_followup_nudged(&db, mid, now()).expect("mark nudged");
    let fu = get_followup(&db, mid).expect("get").expect("exists");
    assert!(fu.nudged_at.is_some());

    assert!(resolve_followup(&db, mid, now()).expect("resolve"));
    let open = list_open_followups(&db).expect("open after resolve");
    assert!(open.is_empty());

    assert!(!resolve_followup(&db, mid, now()).expect("resolve again"));
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

#[test]
fn tasks_crud() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = insert_task(
        &db,
        &NewTask {
            source_kind: "manual".to_string(),
            source_id: None,
            account_id: Some(acc),
            title: "Buy milk".to_string(),
            notes: Some("2 liters".to_string()),
            due_date: Some("2026-02-01".to_string()),
            created_at: now(),
        },
    )
    .expect("insert")
    .expect("id");

    let open = list_tasks(&db, TaskStatus::Open, 100).expect("list open");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].title, "Buy milk");

    assert!(toggle_task_done(&db, id, true, now()).expect("toggle done"));
    let open = list_tasks(&db, TaskStatus::Open, 100).expect("list open after done");
    assert!(open.is_empty());
    let done = list_tasks(&db, TaskStatus::Done, 100).expect("list done");
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].status, TaskStatus::Done);

    assert!(toggle_task_done(&db, id, false, now()).expect("toggle open"));
    let open = list_tasks(&db, TaskStatus::Open, 100).expect("list open again");
    assert_eq!(open.len(), 1);

    assert!(dismiss_task(&db, id, now()).expect("dismiss"));
    let done = list_tasks(&db, TaskStatus::Done, 100).expect("list done after dismiss");
    assert_eq!(done[0].status, TaskStatus::Dismissed);

    update_task(
        &db,
        id,
        Some("Buy oat milk"),
        Some(Some("1 liter")),
        Some(None),
    )
    .expect("update");
    let task = get_task(&db, id).expect("get").expect("exists");
    assert_eq!(task.title, "Buy oat milk");
    assert_eq!(task.notes.as_deref(), Some("1 liter"));
    assert_eq!(task.due_date, None);

    assert!(delete_task(&db, id).expect("delete"));
    assert!(get_task(&db, id).expect("get").is_none());
}

#[test]
fn tasks_dedupe_unique_source() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let mail_task = NewTask {
        source_kind: "mail".to_string(),
        source_id: Some(42),
        account_id: Some(acc),
        title: "Reply to Bob".to_string(),
        notes: None,
        due_date: None,
        created_at: now(),
    };
    let first = insert_task(&db, &mail_task).expect("insert mail task");
    assert!(first.is_some());
    let dup = insert_task(&db, &mail_task).expect("insert dup");
    assert!(dup.is_none(), "duplicate mail task must be ignored");

    // Manual tasks (source_id NULL) are not deduped — each is distinct.
    let manual = |title: &str| NewTask {
        source_kind: "manual".to_string(),
        source_id: None,
        account_id: Some(acc),
        title: title.to_string(),
        notes: None,
        due_date: None,
        created_at: now(),
    };
    let m1 = insert_task(&db, &manual("Buy milk")).expect("m1");
    let m2 = insert_task(&db, &manual("Buy milk")).expect("m2");
    assert!(m1.is_some() && m2.is_some());
    assert_ne!(m1, m2);
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[test]
fn settings_crud() {
    let db = open_in_memory().expect("open db");

    assert_eq!(get_setting(&db, "nonexistent").expect("get"), None);

    set_setting(&db, "key1", "value1").expect("set");
    set_setting(&db, "key2", "value2").expect("set 2");
    assert_eq!(
        get_setting(&db, "key1").expect("get"),
        Some("value1".to_string())
    );

    set_setting(&db, "key1", "updated").expect("update");
    assert_eq!(
        get_setting(&db, "key1").expect("get"),
        Some("updated".to_string())
    );

    let many = get_many_settings(&db, &["key1", "key2", "key3"]).expect("get many");
    assert_eq!(many.len(), 2);
    assert_eq!(many.get("key1").map(String::as_str), Some("updated"));
    assert_eq!(many.get("key2").map(String::as_str), Some("value2"));

    assert!(delete_setting(&db, "key1").expect("delete"));
    assert_eq!(get_setting(&db, "key1").expect("get"), None);
    assert!(!delete_setting(&db, "key1").expect("delete again"));
}
