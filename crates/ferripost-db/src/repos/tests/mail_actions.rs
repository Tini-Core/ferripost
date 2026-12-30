use super::*;
use rusqlite::{Connection, params};

struct Mailbox {
    db: Connection,
    account: i64,
    inbox: i64,
    sent: i64,
}

fn mailbox(provider: &str) -> Mailbox {
    let db = crate::open_in_memory().expect("db");
    let account = make_account(&db, "me@example.invalid", "Work");
    db.execute(
        "UPDATE accounts SET provider = ?1 WHERE id = ?2",
        params![provider, account],
    )
    .expect("provider");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let sent = make_folder(&db, account, "Sent", Some("\\Sent"));
    db.execute("UPDATE folders SET uidvalidity = 7, uidnext = 100", [])
        .expect("uidvalidity");
    Mailbox {
        db,
        account,
        inbox,
        sent,
    }
}

impl Mailbox {
    fn add(&self, folder: i64, uid: i64, from: (&str, &str), to: &str, date: i64) -> i64 {
        self.db
            .execute(
                "INSERT INTO messages(account_id, folder_id, uid, thread_key, from_name, from_addr,
                                      to_json, date)
                 VALUES(?1, ?2, ?3, 't', ?4, ?5, ?6, ?7)",
                params![self.account, folder, uid, from.0, from.1, to, date],
            )
            .expect("message");
        self.db.last_insert_rowid()
    }

    fn act(&self, ids: &[i64], action: MailAction) -> usize {
        let tx = self.db.unchecked_transaction().expect("tx");
        let applied = apply_mail_action(&tx, ids, action).expect("action");
        tx.commit().expect("commit");
        applied
    }

    fn ops(&self) -> Vec<(String, serde_json::Value)> {
        let mut stmt = self
            .db
            .prepare("SELECT kind, payload_json FROM op_queue ORDER BY id")
            .expect("ops");
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                serde_json::from_str(&row.get::<_, String>(1)?).expect("payload"),
            ))
        })
        .expect("ops")
        .collect::<Result<_, _>>()
        .expect("ops")
    }

    fn count(&self) -> i64 {
        self.db
            .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
            .expect("count")
    }

    /// `(sent, received, name)` of a contact.
    fn contact(&self, addr: &str) -> Option<(i64, i64, Option<String>)> {
        use rusqlite::OptionalExtension;
        self.db
            .query_row(
                "SELECT sent_count, received_count, display_name FROM contact_stats WHERE addr = ?1",
                [addr],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .expect("contact")
    }
}

const ANN: (&str, &str) = ("Ann", "Ann@example.invalid");

#[test]
fn archive_removes_the_mail_at_once_and_queues_the_move() {
    let mail = mailbox("imap");
    let first = mail.add(mail.inbox, 5, ANN, "[]", 1);
    let second = mail.add(mail.inbox, 6, ANN, "[]", 2);
    assert_eq!(mail.act(&[first, second], MailAction::Archive), 2);
    assert_eq!(mail.count(), 0);
    assert_eq!(
        mail.ops(),
        [(
            "move".to_owned(),
            serde_json::json!({"folderId": mail.inbox, "uids": [5, 6],
                "targetSpecialUse": "\\Archive", "uidValidity": 7})
        )]
    );
}

#[test]
fn gmail_archives_by_removing_the_label_but_deletes_to_trash() {
    let mail = mailbox("gmail");
    let first = mail.add(mail.inbox, 5, ANN, "[]", 1);
    let second = mail.add(mail.inbox, 6, ANN, "[]", 2);
    mail.act(&[first], MailAction::Archive);
    mail.act(&[second], MailAction::Delete);
    let ops = mail.ops();
    assert_eq!(ops[0].0, "delete");
    assert_eq!(ops[1].0, "move");
    assert_eq!(ops[1].1["targetSpecialUse"], "\\Trash");
}

#[test]
fn a_thread_across_folders_gets_one_op_per_folder() {
    let mail = mailbox("imap");
    let received = mail.add(mail.inbox, 5, ANN, "[]", 1);
    let sent = mail.add(mail.sent, 9, ("Me", "me@example.invalid"), "[]", 2);
    mail.act(&[received, sent], MailAction::MarkRead);
    let ops = mail.ops();
    assert_eq!(ops.len(), 2);
    assert!(ops.iter().all(|(_, op)| op["add"][0] == "\\Seen"));
    let unread: i64 = mail
        .db
        .query_row("SELECT count(*) FROM messages WHERE seen = 0", [], |row| {
            row.get(0)
        })
        .expect("unread");
    assert_eq!(unread, 0);
}

#[test]
fn mail_already_in_the_target_stays() {
    let mail = mailbox("imap");
    let id = mail.add(mail.inbox, 5, ANN, "[]", 1);
    assert_eq!(mail.act(&[id], MailAction::NotSpam), 0);
    assert_eq!(mail.count(), 1);
    assert!(mail.ops().is_empty());
}

#[test]
fn a_move_that_never_succeeds_brings_the_mail_back() {
    let mail = mailbox("imap");
    let id = mail.add(mail.inbox, 42, ANN, "[]", 1);
    mail.act(&[id], MailAction::Archive);
    let op: i64 = mail
        .db
        .query_row("SELECT id FROM op_queue", [], |row| row.get(0))
        .expect("op");
    dead_letter_op(&mail.db, op, DeadReason::NoTarget, "gone").expect("dead");
    let next = |folder: i64| -> i64 {
        mail.db
            .query_row("SELECT uidnext FROM folders WHERE id = ?1", [folder], |r| {
                r.get(0)
            })
            .expect("uidnext")
    };
    assert_eq!(next(mail.inbox), 42);
    assert_eq!(next(mail.sent), 100);
}

#[test]
fn contacts_follow_the_mail() {
    let mail = mailbox("imap");
    let to = r#"[{"name":"Bob","address":"BOB@example.invalid"}]"#;
    let first = mail.add(mail.inbox, 1, ANN, "[]", 10);
    mail.add(mail.inbox, 2, ("Ann B.", ANN.1), "[]", 20);
    mail.add(mail.sent, 3, ("Me", "me@example.invalid"), to, 30);
    assert_eq!(
        mail.contact("ann@example.invalid"),
        Some((0, 2, Some("Ann B.".to_owned())))
    );
    assert_eq!(
        mail.contact("bob@example.invalid"),
        Some((1, 0, Some("Bob".to_owned())))
    );
    mail.act(&[first], MailAction::Archive);
    assert_eq!(
        mail.contact("ann@example.invalid").map(|c| c.1),
        Some(1),
        "archived mail no longer counts as received"
    );
    mail.db
        .execute("DELETE FROM folders WHERE id = ?1", [mail.sent])
        .expect("folder");
    assert_eq!(mail.contact("bob@example.invalid"), None);
}

#[test]
fn own_replies_stay_in_sent_when_a_thread_is_archived() {
    let mail = mailbox("imap");
    let received = mail.add(mail.inbox, 1, ("Ann", "ann@example.invalid"), "[]", 1);
    let reply = mail.add(mail.sent, 2, ("Me", "me@example.invalid"), "[]", 2);
    for (action, left) in [(MailAction::Archive, 1), (MailAction::Spam, 1)] {
        mail.act(&[received, reply], action);
        assert_eq!(mail.count(), left, "{action:?}");
    }
    assert_eq!(mail.ops().len(), 1);
    // Deleting the thread takes everything.
    mail.act(&[reply], MailAction::Delete);
    assert_eq!(mail.count(), 0);
}

#[test]
fn a_large_group_is_split_into_operations_a_server_accepts() {
    let mail = mailbox("imap");
    let ids: Vec<i64> = (1..=1201)
        .map(|uid| mail.add(mail.inbox, uid * 2, ANN, "[]", uid))
        .collect();
    assert_eq!(mail.act(&ids, MailAction::Delete), 1201);
    assert_eq!(mail.count(), 0);
    let mut named: Vec<i64> = Vec::new();
    for (kind, op) in mail.ops() {
        assert_eq!(kind, "move");
        assert_eq!(op["targetSpecialUse"], "\\Trash");
        let uids: Vec<i64> = serde_json::from_value(op["uids"].clone()).expect("uids");
        assert!(uids.len() <= 500);
        named.extend(uids);
    }
    assert_eq!(named, (1..=1201).map(|uid| uid * 2).collect::<Vec<_>>());
}

#[test]
fn deleting_mail_does_not_rewrite_the_search_index() {
    let db = crate::open_in_memory().expect("database");
    for table in crate::repos::messages::FULL_TEXT_TABLES {
        let share: i64 = db
            .query_row(
                &format!("SELECT v FROM {table}_config WHERE k = 'deletemerge'"),
                [],
                |row| row.get(0),
            )
            .expect("setting");
        assert_eq!(share, 0, "{table}");
    }
}
