use super::*;

const EVENT: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:meet-1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:20260110T100000Z\r\nDTEND:20260110T110000Z\r\nSUMMARY:Planning\r\nSEQUENCE:1\r\nORGANIZER:mailto:me@example.invalid\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:guest@example.invalid\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

fn invitation(method: &str, partstat: &str, sequence: u32) -> String {
    EVENT
        .replace("PRODID:", &format!("METHOD:{method}\r\nPRODID:"))
        .replace("NEEDS-ACTION", partstat)
        .replace("SEQUENCE:1", &format!("SEQUENCE:{sequence}"))
}

/// A mail from `sender` to an account that organizes the event above.
fn database(sender: &str) -> Connection {
    let db = ferripost_db::open_in_memory().expect("db");
    db.execute_batch(&format!(
        "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
         VALUES(1,'Work','Me@example.invalid','imap','password','i',993,'s',465,0);
         INSERT INTO folders(id,account_id,path,special_use) VALUES(1,1,'INBOX','\\Inbox');
         INSERT INTO messages(id,account_id,folder_id,uid,thread_key,from_addr)
         VALUES(1,1,1,1,'t','{sender}');
         INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
         VALUES(1,'Cal','https://dav.example.invalid','https://dav.example.invalid/h','me',0);
         INSERT INTO calendars(id,account_id,url,display_name) VALUES(1,1,'https://dav.example.invalid/c/','C');"
    ))
    .expect("fixture");
    repo::upsert_object(
        &db,
        &repo::UpsertObjectInput {
            calendar_id: 1,
            href: "meet-1.ics",
            etag: Some("1"),
            ics: EVENT,
            pending_op: None,
        },
    )
    .expect("event");
    db
}

fn store(db: &Connection, ics: &[&str], verified: bool) {
    let parts: Vec<CalendarPart<'_>> = ics
        .iter()
        .map(|content| CalendarPart {
            method: None,
            content,
        })
        .collect();
    store_invitations(db, 1, &parts, verified, 5).expect("store");
}

/// An invitation to the whole team is not one to this user.
#[test]
fn a_shared_mailbox_is_not_me() {
    let db = database("guest@example.invalid");
    db.execute_batch(
        "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at,login_account_id)
         VALUES(2,'Info','info@example.invalid','imap','password','i',993,'s',465,0,1);",
    )
    .expect("shared");
    let mine = my_addresses(&db).expect("mine");
    assert!(mine.contains("me@example.invalid"));
    assert!(!mine.contains("info@example.invalid"));
}

fn states(db: &Connection) -> Vec<String> {
    let mut stmt = db
        .prepare("SELECT state FROM invitations ORDER BY part_index")
        .expect("states");
    stmt.query_map([], |row| row.get(0))
        .expect("states")
        .collect::<Result<_, _>>()
        .expect("states")
}

fn guest_accepted(db: &Connection) -> bool {
    let event = find_event_by_uid(db, "meet-1")
        .expect("query")
        .expect("event");
    event.ics.contains("PARTSTAT=ACCEPTED")
}

#[test]
fn a_verified_answer_updates_the_event() {
    let db = database("guest@example.invalid");
    store(&db, &[&invitation("REPLY", "ACCEPTED", 1)], true);
    assert_eq!(states(&db), ["reply-applied"]);
    assert!(guest_accepted(&db));
}

#[test]
fn an_unverified_answer_waits_for_the_user() {
    let db = database("guest@example.invalid");
    store(&db, &[&invitation("REPLY", "ACCEPTED", 1)], false);
    assert_eq!(states(&db), ["new"]);
    assert!(!guest_accepted(&db));
}

#[test]
fn answers_from_others_or_about_old_versions_are_ignored() {
    let forged = database("mallory@example.invalid");
    store(&forged, &[&invitation("REPLY", "ACCEPTED", 1)], true);
    assert_eq!(states(&forged), ["reply-ignored"]);
    assert!(!guest_accepted(&forged));

    let outdated = database("guest@example.invalid");
    store(&outdated, &[&invitation("REPLY", "ACCEPTED", 0)], true);
    assert_eq!(states(&outdated), ["reply-ignored"]);
    assert!(!guest_accepted(&outdated));
}

#[test]
fn the_same_invitation_is_stored_once_and_broken_parts_are_skipped() {
    let db = database("boss@example.invalid");
    let request = invitation("REQUEST", "NEEDS-ACTION", 2);
    store(&db, &["BEGIN:VCALENDAR broken", &request, &request], true);
    store(&db, &[&request], true);
    assert_eq!(states(&db), ["new"]);
    let (address, event): (String, Option<i64>) = db
        .query_row(
            "SELECT my_address, cal_object_id FROM invitations",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row");
    assert_eq!(address, "me@example.invalid");
    assert!(event.is_some());
}

#[test]
fn the_user_can_confirm_an_unverified_answer() {
    let db = database("guest@example.invalid");
    store(&db, &[&invitation("REPLY", "ACCEPTED", 1)], false);
    apply_unverified_reply(&db, 1, 6).expect("confirm");
    assert_eq!(states(&db), ["reply-applied"]);
    assert!(guest_accepted(&db));
    // Reading the mail again changes nothing.
    store(&db, &[&invitation("REPLY", "ACCEPTED", 1)], false);
    assert_eq!(states(&db), ["reply-applied"]);
    assert!(apply_unverified_reply(&db, 1, 7).is_err());
}
