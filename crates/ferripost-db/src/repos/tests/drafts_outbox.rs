//! Drafts, outbox and op-queue tests.

use super::*;
use crate::open_in_memory;
use rusqlite::params;

// ---------------------------------------------------------------------------
// Drafts
// ---------------------------------------------------------------------------

#[test]
fn drafts_crud() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let env = make_envelope(1, "thread-a", "Hello", now());
    upsert_envelope(&db, acc, folder, &env).expect("upsert");

    upsert_draft(&db, "thread-a", "Draft text", "<p>Draft</p>", now()).expect("save draft");
    let draft = get_draft(&db, "thread-a").expect("get").expect("exists");
    assert_eq!(draft.text, "Draft text");
    assert_eq!(draft.subject.as_deref(), Some("Hello"));
    assert_eq!(draft.display_name.as_deref(), Some("Alice"));

    upsert_draft(&db, "thread-a", "Updated text", "", now() + 1000).expect("update draft");
    let draft = get_draft(&db, "thread-a").expect("get").expect("exists");
    assert_eq!(draft.text, "Updated text");

    let drafts = list_drafts(&db).expect("list");
    assert_eq!(drafts.len(), 1);

    assert!(delete_draft(&db, "thread-a").expect("delete"));
    assert!(get_draft(&db, "thread-a").expect("get").is_none());
    assert!(!delete_draft(&db, "thread-a").expect("delete again"));
}

// ---------------------------------------------------------------------------
// Outbox
// ---------------------------------------------------------------------------

#[test]
fn outbox_enqueue_and_cancel_atomic() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_outbox(
        &db,
        acc,
        &serde_json::json!({"to": ["bob@example.com"], "subject": "Hi"}).to_string(),
        now() + 30_000,
        "<uuid@example.com>",
    )
    .expect("enqueue");

    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert_eq!(row.state, OutboxState::Pending);
    assert_eq!(row.message_id.as_deref(), Some("<uuid@example.com>"));
    assert_eq!(row.attempts, 0);

    let cancelled = cancel_outbox_atomic(&db, id).expect("cancel");
    assert!(cancelled.is_some());
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert_eq!(row.state, OutboxState::Canceled);

    let cancelled2 = cancel_outbox_atomic(&db, id).expect("cancel again");
    assert!(cancelled2.is_none());
}

#[test]
fn outbox_cancel_race_after_claim() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_outbox(&db, acc, "{}", now() - 1000, "<uuid@example.com>").expect("enqueue");

    let claimed = claim_due_outbox(&db, now(), 5).expect("claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].state, OutboxState::Sending);
    assert_eq!(claimed[0].attempts, 1);

    // Cancel now fails — the row is no longer 'pending'.
    let cancelled = cancel_outbox_atomic(&db, id).expect("cancel");
    assert!(cancelled.is_none(), "cancel must fail once claimed");

    mark_outbox_sent(&db, id).expect("mark sent");
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert_eq!(row.state, OutboxState::Sent);
}

#[test]
fn outbox_claim_respects_due_guard_within_single_statement() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    // Two due rows; claim with limit 1 takes the earliest send_at first.
    let later = enqueue_outbox(&db, acc, "{}", now() - 1000, "<b@example.com>").expect("enqueue b");
    let earlier =
        enqueue_outbox(&db, acc, "{}", now() - 5000, "<a@example.com>").expect("enqueue a");

    let claimed = claim_due_outbox(&db, now(), 1).expect("claim one");
    assert_eq!(claimed.len(), 1);
    assert_eq!(
        claimed[0].id, earlier,
        "claim must order by send_at ASC, id ASC"
    );

    // A row whose send_at was moved into the future (newly scheduled retry)
    // must not be claimed even though it was a stale candidate before.
    retry_outbox(&db, later, now(), 60_000, "transient").expect("retry later");
    let claimed2 = claim_due_outbox(&db, now(), 5).expect("claim rest");
    assert!(
        claimed2.iter().all(|r| r.id != later),
        "re-scheduled row must not be claimed before its new send_at"
    );

    // Not due yet at all.
    let future =
        enqueue_outbox(&db, acc, "{}", now() + 60_000, "<c@example.com>").expect("enqueue c");
    let claimed3 = claim_due_outbox(&db, now(), 5).expect("claim none due");
    assert!(claimed3.iter().all(|r| r.id != future));
}

#[test]
fn outbox_send_now_and_next_due() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    assert_eq!(next_due_timestamp(&db).expect("next due"), None);

    let future = now() + 60_000;
    let id = enqueue_outbox(&db, acc, "{}", future, "<m@example.com>").expect("enqueue");
    assert_eq!(next_due_timestamp(&db).expect("next due"), Some(future));

    assert!(send_now(&db, id, now()).expect("send now"));
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert!(row.send_at <= now());

    claim_due_outbox(&db, now(), 5).expect("claim");
    assert!(!send_now(&db, id, now()).expect("send now after claim"));
}

#[test]
fn outbox_retry_and_fail() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_outbox(&db, acc, "{}", now() - 1000, "<m@example.com>").expect("enqueue");
    claim_due_outbox(&db, now(), 5).expect("claim");

    retry_outbox(&db, id, now(), 30_000, "transient error").expect("retry");
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert_eq!(row.state, OutboxState::Pending);
    assert_eq!(row.last_error.as_deref(), Some("transient error"));
    assert!(row.send_at > now());

    claim_due_outbox(&db, now() + 60_000, 5).expect("claim 2");
    fail_outbox(&db, id, "permanent error").expect("fail");
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert_eq!(row.state, OutboxState::Error);
}

// ---------------------------------------------------------------------------
// OpQueue
// ---------------------------------------------------------------------------

#[test]
fn opqueue_enqueue_list_and_done() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    update_sync_cursors(
        &db,
        folder,
        &SyncCursors {
            uidvalidity: Some(Some(42)),
            ..Default::default()
        },
    )
    .expect("set uidvalidity");

    let id1 = enqueue_op(
        &db,
        acc,
        OpKind::SetFlags,
        &serde_json::json!({"folderId": folder, "uids": [1, 2]}).to_string(),
    )
    .expect("enqueue setFlags");

    let id2 = enqueue_op(
        &db,
        acc,
        OpKind::Append,
        &serde_json::json!({"folderId": folder, "message": "raw"}).to_string(),
    )
    .expect("enqueue append");

    let ops = list_ready_ops(&db, acc, now()).expect("list");
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[0].kind, OpKind::SetFlags);
    assert_eq!(ops[1].kind, OpKind::Append);

    // uidValidity was stamped into the payload
    let payload: serde_json::Value =
        serde_json::from_str(&ops[0].payload_json).expect("parse payload");
    assert_eq!(payload["uidValidity"], serde_json::json!(42));

    mark_op_done(&db, id1).expect("mark done");
    let ops = list_ready_ops(&db, acc, now()).expect("list after done");
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].id, id2);
}

#[test]
fn opqueue_list_ready_enforces_uidvalidity_match() {
    let db = open_in_memory().expect("open db");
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

    // Stamped 100, folder currently at 100 → ready.
    let matching = enqueue_op(
        &db,
        acc,
        OpKind::SetFlags,
        &serde_json::json!({"folderId": folder, "uids": [1], "uidValidity": 100}).to_string(),
    )
    .expect("enqueue matching");

    // Folder moves to 200 (simulating a reset that missed this op).
    update_sync_cursors(
        &db,
        folder,
        &SyncCursors {
            uidvalidity: Some(Some(200)),
            ..Default::default()
        },
    )
    .expect("bump uidvalidity");

    // Now the stamped-100 op is NOT ready (fail closed at dispatch).
    let ready = list_ready_ops(&db, acc, now()).expect("ready");
    assert!(
        ready.iter().all(|o| o.id != matching),
        "stale-UID op must not be dispatched"
    );

    // append stays ready regardless of UIDVALIDITY.
    let append = enqueue_op(
        &db,
        acc,
        OpKind::Append,
        &serde_json::json!({"folderId": folder, "message": "raw", "uidValidity": 100}).to_string(),
    )
    .expect("enqueue append");
    let ready = list_ready_ops(&db, acc, now()).expect("ready 2");
    assert!(ready.iter().any(|o| o.id == append));
}

#[test]
fn opqueue_dead_lettering_after_max_attempts() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_op(&db, acc, OpKind::Delete, "{}").expect("enqueue");

    // Record failures up to MAX_OP_ATTEMPTS - 1: still pending.
    for i in 1..MAX_OP_ATTEMPTS {
        let dead =
            record_op_failure(&db, id, &format!("error {i}"), now()).expect("record failure");
        assert!(!dead, "should not be dead at attempt {i}");
    }

    // Next failure dead-letters, and the terminal attempt is recorded as
    // MAX_OP_ATTEMPTS (not MAX-1).
    let dead = record_op_failure(&db, id, "final error", now()).expect("record final");
    assert!(dead, "should be dead after max attempts");
    let attempts: i64 = db
        .query_row(
            "SELECT attempts FROM op_queue WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .expect("attempts");
    assert_eq!(
        attempts, MAX_OP_ATTEMPTS,
        "terminal attempt must be recorded"
    );

    let ready = list_ready_ops(&db, acc, now()).expect("ready");
    assert!(ready.is_empty());

    let dead_ops = list_dead_ops(&db, acc).expect("dead");
    assert_eq!(dead_ops.len(), 1);
    assert_eq!(dead_ops[0].status, "dead");
}

#[test]
fn opqueue_failure_persists_backoff_and_list_ready_honors_it() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_op(&db, acc, OpKind::Delete, "{}").expect("enqueue");
    let t0 = now();

    // First failure: attempts = 1, backoff = base (1s) persisted in payload.
    let dead = record_op_failure(&db, id, "boom", t0).expect("fail 1");
    assert!(!dead);
    let row = list_ready_ops(&db, acc, t0).expect("ready at t0");
    assert!(row.is_empty(), "op must be in backoff right after failure");

    let stored = {
        let mut stmt = db
            .prepare("SELECT payload_json, attempts FROM op_queue WHERE id = ?1")
            .expect("prepare");
        stmt.query_row(params![id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .expect("row")
    };
    assert_eq!(stored.1, 1, "attempts incremented atomically");
    let payload: serde_json::Value = serde_json::from_str(&stored.0).expect("payload json");
    let next_at = payload["nextAttemptAt"].as_i64().expect("nextAttemptAt");
    assert_eq!(next_at, t0 + OP_RETRY_BASE_MS);

    // Still backing off just before the deadline; ready at the deadline.
    assert!(
        list_ready_ops(&db, acc, next_at - 1)
            .expect("ready early")
            .is_empty()
    );
    let ready = list_ready_ops(&db, acc, next_at).expect("ready at deadline");
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].next_attempt_at(), Some(next_at));

    // Second failure: exponential backoff doubles (2s).
    let dead = record_op_failure(&db, id, "boom again", next_at).expect("fail 2");
    assert!(!dead);
    let payload2: serde_json::Value = serde_json::from_str(
        &db.query_row(
            "SELECT payload_json FROM op_queue WHERE id = ?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .expect("payload 2"),
    )
    .expect("payload json 2");
    let next_at2 = payload2["nextAttemptAt"].as_i64().expect("nextAttemptAt 2");
    assert_eq!(next_at2, next_at + 2 * OP_RETRY_BASE_MS);
}

#[test]
fn opqueue_manual_dead_letter() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");

    let id = enqueue_op(&db, acc, OpKind::Move, "{}").expect("enqueue");
    dead_letter_op(&db, id, DeadReason::Uidvalidity, "folder reset").expect("dead letter");

    let dead = list_dead_ops(&db, acc).expect("dead");
    assert_eq!(dead.len(), 1);
    assert_eq!(
        dead[0].last_error.as_deref(),
        Some("uidvalidity: folder reset")
    );
}

#[test]
fn changes_that_can_never_be_sent_are_buried_with_a_reason() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let set_uidvalidity = |value| {
        let cursors = SyncCursors {
            uidvalidity: Some(Some(value)),
            ..Default::default()
        };
        update_sync_cursors(&db, folder, &cursors).expect("uidvalidity");
    };
    set_uidvalidity(1);
    let enqueue = |payload: serde_json::Value| {
        enqueue_op(&db, acc, OpKind::SetFlags, &payload.to_string()).expect("enqueue")
    };
    let stale = enqueue(serde_json::json!({"folderId": folder, "uids": [1]}));
    let gone = enqueue(serde_json::json!({"folderId": 999, "uids": [1]}));
    set_uidvalidity(2);
    let good = enqueue(serde_json::json!({"folderId": folder, "uids": [1]}));

    bury_undeliverable_ops(&db, acc, now()).expect("bury");
    let dead: Vec<_> = list_dead_ops(&db, acc)
        .expect("dead")
        .into_iter()
        .map(|op| (op.id, DeadReason::of(&op.last_error.expect("reason"))))
        .collect();
    assert_eq!(
        dead,
        [
            (stale, DeadReason::Uidvalidity),
            (gone, DeadReason::FolderGone)
        ]
    );
    let ready = list_ready_ops(&db, acc, now()).expect("ready");
    assert_eq!(ready.iter().map(|op| op.id).collect::<Vec<_>>(), [good]);

    // Two weeks later they are forgotten.
    let later = now() + 15 * 24 * 3_600_000;
    bury_undeliverable_ops(&db, acc, later).expect("bury");
    assert!(list_dead_ops(&db, acc).expect("dead").is_empty());
}

#[test]
fn a_later_change_waits_for_an_earlier_one_to_the_same_message() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    db.execute("UPDATE folders SET uidvalidity = 1", [])
        .expect("uidvalidity");
    let enqueue = |uids: &[i64]| {
        let payload = serde_json::json!({"folderId": folder, "uids": uids}).to_string();
        enqueue_op(&db, acc, OpKind::Move, &payload).expect("enqueue")
    };
    let first = enqueue(&[1, 2]);
    enqueue(&[2]);
    let other = enqueue(&[3]);
    record_op_failure(&db, first, "refused", now()).expect("fail");
    let ready = list_ready_ops(&db, acc, now()).expect("ready");
    assert_eq!(ready.iter().map(|op| op.id).collect::<Vec<_>>(), [other]);
}
