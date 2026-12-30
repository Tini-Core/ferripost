//! Moving mail into a folder of the user.

use super::*;
use rusqlite::Connection;

/// Account 1 has the usual mailboxes and the folders `Kunden` (11) and
/// `Projekte` (12), account 2 has an inbox (21) and `Privat` (22).
fn database() -> Connection {
    let db = crate::open_in_memory().expect("db");
    db.execute_batch(
        r"INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
           VALUES(1,'a','a@example.invalid','imap','password','h',993,'h',465,0),
                 (2,'b','b@example.invalid','gmail','password','h',993,'h',465,0);
         INSERT INTO folders(id,account_id,path,special_use,uidvalidity,uidnext,sync_mode) VALUES
           (1,1,'INBOX','\Inbox',7,100,'full'), (2,1,'Archive','\Archive',7,100,'full'),
           (3,1,'Trash','\Trash',7,100,'flags'), (4,1,'Junk','\Junk',7,100,'full'),
           (5,1,'Sent','\Sent',7,100,'full'), (6,1,'Drafts','\Drafts',7,100,'full'),
           (11,1,'Kunden',NULL,NULL,NULL,'off'), (12,1,'Projekte',NULL,NULL,NULL,'off'),
           (21,2,'INBOX','\Inbox',7,100,'full'), (22,2,'Privat',NULL,7,50,'full');",
    )
    .expect("seed");
    db
}

fn add(db: &Connection, account: i64, folder: i64, uid: i64, thread: &str) -> i64 {
    db.execute(
        "INSERT INTO messages(account_id,folder_id,uid,thread_key,date) VALUES(?1,?2,?3,?4,?3)",
        rusqlite::params![account, folder, uid, thread],
    )
    .expect("message");
    db.last_insert_rowid()
}

fn act(db: &Connection, ids: &[i64], action: MailAction) -> usize {
    let tx = db.unchecked_transaction().expect("tx");
    let moved = apply_mail_action(&tx, ids, action).expect("action");
    tx.commit().expect("commit");
    moved
}

fn number(db: &Connection, sql: &str) -> Option<i64> {
    db.query_row(sql, [], |row| row.get(0)).expect("number")
}

fn mode(db: &Connection, id: i64) -> String {
    let sql = "SELECT sync_mode FROM folders WHERE id = ?1";
    db.query_row(sql, [id], |row| row.get(0)).expect("mode")
}

fn payload(db: &Connection) -> serde_json::Value {
    let sql = "SELECT payload_json FROM op_queue ORDER BY id DESC LIMIT 1";
    let text: String = db.query_row(sql, [], |row| row.get(0)).expect("op");
    serde_json::from_str(&text).expect("payload")
}

fn paths(db: &Connection, account: i64) -> Vec<String> {
    let folders = move_targets(db, account).expect("targets");
    let mut paths: Vec<String> = folders.into_iter().map(|folder| folder.path).collect();
    paths.sort();
    paths
}

#[test]
fn mail_moves_into_a_folder_that_is_read_from_then_on() {
    let db = database();
    let ids = [add(&db, 1, 1, 5, "t"), add(&db, 1, 1, 6, "u")];
    assert_eq!(act(&db, &ids, MailAction::MoveTo(11)), 2);
    assert_eq!(
        payload(&db),
        serde_json::json!({"folderId": 1, "uids": [5, 6], "targetFolderId": 11, "uidValidity": 7})
    );
    assert_eq!(number(&db, "SELECT count(*) FROM messages"), Some(0));
    assert_eq!(mode(&db, 11), "full");
    assert_eq!(mode(&db, 12), "off");
    assert!(number(&db, "SELECT filed_at FROM folders WHERE id = 11").is_some());
    assert_eq!(waiting_move_targets(&db, 1).expect("targets"), [11]);
    assert!(waiting_move_targets(&db, 2).expect("targets").is_empty());
}

#[test]
fn mail_stays_where_a_move_makes_no_sense() {
    let db = database();
    let id = add(&db, 1, 1, 5, "t");
    db.execute("UPDATE folders SET gone = 1 WHERE id = 12", [])
        .expect("gone");
    for (folder, why) in [
        (1, "same"),
        (22, "other account"),
        (12, "gone"),
        (99, "none"),
    ] {
        assert_eq!(act(&db, &[id], MailAction::MoveTo(folder)), 0, "{why}");
    }
    assert_eq!(number(&db, "SELECT count(*) FROM messages"), Some(1));
    assert_eq!(number(&db, "SELECT count(*) FROM op_queue"), Some(0));
}

#[test]
fn a_refused_move_brings_the_mail_back() {
    let db = database();
    let id = add(&db, 1, 1, 42, "t");
    act(&db, &[id], MailAction::MoveTo(11));
    let op = number(&db, "SELECT id FROM op_queue").expect("op");
    dead_letter_op(&db, op, DeadReason::NoTarget, "gone").expect("dead");
    let next = number(&db, "SELECT uidnext FROM folders WHERE id = 1");
    assert_eq!(next, Some(42), "the inbox is read again from that mail on");
}

#[test]
fn a_label_of_gmail_is_read_again_as_a_whole() {
    let db = database();
    let id = add(&db, 2, 21, 5, "t");
    act(&db, &[id], MailAction::MoveTo(22));
    assert_eq!(payload(&db)["targetFolderId"], 22);
    let next = number(&db, "SELECT uidnext FROM folders WHERE id = 22");
    assert_eq!(next, None);
}

#[test]
fn folders_with_an_action_of_their_own_are_not_offered() {
    let db = database();
    assert_eq!(paths(&db, 1), ["Archive", "INBOX", "Kunden", "Projekte"]);
    choose_own_folders(&db, 1, &["INBOX", "Archive", "Kunden"]).expect("choose");
    assert_eq!(paths(&db, 1), ["Archive", "INBOX", "Kunden"]);
    assert_eq!(paths(&db, 2), ["INBOX", "Privat"], "another account");
}

#[test]
fn own_folders_are_read_when_they_are_shown_or_used() {
    let db = database();
    let all = [
        "INBOX", "Archive", "Trash", "Junk", "Sent", "Drafts", "Kunden", "Projekte",
    ];
    let choose = |listed: &[&str]| choose_own_folders(&db, 1, listed).expect("choose");
    choose(&all);
    assert_eq!((mode(&db, 11), mode(&db, 12)), ("off".into(), "off".into()));

    let id = add(&db, 1, 1, 5, "t");
    act(&db, &[id], MailAction::MoveTo(11));
    choose(&all);
    assert_eq!(
        (mode(&db, 11), mode(&db, 12)),
        ("full".into(), "off".into())
    );

    set_setting(&db, "mail.showFolders", "1").expect("setting");
    choose(&all);
    assert_eq!(mode(&db, 12), "full");
    db.execute("UPDATE folders SET uidnext = 3 WHERE id = 12", [])
        .expect("read once");
    set_setting(&db, "mail.showFolders", "0").expect("setting");
    choose(&all);
    assert_eq!(mode(&db, 12), "full", "its mails would grow stale");

    add(&db, 1, 12, 2, "old");
    choose(&all[..7]);
    assert_eq!(mode(&db, 12), "off", "deleted on the server");
    assert_eq!(
        number(&db, "SELECT count(*) FROM messages"),
        Some(1),
        "kept"
    );
    choose(&all);
    assert_eq!(mode(&db, 12), "full", "it is back");
    // A server that lists nothing has a problem, not no folders.
    choose(&[]);
    assert_eq!(paths(&db, 1).len(), 4);
    assert_eq!(mode(&db, 1), "full");
}

#[test]
fn only_the_mail_on_screen_moves() {
    let db = database();
    let new = add(&db, 1, 1, 5, "t");
    let filed = add(&db, 1, 12, 4, "t");
    let archived = add(&db, 1, 2, 3, "t");
    let sent = add(&db, 1, 5, 2, "t");
    add(&db, 1, 3, 1, "t");
    let picked = |mailbox: Mailbox, folder: Option<i64>| {
        let query = ThreadListQuery {
            mailbox,
            folder_id: folder,
            ..Default::default()
        };
        messages_to_move(&db, &query, &["t".to_owned()]).expect("mails")
    };
    assert_eq!(picked(Mailbox::Inbox, None), [new]);
    assert_eq!(picked(Mailbox::Inbox, Some(2)), [archived]);
    assert_eq!(picked(Mailbox::Sent, None), [sent]);
    assert_eq!(picked(Mailbox::Inbox, Some(12)), [filed]);
    // Opened from the search: the inbox counts first, then what others wrote.
    assert_eq!(picked(Mailbox::Spam, None), [new]);
    db.execute("DELETE FROM messages WHERE id = ?1", [new])
        .expect("delete");
    assert_eq!(picked(Mailbox::Inbox, None), [filed, archived]);
}

#[test]
fn threads_know_their_accounts() {
    let db = database();
    add(&db, 1, 1, 1, "t");
    add(&db, 1, 1, 2, "u");
    add(&db, 2, 21, 1, "v");
    let of = |keys: &[&str]| {
        let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        accounts_of_threads(&db, &keys).expect("accounts").len()
    };
    assert_eq!((of(&["t", "u"]), of(&["t", "v"]), of(&["x"])), (1, 2, 0));
}
