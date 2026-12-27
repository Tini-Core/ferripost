use ferripost_dav::calendar::edit::create_patched_event;
use ferripost_dav::calendar::{
    EditError, EditScope, EventPatch, EventTimePatch, PatchAttendee, PatchOrganizer, UpdateArgs,
    parse_calendar, read_attendees, repo, update_ics,
};
use ferripost_dav::itip::{
    DeliveryChannel, DeliveryState, build_publish_ics, list_delivery, load_scheduling_info,
    record_mail_outcome, record_queued_mail, record_schedule_status, remove_cancelled_event,
};
use ferripost_test_harness::TestDb;
use rusqlite::params;

fn seed_cal(db: &TestDb) -> (i64, repo::CalendarRow) {
    let acc_id: i64 = db
        .conn
        .query_row(
            "INSERT INTO cal_accounts (name, server_url, home_url, username, user_addresses, auto_schedule, created_at)
             VALUES ('Work', 'https://cal.example.invalid', 'https://cal.example.invalid/home/', 'me@example.invalid', '[\"mailto:me@example.invalid\"]', 1, 1000)
             RETURNING id",
            [],
            |r| r.get(0),
        )
        .expect("seed cal_account");
    let cal_id: i64 = db
        .conn
        .query_row(
            "INSERT INTO calendars (account_id, url, display_name, components, visible)
             VALUES (?1, 'https://cal.example.invalid/home/main/', 'Main', 'VEVENT,VTODO', 1)
             RETURNING id",
            [acc_id],
            |r| r.get(0),
        )
        .expect("seed calendar");
    let cal = repo::get_calendar(&db.conn, cal_id)
        .expect("get calendar")
        .expect("calendar exists");
    (acc_id, cal)
}

fn create_event_ics(
    summary: &str,
    time: &EventTimePatch,
    uid: &str,
    now_ms: i64,
) -> Result<String, EditError> {
    let patch = EventPatch {
        summary: Some(summary.to_owned()),
        time: Some(time.clone()),
        ..EventPatch::default()
    };
    create_patched_event(&patch, uid, now_ms)
}

#[test]
fn event_patch_updates_attendees_and_preserves_partstat() {
    let base = create_event_ics(
        "Design Review",
        &EventTimePatch {
            all_day: false,
            start: "2026-12-20T10:00:00".into(),
            end: "2026-12-20T11:00:00".into(),
            tzid: Some("UTC".into()),
        },
        "uid-patch-1",
        1000,
    )
    .expect("create");
    let with_guests = update_ics(
        &base,
        &UpdateArgs {
            scope: EditScope::All,
            recurrence_id: None,
            patch: EventPatch {
                organizer: Some(Some(PatchOrganizer {
                    email: "me@example.invalid".into(),
                    name: Some("Me".into()),
                    client_schedules: true,
                })),
                attendees: Some(vec![
                    PatchAttendee {
                        email: "alice@example.invalid".into(),
                        name: Some("Alice".into()),
                        role: "REQ-PARTICIPANT".into(),
                    },
                    PatchAttendee {
                        email: "bob@example.invalid".into(),
                        name: None,
                        role: "OPT-PARTICIPANT".into(),
                    },
                ]),
                ..Default::default()
            },
        },
        2000,
        "uid-split-1",
    )
    .expect("add guests")
    .ics;

    // Simulate Alice accepting using the real iTIP helper, then toggle Alice to optional and drop Bob.
    let proof = ferripost_dav::itip::authorize_mutation(true, false).expect("proof");
    let accepted = ferripost_dav::itip::set_attendee_partstat(
        &with_guests,
        &std::collections::HashSet::from(["alice@example.invalid".to_owned()]),
        "ACCEPTED",
        None,
        &proof,
    )
    .ics;
    let updated = update_ics(
        &accepted,
        &UpdateArgs {
            scope: EditScope::All,
            recurrence_id: None,
            patch: EventPatch {
                attendees: Some(vec![PatchAttendee {
                    email: "alice@example.invalid".into(),
                    name: Some("Alice".into()),
                    role: "OPT-PARTICIPANT".into(),
                }]),
                ..Default::default()
            },
        },
        3000,
        "uid-split-2",
    )
    .expect("toggle role")
    .ics;

    let root = parse_calendar(&updated).expect("parse");
    let ev = root.children_named("VEVENT").next().expect("vevent");
    let attendees = read_attendees(ev);
    assert_eq!(attendees.len(), 1);
    assert_eq!(attendees[0].email, "alice@example.invalid");
    assert_eq!(attendees[0].role, "OPT-PARTICIPANT");
    assert_eq!(attendees[0].partstat, "ACCEPTED");
    assert!(updated.contains("SCHEDULE-AGENT=CLIENT"));
}

#[test]
fn delivery_tracking_and_publish_comment_roundtrip() {
    let db = TestDb::open_in_memory().expect("db");
    record_queued_mail(
        &db.conn,
        "uid-del-1",
        &["Alice@Example.Invalid".into()],
        "REQUEST",
        42,
        1000,
    )
    .expect("queue");
    let rows = list_delivery(&db.conn, "uid-del-1").expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient, "alice@example.invalid");
    assert_eq!(rows[0].channel, DeliveryChannel::Mail);
    assert_eq!(rows[0].state, DeliveryState::Queued);
    assert_eq!(rows[0].reminded_at, None);

    record_mail_outcome(
        &db.conn,
        42,
        DeliveryState::Sent,
        Some("250"),
        Some("OK"),
        2000,
    )
    .expect("outcome");
    let rows = list_delivery(&db.conn, "uid-del-1").expect("list");
    assert_eq!(rows[0].state, DeliveryState::Sent);
    assert_eq!(rows[0].code.as_deref(), Some("250"));

    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:uid-del-1\r\nDTSTART:20261220T100000Z\r\nDTEND:20261220T110000Z\r\nATTENDEE;SCHEDULE-STATUS=\"2.0;Success\":mailto:bob@example.invalid\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    record_schedule_status(&db.conn, ics, 3000).expect("sched");
    let rows = list_delivery(&db.conn, "uid-del-1").expect("list");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].channel, DeliveryChannel::Server);
    assert_eq!(rows[1].state, DeliveryState::Delivered);

    let published = build_publish_ics(ics, 4000, Some("FYI for the team")).expect("pub");
    assert!(published.contains("METHOD:PUBLISH"));
    assert!(published.contains("COMMENT:FYI for the team"));
    assert!(!published.contains("ATTENDEE"));
}

#[test]
fn scheduling_info_and_safe_cancel_removal() {
    let mut db = TestDb::open_in_memory().expect("db");
    let (acc_id, cal) = seed_cal(&db);
    let mail_acc = db.seed_account("me@example.invalid").expect("mail acc");
    let folder = db.seed_folder(mail_acc, "INBOX").expect("folder");
    let msg_id = db.seed_message(folder, 1, "Cancel").expect("msg");

    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:uid-cancel-1\r\nORGANIZER:mailto:boss@example.invalid\r\nDTSTART:20261220T100000Z\r\nDTEND:20261220T110000Z\r\nSUMMARY:Townhall\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let obj_id = repo::upsert_object(
        &db.conn,
        &repo::UpsertObjectInput {
            calendar_id: cal.id,
            href: "/home/main/uid-cancel-1.ics",
            etag: Some("\"e1\""),
            ics,
            pending_op: None,
        },
    )
    .expect("upsert");

    let info = load_scheduling_info(&db.conn, cal.id, Some(obj_id))
        .expect("info")
        .expect("some");
    assert_eq!(info.account_id, acc_id);
    assert!(!info.organizer_is_me);
    assert!(info.server_sends);

    // Mismatched organizer must be rejected.
    let bad_inv: i64 = db
        .conn
        .query_row(
            "INSERT INTO invitations (message_id, part_index, uid, method, organizer, ics, state, created_at)
             VALUES (?1, 0, 'uid-cancel-1', 'CANCEL', 'spoof@example.invalid', ?2, 'new', 1000)
             RETURNING id",
            params![msg_id.0.get(), ics],
            |r| r.get(0),
        )
        .expect("bad cancel");
    assert!(remove_cancelled_event(&db.conn, bad_inv, true, 2000).is_err());

    // Matching organizer succeeds and marks CANCEL invitation removed.
    let good_inv: i64 = db
        .conn
        .query_row(
            "INSERT INTO invitations (message_id, part_index, uid, method, organizer, ics, state, created_at)
             VALUES (?1, 1, 'uid-cancel-1', 'CANCEL', 'boss@example.invalid', ?2, 'new', 1000)
             RETURNING id",
            params![msg_id.0.get(), ics],
            |r| r.get(0),
        )
        .expect("good cancel");
    // The mail itself names no sender, so the user has to accept the risk.
    assert!(remove_cancelled_event(&db.conn, good_inv, false, 2000).is_err());
    remove_cancelled_event(&db.conn, good_inv, true, 2000).expect("remove");
    let state: String = db
        .conn
        .query_row(
            "SELECT state FROM invitations WHERE id = ?1",
            [good_inv],
            |r| r.get(0),
        )
        .expect("state");
    assert_eq!(state, "removed");
    let pending_ops = repo::count_account_ops(&db.conn, acc_id).expect("ops");
    assert_eq!(pending_ops, (1, 0));
}
