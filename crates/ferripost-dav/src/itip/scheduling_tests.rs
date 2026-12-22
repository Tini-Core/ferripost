use std::cell::RefCell;

use ferripost_core::AppError;
use ferripost_test_harness::TestDb;

use super::super::{
    authorize_mutation, create_event, delete_event, list_delivery, remind_guests,
    resend_invitation, send_as_information, set_attendee_partstat, update_event,
};
use super::*;
use crate::calendar::edit::{EventTimePatch, PatchAttendee, UpdateArgs};

const NOW: i64 = 1_760_000_000_000;

#[derive(Default)]
struct Outbox(RefCell<Vec<ItipMail>>);

impl ItipOutbox for Outbox {
    fn queue(&self, _tx: &Connection, mail: &ItipMail) -> Result<i64, AppError> {
        let mut mails = self.0.borrow_mut();
        mails.push(mail.clone());
        Ok(mails.len() as i64)
    }
}

struct World {
    db: TestDb,
    calendar: i64,
    account: i64,
    outbox: Outbox,
}

fn world(server_sends: bool) -> World {
    let db = TestDb::open_in_memory().expect("db");
    let mail = db.seed_account("me@example.org").expect("mail account");
    db.conn
        .execute(
            "INSERT INTO settings (key, value) VALUES ('ui.language', 'en')
             ON CONFLICT(key) DO UPDATE SET value = 'en'",
            [],
        )
        .expect("language");
    let account: i64 = db
        .conn
        .query_row(
            "INSERT INTO cal_accounts (name, server_url, home_url, username, user_addresses,
               auto_schedule, mail_account_id, created_at)
             VALUES ('Work', 'https://cal.example.org', 'https://cal.example.org/h/', 'me',
               '[]', ?1, ?2, 0) RETURNING id",
            params![server_sends, mail.0.get()],
            |row| row.get(0),
        )
        .expect("calendar account");
    let calendar = db
        .conn
        .query_row(
            "INSERT INTO calendars (account_id, url, display_name, components, visible)
             VALUES (?1, 'https://cal.example.org/h/main/', 'Main', 'VEVENT', 1) RETURNING id",
            [account],
            |row| row.get(0),
        )
        .expect("calendar");
    World {
        db,
        calendar,
        account,
        outbox: Outbox::default(),
    }
}

fn guests(list: &[&str]) -> Option<Vec<PatchAttendee>> {
    Some(
        list.iter()
            .map(|name| PatchAttendee {
                email: format!("{name}@example.org"),
                name: None,
                role: "REQ-PARTICIPANT".into(),
            })
            .collect(),
    )
}

fn at(day: &str, hour: u8) -> Option<EventTimePatch> {
    Some(EventTimePatch {
        all_day: false,
        start: format!("{day}T{hour:02}:00:00"),
        end: format!("{day}T{:02}:00:00", hour + 1),
        tzid: Some("Europe/Berlin".into()),
    })
}

fn quiet() -> SchedulingOptions {
    SchedulingOptions {
        notify: Some(false),
        message: None,
    }
}

impl World {
    fn create(&self, uid: &str, list: &[&str], rrule: Option<&str>) -> i64 {
        let patch = EventPatch {
            summary: Some("Plan".into()),
            time: at("2026-01-05", 10),
            attendees: guests(list),
            rrule: rrule.map(|rule| Some(rule.to_owned())),
            ..EventPatch::default()
        };
        let options = SchedulingOptions::default();
        create_event(&self.db.conn, self.calendar, uid, patch, &options, NOW).expect("create")
    }

    fn update(
        &self,
        id: i64,
        scope: EditScope,
        rid: Option<&str>,
        patch: EventPatch,
        options: &SchedulingOptions,
    ) {
        let args = UpdateArgs {
            scope,
            recurrence_id: rid.map(str::to_owned),
            patch,
        };
        update_event(&self.db.conn, id, args, "split", options, NOW).expect("update");
    }

    /// The calendar server took every change.
    fn uploaded(&self) {
        self.db
            .conn
            .execute_batch("DELETE FROM cal_pending_ops; UPDATE cal_objects SET pending_op = NULL;")
            .expect("upload");
    }

    fn flush(&self) -> Vec<ItipMail> {
        flush_itip_queue(&self.db.conn, self.account, &self.outbox, NOW).expect("flush");
        self.outbox.0.take()
    }

    fn sent_after_upload(&self) -> Vec<ItipMail> {
        self.uploaded();
        self.flush()
    }

    fn ics(&self, id: i64) -> String {
        repo::get_object(&self.db.conn, id)
            .expect("read")
            .expect("event")
            .ics
    }
}

fn to(mail: &ItipMail) -> Vec<&str> {
    mail.to
        .iter()
        .map(|a| a.trim_end_matches("@example.org"))
        .collect()
}

#[test]
fn an_invitation_waits_for_the_upload() {
    let w = world(false);
    let id = w.create("a", &["jo", "kim"], None);
    assert!(w.flush().is_empty(), "the server does not have it yet");
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert_eq!(to(&mails[0]), ["jo", "kim"]);
    assert_eq!(mails[0].method, ItipMethod::Request);
    assert_eq!(mails[0].content.subject, "Invitation: Plan");
    assert!(mails[0].ics.contains("METHOD:REQUEST"));
    assert!(w.ics(id).contains("ORGANIZER:mailto:me@example.org"));
    let delivery = list_delivery(&w.db.conn, "a").expect("delivery");
    assert_eq!(delivery.len(), 2);
    assert!(w.flush().is_empty(), "a mail goes out once");
}

#[test]
fn a_scheduling_server_sends_on_its_own() {
    let w = world(true);
    let id = w.create("a", &["jo"], None);
    let patch = EventPatch {
        time: at("2026-01-06", 10),
        ..EventPatch::default()
    };
    w.update(
        id,
        EditScope::All,
        None,
        patch,
        &SchedulingOptions::default(),
    );
    assert!(w.sent_after_upload().is_empty());
    assert!(w.ics(id).contains("SEQUENCE:1"));
}

#[test]
fn a_change_the_server_refused_is_not_announced() {
    let w = world(false);
    w.create("a", &["jo"], None);
    w.db.conn
        .execute("UPDATE cal_pending_ops SET status = 'dead'", [])
        .expect("dead");
    assert!(w.flush().is_empty());
    w.db.conn
        .execute("DELETE FROM cal_pending_ops", [])
        .expect("discard");
    assert!(w.flush().is_empty(), "the mail is gone as well");
}

#[test]
fn a_new_time_tells_everyone_and_asks_again() {
    let w = world(false);
    let id = w.create("a", &["jo", "kim"], None);
    w.sent_after_upload();
    let patch = EventPatch {
        time: at("2026-01-06", 10),
        attendees: guests(&["jo", "lee"]),
        ..EventPatch::default()
    };
    w.update(
        id,
        EditScope::All,
        None,
        patch,
        &SchedulingOptions::default(),
    );
    let mails = w.sent_after_upload();
    let find = |name: &str| {
        mails
            .iter()
            .find(|mail| to(mail) == [name])
            .expect("a mail for this guest")
    };
    assert_eq!(mails.len(), 3);
    assert_eq!(find("lee").content.subject, "Invitation: Plan");
    let update = &find("jo").content;
    assert_eq!(update.subject, "Updated invitation: Plan");
    assert!(update.text.contains("Time changed. Please answer again."));
    assert!(
        update
            .text
            .contains("Before: Monday 5 January 2026, 10:00 – 11:00 CET")
    );
    let cancel = find("kim");
    assert_eq!(cancel.method, ItipMethod::Cancel);
    assert!(!cancel.ics.contains("jo@example.org"));
}

#[test]
fn a_new_title_is_sent_only_when_wanted() {
    let w = world(false);
    let id = w.create("a", &["jo"], None);
    w.sent_after_upload();
    let title = |text: &str| EventPatch {
        summary: Some(text.into()),
        ..EventPatch::default()
    };
    let all = EditScope::All;
    w.update(id, all, None, title("B"), &SchedulingOptions::default());
    assert!(w.sent_after_upload().is_empty(), "the editor asks first");
    let options = SchedulingOptions {
        notify: Some(true),
        message: Some(" New name ".into()),
    };
    w.update(id, all, None, title("C"), &options);
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert!(mails[0].content.text.contains("Your answer still stands."));
    assert!(mails[0].content.text.contains("New name"));
    assert!(mails[0].ics.contains("COMMENT:New name"));
}

#[test]
fn edits_before_the_mail_is_out_merge_into_it() {
    let w = world(false);
    let id = w.create("a", &["jo"], None);
    let title = EventPatch {
        summary: Some("Renamed".into()),
        ..EventPatch::default()
    };
    w.update(id, EditScope::All, None, title.clone(), &quiet());
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].content.subject, "Invitation: Renamed");

    // Two updates in a row: one mail that names both changes.
    let time = |day| EventPatch {
        time: at(day, 10),
        ..EventPatch::default()
    };
    let options = SchedulingOptions::default();
    w.update(id, EditScope::All, None, time("2026-01-06"), &options);
    w.update(id, EditScope::All, None, time("2026-01-07"), &options);
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    let text = &mails[0].content.text;
    assert!(text.contains("When: Wednesday 7 January 2026"));
    assert!(text.contains("Before: Monday 5 January 2026"));
}

#[test]
fn splitting_a_series_keeps_and_announces_the_later_part() {
    let w = world(false);
    let id = w.create("a", &["jo"], Some("FREQ=WEEKLY"));
    w.sent_after_upload();
    let patch = EventPatch {
        time: at("2026-01-19", 14),
        ..EventPatch::default()
    };
    let rid = "20260119T090000Z";
    let options = SchedulingOptions::default();
    w.update(id, EditScope::Following, Some(rid), patch, &options);
    let later: String =
        w.db.conn
            .query_row("SELECT ics FROM cal_objects WHERE uid = 'split'", [], |r| {
                r.get(0)
            })
            .expect("the later part is an event of its own");
    assert!(later.contains("T140000"));
    let mails = w.sent_after_upload();
    let uids: Vec<&str> = mails.iter().map(|mail| mail.uid.as_str()).collect();
    assert_eq!(uids, ["a", "split"]);
}

#[test]
fn deleting_one_meeting_cancels_only_that_one() {
    let w = world(false);
    let id = w.create("a", &["jo"], Some("FREQ=WEEKLY"));
    w.sent_after_upload();
    let rid = Some("20260119T090000Z");
    let options = SchedulingOptions {
        notify: None,
        message: Some("Sorry".into()),
    };
    delete_event(&w.db.conn, id, EditScope::This, rid, &options, NOW).expect("delete");
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert!(mails[0].ics.contains("RECURRENCE-ID:20260119T090000Z"));
    let text = &mails[0].content.text;
    assert!(text.contains("Monday 19 January 2026, 10:00"));
    assert!(!text.contains("Repeats:"));
}

#[test]
fn deleting_an_event_nobody_heard_of_sends_nothing() {
    let w = world(false);
    let id = w.create("a", &["jo"], None);
    let options = SchedulingOptions::default();
    delete_event(&w.db.conn, id, EditScope::All, None, &options, NOW).expect("delete");
    assert!(w.sent_after_upload().is_empty());

    let id = w.create("b", &["jo"], None);
    w.sent_after_upload();
    delete_event(&w.db.conn, id, EditScope::All, None, &options, NOW).expect("delete");
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].content.subject, "Canceled event: Plan");
}

#[test]
fn a_deleted_meeting_is_not_in_the_waiting_invitation() {
    let w = world(false);
    let id = w.create("a", &["jo"], Some("FREQ=WEEKLY"));
    let rid = Some("20260119T090000Z");
    delete_event(&w.db.conn, id, EditScope::This, rid, &quiet(), NOW).expect("delete");
    let mails = w.sent_after_upload();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].method, ItipMethod::Request);
    assert!(mails[0].ics.contains("EXDATE"));
}

#[test]
fn reminders_go_only_to_guests_without_an_answer() {
    let w = world(false);
    let id = w.create("a", &["jo", "kim"], None);
    let everyone = ["jo@example.org".to_owned(), "kim@example.org".to_owned()];
    let conn = &w.db.conn;
    let remind = |message| remind_guests(conn, &w.outbox, id, &everyone, message, NOW);
    assert!(matches!(
        remind(None),
        Err(SchedulingError::App(AppError::User(_)))
    ));
    w.sent_after_upload();
    let proof = authorize_mutation(true, false).expect("verified");
    let kim = HashSet::from(["kim@example.org".to_owned()]);
    let answered = set_attendee_partstat(&w.ics(id), &kim, "ACCEPTED", None, &proof).ics;
    conn.execute(
        "UPDATE cal_objects SET ics = ?1 WHERE id = ?2",
        params![answered, id],
    )
    .expect("answer");
    assert_eq!(remind(Some("Please")).expect("remind"), ["jo@example.org"]);
    let mails = w.outbox.0.take();
    assert_eq!(mails[0].content.subject, "Reminder: Plan");
    let delivery = list_delivery(conn, "a").expect("delivery");
    assert_eq!(delivery[0].reminded_at, Some(NOW));
    assert_eq!(delivery[1].reminded_at, None);

    resend_invitation(conn, &w.outbox, id, "Kim@example.org", NOW).expect("again");
    assert!(resend_invitation(conn, &w.outbox, id, "x@example.org", NOW).is_err());
}

#[test]
fn information_names_no_guests_and_checks_addresses() {
    let w = world(true);
    let id = w.create("a", &["jo"], None);
    let conn = &w.db.conn;
    let send = |to: &str| send_as_information(conn, &w.outbox, id, &[to.to_owned()], None, NOW);
    for bad in [
        "",
        "nobody",
        "a@b",
        "a b@example.org",
        "a@example.org,b@example.org",
    ] {
        assert!(send(bad).is_err(), "{bad:?}");
    }
    send("Boss@example.org").expect("send");
    let mail = &w.outbox.0.borrow()[0];
    assert_eq!(mail.to, ["boss@example.org"]);
    assert!(!mail.ics.contains("jo@") && !mail.content.html.contains("jo@"));
}
