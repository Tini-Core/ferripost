//! AI state tests: annotations (user-override preservation), decisions,
//! jobs (duplicate id), usage (strict month validation).

use super::*;
use crate::open_in_memory;
use rusqlite::params;

#[test]
fn ai_annotation_upsert_preserves_user_override_category() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let mid = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-a", "Hello", now()),
    );

    // Model annotates.
    save_ai_annotation(&db, &annotation_input(mid, "work")).expect("save annotation");

    // User explicitly overrides the category.
    assert!(set_user_override_category(&db, mid, Some("personal")).expect("set override"));

    // Model re-runs (upsert): the override must SURVIVE — the model upsert
    // no longer writes user_override_category at all.
    let mut rerun = annotation_input(mid, "newsletter");
    rerun.priority = 5;
    save_ai_annotation(&db, &rerun).expect("re-save annotation");

    let (cat, priority, user_override): (String, i64, Option<String>) = db
        .query_row(
            "SELECT category, priority, user_override_category
             FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("annotation row");
    assert_eq!(cat, "newsletter", "model fields update");
    assert_eq!(priority, 5);
    assert_eq!(
        user_override.as_deref(),
        Some("personal"),
        "user override must survive model re-runs"
    );

    // Explicit user clear works through the dedicated setter.
    assert!(set_user_override_category(&db, mid, None).expect("clear override"));
    let cleared: Option<String> = db
        .query_row(
            "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("cleared");
    assert_eq!(cleared, None);
}

#[test]
fn ai_annotation_and_decision() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let mid = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-a", "Hello", now()),
    );

    let mut input = annotation_input(mid, "work");
    input.action_items_json = Some(r#"[{"title":"Task"}]"#.to_string());
    input.needs_reply = true;
    input.confidence = Some(0.95);
    input.prompt_version = 2;
    input.cost_usd = Some(0.001);
    save_ai_annotation(&db, &input).expect("save annotation");

    save_ai_decision(
        &db,
        &AiDecisionInput {
            message_id: mid,
            model: "decision-model".to_string(),
            category: Some("work".to_string()),
            category_confidence: Some(0.9),
            priority_score: Some(3.5),
            needs_reply: Some(0.8),
            addressed_to_me: Some(0.95),
            has_request: Some(0.7),
            proposes_meeting: Some(0.1),
            phishing: Some(0.05),
            phishing_signals_json: None,
            spam: Some(0.02),
            created_at: now(),
        },
    )
    .expect("save decision");

    let cat: String = db
        .query_row(
            "SELECT category FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("category");
    assert_eq!(cat, "work");

    let phishing: f64 = db
        .query_row(
            "SELECT phishing FROM ai_decisions WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("phishing");
    assert!((phishing - 0.05).abs() < f64::EPSILON);
}

#[test]
fn ai_job_queue_lifecycle() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let mid = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-a", "Hello", now()),
    );

    enqueue_ai_job(&db, mid, AiJobKind::Triage).expect("enqueue");

    let job = claim_next_ai_job(&db, now()).expect("claim").expect("job");
    assert_eq!(job.message_id, mid);
    assert_eq!(job.kind, AiJobKind::Triage);
    assert_eq!(job.status, "running");

    assert!(
        claim_next_ai_job(&db, now())
            .expect("claim empty")
            .is_none()
    );

    let later = |at| AiJobResult::Failed {
        retry_at: Some(at),
        error: "provider error",
    };
    finish_ai_job(&db, job.id, later(now() + 60_000)).expect("fail");
    assert!(
        claim_next_ai_job(&db, now())
            .expect("claim too early")
            .is_none()
    );
    let job = claim_next_ai_job(&db, now() + 120_000)
        .expect("claim after backoff")
        .expect("job after backoff");
    assert_eq!(job.attempts, 1);

    // A finished job stays, so discovery does not add it again.
    finish_ai_job(&db, job.id, AiJobResult::Done(None)).expect("complete");
    assert_eq!(
        enqueue_ai_job(&db, mid, AiJobKind::Triage).expect("enqueue 2"),
        job.id
    );
    assert!(claim_next_ai_job(&db, i64::MAX).expect("claim").is_none());
}

#[test]
fn ai_job_enqueue_duplicate_returns_existing_id() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));

    let mid1 = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-a", "One", now()),
    );
    let mid2 = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(2, "thread-b", "Two", now()),
    );

    let id1 = enqueue_ai_job(&db, mid1, AiJobKind::Triage).expect("enqueue 1");
    // An unrelated insert in between (would corrupt last_insert_rowid).
    let id2 = enqueue_ai_job(&db, mid2, AiJobKind::Draft).expect("enqueue 2");
    assert_ne!(id1, id2);

    // Duplicate enqueue must return the EXISTING job's id — not the id of
    // the unrelated insert that happened in between.
    let dup = enqueue_ai_job(&db, mid1, AiJobKind::Triage).expect("enqueue dup");
    assert_eq!(dup, id1, "duplicate must return the existing row id");

    // And only one job row exists for (mid1, triage).
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM ai_jobs WHERE message_id = ?1 AND kind = 'triage'",
            params![mid1],
            |r| r.get(0),
        )
        .expect("job count");
    assert_eq!(count, 1);
}

#[test]
fn ai_usage_logging() {
    let db = open_in_memory().expect("open db");

    log_ai_usage(&db, "2026-02-14", "model-a", 100, 50, 0.01).expect("log 1");
    log_ai_usage(&db, "2026-02-14", "model-a", 200, 100, 0.02).expect("log 2");
    log_ai_usage(&db, "2026-02-14", "model-b", 50, 25, 0.005).expect("log 3");
    log_ai_usage(&db, "2026-02-01", "model-a", 500, 250, 0.05).expect("log 4");

    let summary = get_daily_monthly_usage(&db, "2026-02-14").expect("summary");
    assert!((summary.today_cost_usd - 0.035).abs() < 1e-9);
    assert!((summary.month_cost_usd - 0.085).abs() < 1e-9);
}

#[test]
fn ai_usage_rejects_invalid_day_formats() {
    let db = open_in_memory().expect("open db");
    log_ai_usage(&db, "2026-02-14", "model-a", 100, 50, 0.01).expect("log");

    // Strict YYYY-MM-DD required: no raw LIKE prefix accepting %/_ , no
    // byte-slice panics on non-ASCII.
    for bad in [
        "2026-02-1",   // too short
        "2026-2-14",   // bad shape
        "2026%02%14",  // wildcard injection
        "2026-02-14x", // too long
        "2026-02-1₄",  // non-ASCII digit (multi-byte)
        "",            // empty
        "2026/02/14",  // wrong separator
    ] {
        assert!(
            get_daily_monthly_usage(&db, bad).is_err(),
            "day {bad:?} must be rejected"
        );
    }

    // Valid day still works.
    assert!(get_daily_monthly_usage(&db, "2026-02-14").is_ok());
}

#[test]
fn manual_override_upserts_without_existing_annotation_and_deletes_on_reset() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "alice@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let mid = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-unannotated", "Hello", now()),
    );

    // No ai_annotations row exists yet — setting a category upserts a manual row.
    assert!(set_user_override_category(&db, mid, Some("work")).expect("upsert override"));
    let (cat, ov, model): (String, Option<String>, String) = db
        .query_row(
            "SELECT category, user_override_category, model FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("manual annotation row");
    assert_eq!(cat, "work");
    assert_eq!(ov.as_deref(), Some("work"));
    assert_eq!(model, "manual");

    // Resetting (None) removes the manual-only row so it returns to uncategorized.
    assert!(set_user_override_category(&db, mid, None).expect("reset manual override"));
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM ai_annotations WHERE message_id = ?1",
            params![mid],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(count, 0);
}

#[test]
fn thread_task_suggestion_accept_and_dismiss_roundtrip() {
    let db = open_in_memory().expect("open db");
    let acc = make_account(&db, "bob@example.com", "Personal");
    let folder = make_folder(&db, acc, "INBOX", Some("\\Inbox"));
    let mid = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(1, "thread-task-1", "Send invoice", now()),
    );
    let mid2 = insert_envelope(
        &db,
        acc,
        folder,
        &make_envelope(2, "thread-task-2", "Review draft", now()),
    );

    db.execute(
        "INSERT INTO ai_annotations (message_id, category, priority, action_items_json, needs_reply, model, prompt_version, created_at)
         VALUES (?1, 'work', 4, '[{\"title\":\"Send Q4 invoice\",\"due\":\"2026-12-31\"}]', 1, 'test', 1, ?2)",
        params![mid, now()],
    )
    .expect("seed annotation 1");
    db.execute(
        "INSERT INTO ai_annotations (message_id, category, priority, action_items_json, needs_reply, model, prompt_version, created_at)
         VALUES (?1, 'work', 3, '[{\"title\":\"Review draft\",\"due\":null}]', 1, 'test', 1, ?2)",
        params![mid2, now()],
    )
    .expect("seed annotation 2");

    // Before deciding: accepted = false
    let s1 = get_thread_task_suggestion(&db, "thread-task-1")
        .expect("get suggestion")
        .expect("some");
    assert_eq!(s1.label, "Send Q4 invoice");
    assert_eq!(s1.due.as_deref(), Some("2026-12-31"));
    assert!(!s1.accepted);
    let open = |db: &rusqlite::Connection, limit| -> Vec<String> {
        let open = open_task_suggestions(db, 0, limit).expect("open suggestions");
        open.into_iter().map(|open| open.task.label).collect()
    };
    assert_eq!(open(&db, 50).len(), 2);
    assert_eq!(open(&db, 1).len(), 1);

    // The same mail to somebody else suggests nothing.
    db.execute(
        "UPDATE messages SET to_json = replace(to_json, 'bob@', 'team@') WHERE id = ?1",
        params![mid2],
    )
    .expect("readdress");
    assert!(
        get_thread_task_suggestion(&db, "thread-task-2")
            .expect("get suggestion")
            .is_none()
    );
    db.execute(
        "UPDATE messages SET to_json = replace(to_json, 'team@', 'bob@') WHERE id = ?1",
        params![mid2],
    )
    .expect("readdress back");

    // Accept creates open task and flips accepted = true
    let tid = decide_task_suggestion(&db, "thread-task-1", true, now())
        .expect("accept")
        .expect("task id");
    let task = get_task(&db, tid).expect("get task").expect("task");
    assert_eq!(task.title, "Send Q4 invoice");
    assert_eq!(task.status, TaskStatus::Open);
    let s1_after = get_thread_task_suggestion(&db, "thread-task-1")
        .expect("get suggestion")
        .expect("some");
    assert!(s1_after.accepted);
    let keys = ["thread-task-1", "thread-task-2", "elsewhere"].map(str::to_owned);
    let all = thread_task_suggestions(&db, &keys).expect("suggestions");
    assert_eq!(all.len(), 2);
    assert!(all["thread-task-1"].accepted);
    assert_eq!(all["thread-task-2"].label, "Review draft");

    // Dismiss creates dismissed marker and hides suggestion
    decide_task_suggestion(&db, "thread-task-2", false, now()).expect("dismiss");
    assert!(
        get_thread_task_suggestion(&db, "thread-task-2")
            .expect("get suggestion 2")
            .is_none()
    );
}
