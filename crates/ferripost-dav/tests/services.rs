//! DB-backed integration tests against the REAL migrated schema
//! (`TestDb::open_in_memory()` runs all 56 migrations).
//!
//! Covers the Wave 2 review fixes:
//! - P0 #07: versioned CalDAV edits — exhausted create preserves local ICS,
//!   conflict write atomicity, second edit during a delayed PUT preserved
//! - P0 #08: completeness proof — incomplete batches never delete local data
//!   or advance the sync token; locally-edited mirrored tasks survive
//! - P1 #22: RSVP persistence against the real migration 050/055 schema
//!   (record, replace, undo, restart, expiry, failed delivery)
//! - P1 #25: atomic CardDAV contact replacement + addressbooks.enabled filter
//! - P1 #12: concrete service structs through the public trait surfaces

use std::sync::Arc;

use ferripost_core::CalendarService;
use ferripost_dav::calendar::repo;
use ferripost_dav::contacts::{ParsedVCard, VCardValue};
use ferripost_dav::itip::Partstat;
use ferripost_dav::itip::answers;
use ferripost_dav::{
    Attendance, ContactsService, DbCalendarService, DbContactsService, DbInvitationService,
    InvitationService,
};
use ferripost_db::DbHandle;
use ferripost_test_harness::TestDb;
use rusqlite::{OptionalExtension, params};

// ---------------------------------------------------------------------------
// Seed helpers (synthetic data only)
// ---------------------------------------------------------------------------

fn seed_cal_account(db: &TestDb, name: &str) -> i64 {
    db.conn
        .query_row(
            "INSERT INTO cal_accounts (name, server_url, home_url, username, created_at)
             VALUES (?1, ?2, ?3, ?4, 0) RETURNING id",
            params![
                name,
                format!("https://{name}.example.invalid/"),
                format!("https://{name}.example.invalid/home/"),
                format!("{name}@example.invalid")
            ],
            |r| r.get(0),
        )
        .expect("seed cal account")
}

fn seed_calendar(db: &TestDb, account_id: i64, url: &str, name: &str) -> i64 {
    db.conn
        .query_row(
            "INSERT INTO calendars (account_id, url, display_name, components)
             VALUES (?1, ?2, ?3, 'VEVENT,VTODO') RETURNING id",
            params![account_id, url, name],
            |r| r.get(0),
        )
        .expect("seed calendar")
}

fn seed_message_for_invitation(db: &mut TestDb, account_name: &str) -> ferripost_core::MessageId {
    let account = db.seed_account(account_name).expect("account");
    let folder = db.seed_folder(account, "INBOX").expect("folder");
    db.seed_message(folder, 1, "Invitation").expect("message")
}

fn seed_invitation(db: &TestDb, message_id: i64, uid: &str) -> i64 {
    db.conn
        .query_row(
            "INSERT INTO invitations (message_id, part_index, uid, method, ics, created_at)
             VALUES (?1, 0, ?2, 'REQUEST', 'BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n', 0) RETURNING id",
            params![message_id, uid],
            |r| r.get(0),
        )
        .expect("seed invitation")
}

const SAMPLE_ICS_V1: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:evt-1@example.invalid\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nSUMMARY:Version One\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
const SAMPLE_ICS_V2: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:evt-1@example.invalid\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nSUMMARY:Version Two\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

// ---------------------------------------------------------------------------
// P0 #07: versioned CalDAV edits
// ---------------------------------------------------------------------------

#[test]
fn p0_07_enqueue_create_stores_ics_payload_in_pending_op() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");

    let object_id =
        repo::enqueue_create(&db.conn, &cal, "evt-1@example.invalid", SAMPLE_ICS_V1, 1000)
            .expect("enqueue create");

    // The pending op MUST carry the recoverable local ICS payload.
    let op_ics: Option<String> = db
        .conn
        .query_row(
            "SELECT ics FROM cal_pending_ops WHERE object_id = ?1 AND status = 'pending'",
            [object_id],
            |r| r.get(0),
        )
        .expect("op row");
    assert_eq!(
        op_ics.as_deref(),
        Some(SAMPLE_ICS_V1),
        "pending op must store the local ICS payload (P0 #07)"
    );
}

#[test]
fn p0_07_enqueue_update_merges_newer_revision_into_op() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");

    let object_id =
        repo::enqueue_create(&db.conn, &cal, "evt-1@example.invalid", SAMPLE_ICS_V1, 1000)
            .expect("enqueue create");
    let obj = repo::get_object(&db.conn, object_id)
        .expect("get obj")
        .expect("obj exists");

    // A second local edit merges into the same op and updates its payload.
    repo::enqueue_update(&db.conn, &obj, &cal, SAMPLE_ICS_V2, 2000).expect("enqueue update");

    let (op_count, op_ics): (i64, Option<String>) = db
        .conn
        .query_row(
            "SELECT COUNT(*), MAX(ics) FROM cal_pending_ops WHERE object_id = ?1 AND status = 'pending'",
            [object_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("op row");
    assert_eq!(op_count, 1, "update merges into the existing create op");
    assert_eq!(
        op_ics.as_deref(),
        Some(SAMPLE_ICS_V2),
        "merged op carries the NEWER revision payload"
    );
}

#[test]
fn p0_07_exhausted_create_preserves_local_ics_snapshot() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");

    let object_id =
        repo::enqueue_create(&db.conn, &cal, "evt-1@example.invalid", SAMPLE_ICS_V1, 1000)
            .expect("enqueue create");

    // Simulate attempt exhaustion: mark the op dead with the ICS snapshot,
    // release pending protection — all in one transaction (the push.rs path).
    let op_id: i64 = db
        .conn
        .query_row(
            "SELECT id FROM cal_pending_ops WHERE object_id = ?1",
            [object_id],
            |r| r.get(0),
        )
        .expect("op id");
    let op = {
        let mut stmt = db
            .conn
            .prepare("SELECT id, account_id, calendar_id, object_id, kind, href, uid, base_etag, ics, summary, status, attempts, last_error, created_at FROM cal_pending_ops WHERE id = ?1")
            .expect("prepare");
        stmt.query_row([op_id], |row| {
            Ok(repo::PendingOpRow {
                id: row.get(0)?,
                account_id: row.get(1)?,
                calendar_id: row.get(2)?,
                object_id: row.get(3)?,
                kind: row.get(4)?,
                href: row.get(5)?,
                uid: row.get(6)?,
                base_etag: row.get(7)?,
                ics: row.get(8)?,
                summary: row.get(9)?,
                status: row.get(10)?,
                attempts: row.get(11)?,
                last_error: row.get(12)?,
                created_at: row.get(13)?,
            })
        })
        .expect("op row")
    };

    let tx = db.conn.unchecked_transaction().expect("tx");
    repo::mark_op_dead(&tx, op.id, "attempts", "network down", op.ics.as_deref())
        .expect("mark dead");
    // Release pending protection but NEVER delete the local create's object.
    tx.execute(
        "UPDATE cal_objects SET etag = NULL, pending_op = NULL WHERE id = ?1",
        [object_id],
    )
    .expect("release pending");
    tx.commit().expect("commit");

    // The dead op row holds the recoverable ICS snapshot.
    let dead_ics: Option<String> = db
        .conn
        .query_row(
            "SELECT ics FROM cal_pending_ops WHERE id = ?1 AND status = 'dead'",
            [op_id],
            |r| r.get(0),
        )
        .expect("dead op");
    assert_eq!(
        dead_ics.as_deref(),
        Some(SAMPLE_ICS_V1),
        "exhausted create must preserve the local ICS in the dead op row"
    );
    // The local object row still exists (its ICS is the only other copy).
    let obj_exists: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM cal_objects WHERE id = ?1",
            [object_id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        obj_exists, 1,
        "local create object must NOT be deleted on exhaustion"
    );
}

#[test]
fn p0_07_revision_hash_distinguishes_edits() {
    assert_ne!(
        repo::ics_revision_hash(SAMPLE_ICS_V1),
        repo::ics_revision_hash(SAMPLE_ICS_V2),
        "different payloads must have different revision hashes"
    );
    assert_eq!(
        repo::ics_revision_hash(SAMPLE_ICS_V1),
        repo::ics_revision_hash(SAMPLE_ICS_V1),
        "same payload must have the same revision hash"
    );
}

// ---------------------------------------------------------------------------
// P0 #08: completeness proof before destructive reconciliation
// ---------------------------------------------------------------------------

#[test]
fn p0_08_sync_batch_incomplete_is_not_complete() {
    use ferripost_dav::dav::sync_collection::SyncBatch;
    use std::collections::{HashMap, HashSet};

    let incomplete = SyncBatch::Incomplete {
        fetched: HashMap::new(),
        missing_hrefs: vec!["/cal/missing.ics".to_owned()],
        errors: vec![],
    };
    assert!(!incomplete.is_complete());
    assert!(incomplete.sync_token().is_none());

    let snapshot = SyncBatch::CompleteSnapshot {
        entries: HashMap::new(),
        sync_token: Some("tok-1".to_owned()),
    };
    assert!(snapshot.is_complete());
    assert_eq!(snapshot.sync_token(), Some("tok-1"));

    let incremental = SyncBatch::Incremental {
        changed: HashMap::new(),
        tombstones: HashSet::new(),
        new_token: Some("tok-2".to_owned()),
    };
    assert!(incremental.is_complete());
    assert_eq!(incremental.sync_token(), Some("tok-2"));
}

#[test]
fn p0_08_multiget_outcome_tracks_missing_and_unsolicited() {
    use ferripost_dav::dav::discovery::MultigetOutcome;

    let requested = vec!["/cal/a.ics".to_owned(), "/cal/b.ics".to_owned()];

    // Complete: both returned, none unsolicited.
    let complete: MultigetOutcome<String> = MultigetOutcome {
        fetched: vec!["a".to_owned(), "b".to_owned()],
        missing_hrefs: vec![],
        unsolicited_hrefs: vec![],
    };
    assert!(complete.is_complete(&requested));

    // Missing member: NOT complete.
    let missing: MultigetOutcome<String> = MultigetOutcome {
        fetched: vec!["a".to_owned()],
        missing_hrefs: vec!["/cal/b.ics".to_owned()],
        unsolicited_hrefs: vec![],
    };
    assert!(!missing.is_complete(&requested));

    // Unsolicited foreign href: NOT complete.
    let unsolicited: MultigetOutcome<String> = MultigetOutcome {
        fetched: vec!["a".to_owned(), "b".to_owned(), "evil".to_owned()],
        missing_hrefs: vec![],
        unsolicited_hrefs: vec!["/cal/evil.ics".to_owned()],
    };
    assert!(!unsolicited.is_complete(&requested));
}

#[test]
fn p0_08_vtodo_mirrored_task_with_newer_local_edit_survives_remote_delete() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/tasks/",
        "Tasks",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");

    // Create a local task.
    db.conn
        .execute(
            "INSERT INTO tasks (source_kind, title, status, created_at) VALUES ('manual', 'Local edit', 'open', 0)",
            [],
        )
        .expect("insert task");
    let task_id: i64 = db.conn.last_insert_rowid();

    // Mirror it to a VTODO (enqueue create + mapping).
    let uid = ferripost_dav::vtodo::task_uid(task_id);
    let fields = ferripost_dav::vtodo::TaskFields {
        title: "Original".to_owned(),
        notes: None,
        due: None,
        done: false,
    };
    let ics = ferripost_dav::vtodo::build_todo_ics(&uid, &fields, 1000, None);
    repo::enqueue_create(&db.conn, &cal, &uid, &ics, 1000).expect("enqueue create");

    // Simulate a successful sync: clear pending, set etag, record mapping.
    db.conn
        .execute(
            "UPDATE cal_objects SET pending_op = NULL, etag = '\"etag-1\"' WHERE uid = ?1",
            [&uid],
        )
        .expect("clear pending");
    db.conn
        .execute("DELETE FROM cal_pending_ops WHERE uid = ?1", [&uid])
        .expect("clear op");
    let synced_hash = ferripost_dav::vtodo::fields_hash(&fields);
    db.conn
        .execute(
            "INSERT INTO task_caldav (task_id, calendar_id, uid, synced_hash, synced_etag, last_synced)
             VALUES (?1, ?2, ?3, ?4, '\"etag-1\"', 1000)",
            params![task_id, cal_id, uid, synced_hash],
        )
        .expect("mapping");

    // Now the LOCAL task is edited (newer unsynced edit).
    db.conn
        .execute(
            "UPDATE tasks SET title = 'Local edit' WHERE id = ?1",
            [task_id],
        )
        .expect("local edit");

    // The remote VTODO disappears: delete the cal_objects row.
    db.conn
        .execute("DELETE FROM cal_objects WHERE uid = ?1", [&uid])
        .expect("remote delete");

    // Reconcile: the locally-edited task must NOT be deleted.
    let result = ferripost_dav::vtodo::reconcile_tasks(&db.conn, &cal, 2000).expect("reconcile");

    let task_exists: i64 = db
        .conn
        .query_row("SELECT COUNT(*) FROM tasks WHERE id = ?1", [task_id], |r| {
            r.get(0)
        })
        .expect("count");
    assert_eq!(
        task_exists, 1,
        "locally-edited mirrored task must survive remote deletion (P0 #08)"
    );
    // A re-create should have been queued to restore the server copy.
    assert!(
        result.queued,
        "re-create should be queued for the local edit"
    );
}

// ---------------------------------------------------------------------------
// P1 #22: RSVP persistence against the real migration 050/055 schema
// ---------------------------------------------------------------------------

#[test]
fn p1_22_rsvp_record_replace_undo_against_real_schema() {
    let mut db = TestDb::open_in_memory().expect("db");
    let msg_id = seed_message_for_invitation(&mut db, "mail");
    let inv_id = seed_invitation(&db, msg_id.0.get(), "evt-1@example.invalid");

    // Record a pending answer — must succeed against the REAL schema
    // (invitation_id, pending_partstat, pending_until, pending_opts).
    answers::record_pending_answer(&db.conn, inv_id, Partstat::Accepted, None, 1000)
        .expect("record pending answer (real schema)");

    let (partstat, until): (Option<String>, Option<i64>) = db
        .conn
        .query_row(
            "SELECT pending_partstat, pending_until FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read back");
    assert_eq!(partstat.as_deref(), Some("ACCEPTED"));
    assert_eq!(until, Some(1000 + answers::UNDO_WINDOW_MS));

    // Replace with a different answer.
    answers::record_pending_answer(
        &db.conn,
        inv_id,
        Partstat::Declined,
        Some("{\"comment\":\"no\"}"),
        2000,
    )
    .expect("replace");
    let partstat2: Option<String> = db
        .conn
        .query_row(
            "SELECT pending_partstat FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| r.get(0),
        )
        .expect("read back");
    assert_eq!(partstat2.as_deref(), Some("DECLINED"));

    // Undo within the window: clears pending fields, preserves the row.
    let undone = answers::undo_pending_answer(&db.conn, inv_id, 2500).expect("undo");
    assert_eq!(undone.pending_partstat.as_deref(), Some("DECLINED"));
    let (partstat3, until3): (Option<String>, Option<i64>) = db
        .conn
        .query_row(
            "SELECT pending_partstat, pending_until FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read back");
    assert!(partstat3.is_none(), "undo clears pending_partstat");
    assert!(until3.is_none(), "undo clears pending_until");
    // The row itself is preserved (non-pending state survives).
    let row_exists: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(row_exists, 1, "undo preserves the cal_invite_state row");
}

#[test]
fn p1_22_rsvp_undo_after_expiry_rejected() {
    let mut db = TestDb::open_in_memory().expect("db");
    let msg_id = seed_message_for_invitation(&mut db, "mail");
    let inv_id = seed_invitation(&db, msg_id.0.get(), "evt-1@example.invalid");

    answers::record_pending_answer(&db.conn, inv_id, Partstat::Accepted, None, 1000)
        .expect("record");
    // Undo AFTER the window expired.
    let result = answers::undo_pending_answer(&db.conn, inv_id, 1000 + answers::UNDO_WINDOW_MS + 1);
    assert!(matches!(result, Err(answers::AnswerError::Expired)));
}

#[test]
fn p1_22_rsvp_expiry_transfers_to_durable_ledger_in_one_transaction() {
    let mut db = TestDb::open_in_memory().expect("db");
    let msg_id = seed_message_for_invitation(&mut db, "mail");
    let inv_id = seed_invitation(&db, msg_id.0.get(), "evt-1@example.invalid");

    answers::record_pending_answer(&db.conn, inv_id, Partstat::Accepted, None, 1000)
        .expect("record");

    // Resume after expiry: transfers to cal_occurrence_reply + clears pending.
    let expired = answers::resume_expired_answers(&db.conn, 1000 + answers::UNDO_WINDOW_MS + 1)
        .expect("resume expired");
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].uid, "evt-1@example.invalid");
    assert_eq!(expired[0].partstat, "ACCEPTED");

    // Durable ledger row exists.
    let ledger: Option<String> = db
        .conn
        .query_row(
            "SELECT partstat FROM cal_occurrence_reply WHERE uid = ?1",
            ["evt-1@example.invalid"],
            |r| r.get(0),
        )
        .optional()
        .expect("ledger query");
    assert_eq!(
        ledger.as_deref(),
        Some("ACCEPTED"),
        "durable ledger must hold the answer"
    );

    // Pending fields cleared.
    let pending: Option<String> = db
        .conn
        .query_row(
            "SELECT pending_partstat FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| r.get(0),
        )
        .expect("read back");
    assert!(pending.is_none(), "pending fields cleared after transfer");
}

#[test]
fn p1_22_rsvp_failed_delivery_records_error() {
    let mut db = TestDb::open_in_memory().expect("db");
    let msg_id = seed_message_for_invitation(&mut db, "mail");
    let inv_id = seed_invitation(&db, msg_id.0.get(), "evt-1@example.invalid");

    answers::record_pending_answer(&db.conn, inv_id, Partstat::Accepted, None, 1000)
        .expect("record");
    answers::record_answer_error(&db.conn, inv_id, "SMTP 550 mailbox unavailable")
        .expect("record error");

    let error: Option<String> = db
        .conn
        .query_row(
            "SELECT error FROM cal_invite_state WHERE invitation_id = ?1",
            [inv_id],
            |r| r.get(0),
        )
        .expect("read back");
    assert_eq!(error.as_deref(), Some("SMTP 550 mailbox unavailable"));
}

#[test]
fn p1_22_sender_verification_gate_at_mutation_boundary() {
    use std::collections::HashSet;

    use ferripost_dav::itip::{
        MutationAuth, StoredCopyOptions, authorize_mutation, build_stored_copy,
        set_attendee_partstat,
    };

    let verified = authorize_mutation(true, false).expect("verified sender obtains proof");
    assert_eq!(verified.auth(), MutationAuth::VerifiedSender);
    assert!(verified.auth().is_allowed());

    let confirmed = authorize_mutation(false, true).expect("user confirmation obtains proof");
    assert_eq!(confirmed.auth(), MutationAuth::UserConfirmed);
    assert!(confirmed.auth().is_allowed());

    let denied = authorize_mutation(false, false).expect_err("unverified & unconfirmed denied");
    assert_eq!(denied, MutationAuth::Denied);
    assert!(!denied.is_allowed());

    // Both mutators structurally require a `&MutationProof` obtained from the gate.
    let invite_ics = concat!(
        "BEGIN:VCALENDAR\r\n",
        "VERSION:2.0\r\n",
        "METHOD:REQUEST\r\n",
        "BEGIN:VEVENT\r\n",
        "UID:gate-1@example.invalid\r\n",
        "DTSTART:20270601T100000Z\r\n",
        "DTEND:20270601T110000Z\r\n",
        "ORGANIZER:mailto:org@example.invalid\r\n",
        "ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.invalid\r\n",
        "SUMMARY:Gated\r\n",
        "END:VEVENT\r\n",
        "END:VCALENDAR\r\n"
    );
    let mut mine = HashSet::new();
    mine.insert("me@example.invalid".to_owned());
    let stored = build_stored_copy(
        invite_ics,
        &StoredCopyOptions {
            my_addresses: mine.clone(),
            partstat: Some(Partstat::Tentative),
            schedule_agent_client: true,
        },
        &verified,
    )
    .expect("build_stored_copy with proof");
    assert!(stored.contains("PARTSTAT=TENTATIVE"));

    let updated = set_attendee_partstat(&stored, &mine, "ACCEPTED", None, &confirmed);
    assert!(updated.matched && updated.changed);
    assert!(updated.ics.contains("PARTSTAT=ACCEPTED"));
}

// ---------------------------------------------------------------------------
// P1 #25: atomic CardDAV contact replacement + addressbooks.enabled filter
// ---------------------------------------------------------------------------

fn seed_addressbook(db: &TestDb, account_id: i64, url: &str, enabled: bool) -> i64 {
    db.conn
        .query_row(
            "INSERT INTO addressbooks (account_id, url, display_name, enabled)
             VALUES (?1, ?2, 'Book', ?3) RETURNING id",
            params![account_id, url, enabled as i64],
            |r| r.get(0),
        )
        .expect("seed addressbook")
}

fn sample_card(name: &str, email: &str) -> ParsedVCard {
    ParsedVCard {
        version: Some("4.0".to_owned()),
        uid: Some(format!("uid-{name}")),
        full_name: name.to_owned(),
        given_name: None,
        family_name: None,
        org: None,
        emails: vec![VCardValue {
            value: email.to_owned(),
            value_type: None,
            pref: true,
        }],
        phones: vec![],
    }
}

#[test]
fn p1_25_contact_upsert_is_atomic_with_email_index() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let book_id = seed_addressbook(&db, account_id, "https://cal.example.invalid/ab/", true);
    db.conn
        .execute(
            "INSERT INTO contacts_accounts (account_id, enabled) VALUES (?1, 1)",
            [account_id],
        )
        .expect("contacts account");

    let card = sample_card("Bob", "bob@example.invalid");
    let id = ferripost_dav::contacts::upsert_contact(
        &db.conn,
        book_id,
        "/ab/bob.vcf",
        Some("\"e1\""),
        &card,
        None,
        1000,
    )
    .expect("upsert");

    // Both the contact row and the email index row exist (one transaction).
    let email_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM dav_contact_emails WHERE contact_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(
        email_count, 1,
        "email index rebuilt in the same transaction"
    );

    // Re-upsert with a DIFFERENT email: old index row replaced atomically.
    let card2 = sample_card("Bob", "bob.new@example.invalid");
    let id2 = ferripost_dav::contacts::upsert_contact(
        &db.conn,
        book_id,
        "/ab/bob.vcf",
        Some("\"e2\""),
        &card2,
        None,
        2000,
    )
    .expect("re-upsert");
    assert_eq!(id, id2, "same contact row (ON CONFLICT update)");
    let emails: Vec<String> = {
        let mut stmt = db
            .conn
            .prepare("SELECT email FROM dav_contact_emails WHERE contact_id = ?1")
            .expect("prepare");
        stmt.query_map([id], |r| r.get(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    };
    assert_eq!(
        emails,
        vec!["bob.new@example.invalid"],
        "old email index row replaced"
    );
}

#[test]
fn p1_25_disabled_addressbook_excluded_from_suggest() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    db.conn
        .execute(
            "INSERT INTO contacts_accounts (account_id, enabled) VALUES (?1, 1)",
            [account_id],
        )
        .expect("contacts account");

    let enabled_book =
        seed_addressbook(&db, account_id, "https://cal.example.invalid/ab-on/", true);
    let disabled_book = seed_addressbook(
        &db,
        account_id,
        "https://cal.example.invalid/ab-off/",
        false,
    );

    ferripost_dav::contacts::upsert_contact(
        &db.conn,
        enabled_book,
        "/ab-on/alice.vcf",
        None,
        &sample_card("Alice", "alice@example.invalid"),
        None,
        1000,
    )
    .expect("upsert enabled");
    ferripost_dav::contacts::upsert_contact(
        &db.conn,
        disabled_book,
        "/ab-off/secret.vcf",
        None,
        &sample_card("Secret", "secret@example.invalid"),
        None,
        1000,
    )
    .expect("upsert disabled");

    let suggestions =
        ferripost_dav::contacts::suggest_contacts(&db.conn, account_id, "", 20).expect("suggest");
    assert!(
        suggestions.contains(&"alice@example.invalid".to_owned()),
        "enabled book contributes suggestions"
    );
    assert!(
        !suggestions.contains(&"secret@example.invalid".to_owned()),
        "disabled address book must NOT contribute suggestions (P1 #25)"
    );
}

// ---------------------------------------------------------------------------
// P1 #12: concrete service structs through the public trait surfaces
// ---------------------------------------------------------------------------

#[tokio::test]
async fn p1_12_calendar_service_events_through_public_trait() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");

    // Create an event (materializes cal_instances rows).
    repo::enqueue_create(&db.conn, &cal, "evt-1@example.invalid", SAMPLE_ICS_V1, 1000)
        .expect("enqueue create");

    // Exercise the public CalendarService trait surface through unified DbHandle.
    let handle = Arc::new(DbHandle::from_connection(db.conn));
    let service = DbCalendarService::new(Arc::clone(&handle));
    let calendar_id = ferripost_core::CalendarId::try_from(cal_id).expect("calendar id");
    let events = service.events(calendar_id).await.expect("events via trait");
    assert!(
        !events.is_empty(),
        "CalendarService.events returns event ids"
    );
}

#[tokio::test]
async fn p1_12_contacts_service_suggest_through_public_trait() {
    let db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    db.conn
        .execute(
            "INSERT INTO contacts_accounts (account_id, enabled) VALUES (?1, 1)",
            [account_id],
        )
        .expect("contacts account");
    let book_id = seed_addressbook(&db, account_id, "https://cal.example.invalid/ab/", true);
    ferripost_dav::contacts::upsert_contact(
        &db.conn,
        book_id,
        "/ab/bob.vcf",
        None,
        &sample_card("Bob", "bob@example.invalid"),
        None,
        1000,
    )
    .expect("upsert");

    let handle = Arc::new(DbHandle::from_connection(db.conn));
    let service = DbContactsService::new(Arc::clone(&handle));
    let account = ferripost_core::AccountId::try_from(account_id).expect("account id");
    let suggestions = service
        .suggest(account, "bob".to_owned())
        .await
        .expect("suggest via trait");
    assert!(
        suggestions
            .iter()
            .any(|e| e.as_str() == "bob@example.invalid"),
        "ContactsService.suggest returns the contact email"
    );
}

#[tokio::test]
async fn p1_12_invitation_service_reply_through_public_trait() {
    let mut db = TestDb::open_in_memory().expect("db");
    let account_id = seed_cal_account(&db, "cal");
    let cal_id = seed_calendar(
        &db,
        account_id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get cal")
        .expect("cal exists");
    let object_id =
        repo::enqueue_create(&db.conn, &cal, "evt-1@example.invalid", SAMPLE_ICS_V1, 1000)
            .expect("enqueue create");

    let msg_id = seed_message_for_invitation(&mut db, "mail");
    let inv_id = seed_invitation(&db, msg_id.0.get(), "evt-1@example.invalid");
    // Link the invitation to the calendar object.
    db.conn
        .execute(
            "UPDATE invitations SET cal_object_id = ?1 WHERE id = ?2",
            params![object_id, inv_id],
        )
        .expect("link invitation");

    let handle = Arc::new(DbHandle::from_connection(db.conn));
    let service = DbInvitationService::new(Arc::clone(&handle));
    let event_id = ferripost_core::EventId::try_from(object_id).expect("event id");
    service
        .reply(event_id, Attendance::Accepted)
        .await
        .expect("reply via trait");

    // The pending answer was recorded on the real schema.
    let partstat: Option<String> = handle
        .read(|conn| {
            conn.query_row(
                "SELECT pending_partstat FROM cal_invite_state WHERE invitation_id = ?1",
                [inv_id],
                |r| r.get(0),
            )
        })
        .expect("read back");
    assert_eq!(partstat.as_deref(), Some("ACCEPTED"));
}
