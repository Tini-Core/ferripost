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

#[test]
fn a_draft_keeps_its_files_wherever_it_goes() {
    let db = open_in_memory().expect("open db");
    let files =
        |names: &[&'static str]| -> Vec<(&'static str, &'static str, &'static str, &'static [u8])> {
            names
                .iter()
                .map(|name| (*name, *name, "text/plain", name.as_bytes()))
                .collect()
        };
    let stored = |key: &str| -> Vec<String> {
        draft_files(&db, key)
            .expect("files")
            .into_iter()
            .map(|file| {
                assert_eq!(file.content, file.filename.as_bytes());
                file.filename
            })
            .collect()
    };
    upsert_draft(&db, NEW_MAIL_KEY, "first", "", 1).expect("save");
    set_draft_files(&db, NEW_MAIL_KEY, files(&["a", "b"]).into_iter()).expect("files");
    set_draft_files(&db, NEW_MAIL_KEY, files(&["b", "c"]).into_iter()).expect("changed");
    assert_eq!(stored(NEW_MAIL_KEY), ["b", "c"]);

    let aside = set_draft_aside(&db, NEW_MAIL_KEY)
        .expect("aside")
        .expect("there was one");
    assert_eq!(set_draft_aside(&db, NEW_MAIL_KEY).expect("empty"), None);
    assert_eq!(stored(&aside), ["b", "c"]);
    assert!(
        get_draft(&db, &aside)
            .expect("get")
            .expect("row")
            .is_new_mail()
    );

    assert!(take_draft_up(&db, &aside, NEW_MAIL_KEY).expect("up"));
    assert_eq!(stored(NEW_MAIL_KEY), ["b", "c"]);
    assert!(!take_draft_up(&db, &aside, NEW_MAIL_KEY).expect("gone"));
    let aside = set_draft_aside(&db, NEW_MAIL_KEY)
        .expect("aside")
        .expect("key");
    assert_eq!(discard_draft(&db, NEW_MAIL_KEY, 10).expect("empty"), None);

    // Another mail takes the place while the first one is thrown away.
    let trash = discard_draft(&db, &aside, 10)
        .expect("discard")
        .expect("key");
    assert!(list_drafts(&db).expect("list").is_empty());
    assert_eq!(
        last_discarded_draft(&db).expect("last"),
        Some(trash.clone())
    );
    upsert_draft(&db, &aside, "second", "", 2).expect("save");
    let back = bring_draft_back(&db, &trash).expect("back").expect("key");
    assert_ne!(back, aside);
    assert_eq!(stored(&back), ["b", "c"]);
    assert_eq!(list_drafts(&db).expect("list").len(), 2);
    assert_eq!(bring_draft_back(&db, &trash).expect("twice"), None);

    // Only what was thrown away expires.
    discard_draft(&db, &back, 10).expect("discard");
    assert_eq!(
        expire_discarded_drafts(&db, 10 + DISCARDED_RETENTION_MS).expect("too early"),
        0
    );
    assert_eq!(
        expire_discarded_drafts(&db, 11 + DISCARDED_RETENTION_MS).expect("expired"),
        1
    );
    let texts: Vec<_> = list_drafts(&db)
        .expect("list")
        .into_iter()
        .map(|d| d.text)
        .collect();
    assert_eq!(texts, ["second"]);
    let left: i64 = db
        .query_row("SELECT count(*) FROM draft_files", [], |row| row.get(0))
        .expect("count");
    assert_eq!(left, 0);
}

#[test]
fn a_draft_keeps_its_recipients_and_its_label() {
    let db = open_in_memory().expect("open db");
    upsert_draft(&db, NEW_MAIL_KEY, "text", "", 1).expect("save");
    upsert_draft(&db, "thread-a", "answer", "", 1).expect("save");
    set_draft_mail(&db, NEW_MAIL_KEY, "{\"to\":1}", Some(("Anna", "Plan"))).expect("mail");
    set_draft_mail(&db, "thread-a", "{\"to\":2}", None).expect("mail");
    let get = |key| get_draft(&db, key).expect("get").expect("exists");
    // Saving the text again leaves them alone.
    upsert_draft(&db, NEW_MAIL_KEY, "more text", "", 2).expect("save");
    let new = get(NEW_MAIL_KEY);
    assert_eq!(new.mail_json.as_deref(), Some("{\"to\":1}"));
    assert_eq!(new.display_name.as_deref(), Some("Anna"));
    assert_eq!(new.subject.as_deref(), Some("Plan"));
    assert!(new.is_new_mail());
    let answer = get("thread-a");
    assert_eq!(answer.mail_json.as_deref(), Some("{\"to\":2}"));
    assert_eq!(answer.display_name, None);
    assert!(!answer.is_new_mail());
    assert_eq!(DISCARDED_RETENTION_MS, 2_592_000_000, "30 days");
}

// ---------------------------------------------------------------------------
// Outbox
// ---------------------------------------------------------------------------

/// The SQL and the rules in `ferripost-core` are the same machine: every
/// change is tried in every state.
#[test]
fn every_change_of_a_queued_mail_follows_the_rules() {
    use ferripost_core::OutboxEvent as Event;
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let events = [
        Event::TakeBack,
        Event::Reschedule,
        Event::Claim,
        Event::TryAgain,
        Event::WaitForConnection,
        Event::Delivered,
        Event::Failed,
        Event::LostTrack,
        Event::MakeDraft,
    ];
    for state in OutboxState::ALL {
        for event in events {
            let t = now();
            let id = enqueue_outbox(&db, acc, "{}", t, "<m@example.com>").expect("enqueue");
            db.execute(
                "UPDATE outbox SET state = ?1 WHERE id = ?2",
                params![state.as_str(), id],
            )
            .expect("state");
            let changed = match event {
                Event::TakeBack => cancel_outbox_atomic(&db, id).expect("cancel").is_some(),
                Event::Reschedule => reschedule_outbox(&db, id, t, false).expect("send now"),
                Event::Claim => !claim_due_outbox(&db, t, 1).expect("claim").is_empty(),
                Event::TryAgain => retry_outbox(&db, id, t, 1, "x").expect("retry"),
                Event::WaitForConnection => wait_for_connection(&db, id, t, 1, "x").expect("wait"),
                Event::Delivered => mark_outbox_sent(&db, id).expect("sent"),
                Event::Failed => fail_outbox(&db, id, "x").expect("fail"),
                Event::LostTrack => mark_outbox_unknown(&db, id, "x").expect("unknown"),
                Event::MakeDraft => take_unknown_outbox(&db, id).expect("take").is_some(),
            };
            let after = get_outbox(&db, id).expect("get").expect("row").state;
            let expected = state.after(event);
            assert_eq!(changed, expected.is_some(), "{state:?} {event:?}");
            assert_eq!(after, expected.unwrap_or(state), "{state:?} {event:?}");
            db.execute("DELETE FROM outbox", []).expect("clear");
        }
    }
}

#[test]
fn a_mail_that_missed_its_time_waits_until_it_gets_a_new_one() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let t = now();
    let id = enqueue_outbox(&db, acc, "{}", t + 1_000, "<m@example.com>").expect("enqueue");
    assert!(overdue_outbox(&db, t).expect("overdue").is_empty());
    assert!(!resume_overdue(&db, id, t, t).expect("not overdue"));

    // The app was closed.
    assert_eq!(hold_waiting_outbox(&db, t).expect("hold"), 1);
    assert_eq!(next_due_timestamp(&db, t).expect("next"), None);
    assert!(
        claim_due_outbox(&db, t + 5_000, 5)
            .expect("claim")
            .is_empty()
    );
    assert_eq!(overdue_outbox(&db, t).expect("overdue")[0].id, id);

    assert!(resume_overdue(&db, id, t, t + 30_000).expect("resume"));
    assert_eq!(next_due_timestamp(&db, t).expect("next"), Some(t + 30_000));
    assert!(claim_due_outbox(&db, t, 5).expect("early").is_empty());
    assert_eq!(claim_due_outbox(&db, t + 30_000, 5).expect("due").len(), 1);
}

/// A chosen time that is still to come survives a restart. Once it is over,
/// the mail waits like any other until the user has seen it.
#[test]
fn a_chosen_time_stays_until_it_has_passed() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let t = now();
    let queue = |at| enqueue_outbox(&db, acc, "{}", at, "<m@example.com>").expect("enqueue");
    let get = |id| get_outbox(&db, id).expect("get").expect("row");
    let (later, missed, plain) = (queue(t), queue(t), queue(t + 30_000));
    assert!(reschedule_outbox(&db, later, t + 60_000, true).expect("plan"));
    assert!(reschedule_outbox(&db, missed, t - 1, true).expect("plan"));

    assert_eq!(hold_waiting_outbox(&db, t).expect("hold"), 2);
    assert_eq!((get(later).send_at, get(later).planned), (t + 60_000, true));
    for id in [missed, plain] {
        assert_eq!((get(id).send_at, get(id).planned), (0, false));
    }
    let planned = planned_outbox(&db).expect("planned");
    assert_eq!(
        planned.iter().map(|row| row.id).collect::<Vec<_>>(),
        [later]
    );
    assert_eq!(waiting_outbox(&db, acc).expect("waiting").len(), 3);
    assert!(waiting_outbox(&db, acc + 1).expect("waiting").is_empty());
    assert!(
        claim_due_outbox(&db, t + 59_999, 9)
            .expect("early")
            .is_empty()
    );

    // The computer slept: the new countdown is not the user's time any more.
    let awake = t + 60_000 + ferripost_core::LATEST_START_MS;
    assert!(claim_due_outbox(&db, awake, 9).expect("late").is_empty());
    assert!(resume_overdue(&db, later, awake, awake + 30_000).expect("resume"));
    assert!(!get(later).planned);

    // A try after a passing error keeps to its own time, too.
    let next = queue(t);
    assert!(reschedule_outbox(&db, next, t, true).expect("plan"));
    assert_eq!(claim_due_outbox(&db, t, 1).expect("claim")[0].id, next);
    assert!(!reschedule_outbox(&db, next, t, true).expect("too late"));
    assert!(retry_outbox(&db, next, t, 5, "offline").expect("retry"));
    assert!(!get(next).planned);
    assert!(!reschedule_outbox(&db, next, t, true).expect("already tried"));
}

/// Waiting for the connection costs no attempt and moves only mails that
/// are due, of this account and still with the user.
#[test]
fn mails_of_an_account_wait_for_its_connection_together() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let other = make_account(&db, "bob@example.com", "Work");
    let t = now();
    let queue = |account, at| enqueue_outbox(&db, account, "{}", at, "<m@example.com>").expect("q");
    let get = |id| get_outbox(&db, id).expect("get").expect("row");
    let tried = queue(acc, t - 5);
    let due = queue(acc, t);
    let elsewhere = queue(other, t);
    let counting = queue(acc, t + 10_000);
    let missed = queue(acc, t - ferripost_core::LATEST_START_MS);
    let taken_back = queue(acc, t);
    cancel_outbox_atomic(&db, taken_back).expect("cancel");

    assert_eq!(next_due_account(&db, t).expect("next"), Some(acc));
    assert_eq!(claim_due_outbox(&db, t, 1).expect("claim")[0].id, tried);
    assert!(wait_for_connection(&db, tried, t, 30_000, "offline").expect("wait"));
    let row = get(tried);
    assert_eq!((row.attempts, row.send_at), (0, t + 30_000));

    assert_eq!(postpone_due(&db, acc, t, 30_000).expect("rest"), [due]);
    assert_eq!(get(due).send_at, t + 30_000);
    assert_eq!(get(due).attempts, 0);
    assert_eq!(get(counting).send_at, t + 10_000);
    assert_eq!(get(missed).send_at, t - ferripost_core::LATEST_START_MS);
    assert_eq!(get(taken_back).state, OutboxState::Canceled);
    assert_eq!(next_due_account(&db, t).expect("next"), Some(other));
    assert_eq!(get(elsewhere).send_at, t);
    assert!(cancel_outbox_atomic(&db, due).expect("take back").is_some());
}

#[test]
fn the_copy_of_a_sent_mail_is_never_given_up() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let year = 365 * 24 * 3_600_000;
    let id = enqueue_op(&db, acc, OpKind::Append, "{}").expect("enqueue");
    for _ in 0..3 * MAX_OP_ATTEMPTS {
        assert!(!record_op_failure(&db, id, "offline", now()).expect("fail"));
    }
    assert!(
        list_ready_ops(&db, acc, now() + 5 * 3_600_000)
            .expect("ready")
            .is_empty()
    );
    assert_eq!(
        list_ready_ops(&db, acc, now() + 7 * 3_600_000)
            .expect("ready")
            .len(),
        1
    );

    dead_letter_op(&db, id, DeadReason::NoTarget, "refused").expect("no Sent folder");
    bury_undeliverable_ops(&db, acc, now() + year).expect("bury");
    assert_eq!(list_dead_ops(&db, acc).expect("kept").len(), 1);
    make_folder(&db, acc, "Sent", Some("\\Sent"));
    bury_undeliverable_ops(&db, acc, now() + year).expect("bury");
    assert_eq!(
        list_ready_ops(&db, acc, now() + year).expect("ready").len(),
        1
    );
}

/// After a crash only the copy in the Sent folder tells whether a mail is out.
#[test]
fn a_mail_of_open_fate_is_looked_up_in_the_sent_folder() {
    let db = open_in_memory().expect("open db");
    let account = make_account(&db, "alice@example.com", "Personal");
    let sent = make_folder(&db, account, "Sent", Some("\\Sent"));
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let states = [
        "sending", "unknown", "sending", "unknown", "pending", "sent",
    ];
    for (number, state) in states.iter().enumerate() {
        let id = enqueue_outbox(&db, account, "{}", 1, &format!("<m{number}@x>")).expect("queue");
        db.execute(
            "UPDATE outbox SET state = ?1 WHERE id = ?2",
            params![state, id],
        )
        .expect("state");
    }
    // The first two arrived in Sent, the third only came back as a mail.
    for (uid, folder, id) in [(1, sent, "<m0@x>"), (2, sent, "m1@x"), (3, inbox, "<m2@x>")] {
        db.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,date,message_id)
             VALUES(?1,?2,?3,'t',1,?4)",
            params![account, folder, uid, id],
        )
        .expect("message");
    }
    let mut open: Vec<_> = interrupted_outbox(&db)
        .expect("open")
        .into_iter()
        .map(|(row, in_sent)| (row.message_id.expect("id"), in_sent))
        .collect();
    open.sort();
    let id = |number: usize| format!("<m{number}@x>");
    assert_eq!(open, [(id(0), true), (id(1), true), (id(2), false)]);
    let unknown = unknown_outbox(&db).expect("unknown");
    let ids: Vec<_> = unknown
        .into_iter()
        .filter_map(|row| row.message_id)
        .collect();
    assert_eq!(ids, [id(3), id(1)]);
}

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
    let second = claim_due_outbox(&db, now(), 1).expect("claim the other");
    assert_eq!(second[0].id, later);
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

    assert_eq!(next_due_timestamp(&db, now()).expect("next due"), None);

    let future = now() + 60_000;
    let id = enqueue_outbox(&db, acc, "{}", future, "<m@example.com>").expect("enqueue");
    assert_eq!(
        next_due_timestamp(&db, now()).expect("next due"),
        Some(future)
    );

    assert!(reschedule_outbox(&db, id, now(), false).expect("send now"));
    let row = get_outbox(&db, id).expect("get").expect("exists");
    assert!(row.send_at <= now());

    claim_due_outbox(&db, now(), 5).expect("claim");
    assert!(!reschedule_outbox(&db, id, now(), false).expect("send now after claim"));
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
