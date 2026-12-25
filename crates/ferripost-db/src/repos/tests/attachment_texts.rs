//! Which mails wait for their files to be read, and what the index keeps.

use super::*;
use crate::open_in_memory;
use rusqlite::Connection;

fn file(part_id: &str, filename: &str) -> AttachmentMeta {
    AttachmentMeta {
        part_id: part_id.to_owned(),
        filename: Some(filename.to_owned()),
        mime_type: Some("application/octet-stream".to_owned()),
        size: Some(5),
        content_id: None,
    }
}

fn mail_with(db: &Connection, account: i64, folder: i64, uid: i64, files: &[&str]) -> i64 {
    let thread = format!("thread-{uid}");
    let id = insert_envelope(
        db,
        account,
        folder,
        &make_envelope(uid, &thread, "Hello", now()),
    );
    let attachments = files.iter().map(|name| file(name, name)).collect();
    let body = BodyInput {
        text_plain: Some("the body".to_owned()),
        attachments,
        ..Default::default()
    };
    store_body(db, id, &body).expect("body");
    id
}

fn store(db: &mut Connection, id: i64, text: &str) {
    let files = readable_files(db, id).expect("files");
    let texts: Vec<_> = files
        .iter()
        .map(|file| (file.id, text.to_owned()))
        .collect();
    let tx = db.transaction().expect("tx");
    store_attachment_texts(&tx, id, &texts).expect("store");
    tx.commit().expect("commit");
}

fn matches(db: &Connection, text: &str) -> Vec<i64> {
    db.prepare("SELECT rowid FROM attachment_words WHERE attachment_words MATCH ?1")
        .expect("prepare")
        .query_map([text], |row| row.get(0))
        .expect("query")
        .collect::<rusqlite::Result<_>>()
        .expect("rows")
}

#[test]
fn mail_with_readable_files_waits_newest_first_and_junk_does_not() {
    let db = open_in_memory().expect("db");
    let account = make_account(&db, "a@example.invalid", "A");
    let other = make_account(&db, "b@example.invalid", "B");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let junk = make_folder(&db, account, "Spam", Some("\\Junk"));
    let theirs = make_folder(&db, other, "INBOX", Some("\\Inbox"));
    let first = mail_with(&db, account, inbox, 1, &["a.pdf"]);
    mail_with(&db, account, inbox, 2, &["photo.jpg"]);
    let spam = mail_with(&db, account, junk, 3, &["b.pdf"]);
    let last = mail_with(&db, other, theirs, 4, &["c.docx", "photo.jpg"]);

    assert_eq!(count_queued_mail(&db).expect("count"), 2);
    assert!(!is_queued(&db, spam).expect("queued"));
    let next = |before, without: &[i64]| {
        next_queued_mail(&db, before, without)
            .expect("next")
            .map(|mail| mail.message_id)
    };
    assert_eq!(next(i64::MAX, &[]), Some(last));
    assert_eq!(next(last, &[]), Some(first));
    assert_eq!(next(i64::MAX, &[other]), Some(first));
    assert_eq!(next(first, &[]), None);
}

#[test]
fn the_text_of_a_file_lives_as_long_as_the_file() {
    let mut db = open_in_memory().expect("db");
    let account = make_account(&db, "a@example.invalid", "A");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let id = mail_with(&db, account, inbox, 1, &["a.pdf"]);
    store(&mut db, id, "Stra\u{df}e 4711");
    assert!(!is_queued(&db, id).expect("queued"));
    assert_eq!(matches(&db, "strasse AND body"), [id]);

    // A new subject reaches the index of the files too.
    db.execute("UPDATE messages SET subject = 'Garden' WHERE id = ?1", [id])
        .expect("subject");
    refresh_message_search_index(&db, id).expect("refresh");
    assert_eq!(matches(&db, "garden AND 4711"), [id]);

    // The mail is stored again: its files are new and must be read again.
    let body = BodyInput {
        attachments: vec![file("1", "b.pdf")],
        ..Default::default()
    };
    store_body(&db, id, &body).expect("body");
    assert!(matches(&db, "4711").is_empty());
    assert!(is_queued(&db, id).expect("queued"));

    store(&mut db, id, "0815");
    assert_eq!(matches(&db, "0815"), [id]);
    let tx = db.transaction().expect("tx");
    delete_messages_by_ids(&tx, &[id]).expect("delete");
    tx.commit().expect("commit");
    assert!(matches(&db, "0815").is_empty());
    let texts: i64 = db
        .query_row("SELECT count(*) FROM attachment_texts", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert_eq!(texts, 0);
}

#[test]
fn an_answer_for_a_mail_that_no_longer_waits_changes_nothing() {
    let mut db = open_in_memory().expect("db");
    let account = make_account(&db, "a@example.invalid", "A");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let id = mail_with(&db, account, inbox, 1, &["a.pdf"]);
    store(&mut db, id, "first");
    store(&mut db, id, "second");
    assert_eq!(matches(&db, "first"), [id]);
    assert!(matches(&db, "second").is_empty());
}

#[test]
fn mail_that_cannot_be_fetched_is_given_up_after_a_while() {
    let mut db = open_in_memory().expect("db");
    let account = make_account(&db, "a@example.invalid", "A");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let id = mail_with(&db, account, inbox, 1, &["a.pdf"]);
    for attempt in 1..=5 {
        assert!(is_queued(&db, id).expect("queued"), "attempt {attempt}");
        let tx = db.transaction().expect("tx");
        record_attachment_attempt(&tx, id).expect("attempt");
        tx.commit().expect("commit");
    }
    assert!(!is_queued(&db, id).expect("queued"));
}
