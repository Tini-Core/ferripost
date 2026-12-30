//! Who was on a mail with whom.

use super::*;
use crate::open_in_memory;

fn people(json: &[&str]) -> String {
    let list: Vec<_> = json
        .iter()
        .map(|address| serde_json::json!({"name": "Somebody", "address": address}))
        .collect();
    serde_json::Value::from(list).to_string()
}

fn mail(db: &rusqlite::Connection, folder: i64, from: &str, to: &[&str], cc: &[&str]) {
    let id: i64 = db
        .query_row(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,to_json,cc_json,date)
             VALUES((SELECT account_id FROM folders WHERE id = ?1),?1,
                    (SELECT count(*) + 1 FROM messages),'t','Plan',?2,?3,?4,1000)
             RETURNING id",
            rusqlite::params![folder, from, people(to), people(cc)],
            |row| row.get(0),
        )
        .expect("mail");
    refresh_message_search_index(db, id).expect("index");
}

#[test]
fn people_on_one_mail_are_found_in_every_field() {
    let db = open_in_memory().expect("open db");
    let me = "clara@linden.example";
    let account = make_account(&db, me, "Work");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let sent = make_folder(&db, account, "Sent", Some("\\Sent"));
    mail(
        &db,
        inbox,
        "Tom@orchard.example",
        &[me],
        &["Ben@linden.example"],
    );
    mail(
        &db,
        sent,
        me,
        &["ida@linden.example"],
        &["kim@northwind.example"],
    );
    mail(&db, inbox, "print@fieldnotes.example", &[me], &[]);

    let own = [me.to_owned()];
    let together = |address: &str, company: &str| {
        was_on_mail_with(&db, address, company, &own).expect("history")
    };
    assert!(together("tom@orchard.example", "linden.example"));
    assert!(together("kim@northwind.example", "linden.example"));
    assert!(!together("kim@northwind.example", "orchard.example"));
    assert!(
        !together("print@fieldnotes.example", "linden.example"),
        "the user alone does not count"
    );
    assert!(has_mail_with(&db, "kim@northwind.example").expect("history"));
    assert!(has_mail_with(&db, "print@fieldnotes.example").expect("history"));
    for unknown in [
        "im@northwind.example",
        "northwind.example",
        "a\"b@c.example",
    ] {
        assert!(!has_mail_with(&db, unknown).expect("history"), "{unknown}");
    }
    assert_eq!(
        written_addresses(&db).expect("written"),
        ["ida@linden.example"]
    );
}

#[test]
fn a_mail_counts_while_it_waits_but_not_once_it_is_taken_back() {
    let db = open_in_memory().expect("open db");
    let account = make_account(&db, "clara@linden.example", "Work");
    db.execute(
        "INSERT INTO outbox(account_id,payload_json,send_at,state,created_at)
         VALUES(?1,'{\"to\":[\"Ben@linden.example\"],\"cc\":[\"kim@northwind.example\"]}',5,'pending',1)",
        [account],
    )
    .expect("outbox");
    let together =
        || was_on_mail_with(&db, "kim@northwind.example", "linden.example", &[]).expect("history");
    assert!(together());
    db.execute("UPDATE outbox SET state = 'canceled'", [])
        .expect("undo");
    assert!(!together());
}
