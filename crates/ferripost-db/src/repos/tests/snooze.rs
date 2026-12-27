//! Snoozed mail: hidden until its time, and never lost on the way.

use super::*;
use crate::{DbHandle, DbKey, open_in_memory};
use rusqlite::Connection;

const HOUR: i64 = 3_600_000;

struct Inbox {
    account: i64,
    folder: i64,
    /// Ids of the mails in the threads "old", "mid" and "new".
    ids: [i64; 3],
}

fn seed(db: &Connection) -> Inbox {
    let account = make_account(db, "alice@example.com", "Personal");
    let folder = make_folder(db, account, "INBOX", Some("\\Inbox"));
    let ids = [("old", 30), ("mid", 20), ("new", 10)].map(|(key, hours)| {
        let mut mail = make_envelope(100 - hours, key, key, now() - hours * HOUR);
        mail.message_id = Some(format!("<{key}@example.com>"));
        insert_envelope(db, account, folder, &mail)
    });
    Inbox {
        account,
        folder,
        ids,
    }
}

fn keys(db: &Connection, mailbox: Mailbox) -> Vec<String> {
    let query = ThreadListQuery {
        mailbox,
        ..Default::default()
    };
    let rows = list_threads(db, &query).expect("list");
    rows.into_iter().map(|row| row.thread_key).collect()
}

fn snooze(db: &Connection, ids: &[i64], wake_at: i64) -> Vec<SnoozeBefore> {
    let tx = db.unchecked_transaction().expect("begin");
    let before = snooze_messages(&tx, ids, wake_at).expect("snooze");
    tx.commit().expect("commit");
    before
}

fn returned(db: &Connection) -> Vec<String> {
    let tx = db.unchecked_transaction().expect("begin");
    let threads = take_returned_threads(&tx, now()).expect("take");
    tx.commit().expect("commit");
    threads
        .into_iter()
        .map(|thread| thread.thread_key)
        .collect()
}

#[test]
fn a_snoozed_mail_leaves_the_inbox_and_its_counts() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    save_ai_annotation(
        &db,
        &AiAnnotationInput {
            priority: 5,
            ..annotation_input(inbox.ids[1], "work")
        },
    )
    .expect("annotate");
    assert_eq!(sidebar_counts(&db).expect("counts").needs_you, 1);

    let wake_at = now() + HOUR;
    assert_eq!(snooze(&db, &[inbox.ids[1]], wake_at).len(), 1);

    assert_eq!(keys(&db, Mailbox::Inbox), ["new", "old"]);
    assert_eq!(keys(&db, Mailbox::Snoozed), ["mid"]);
    let counts = get_mailbox_counts(&db, Some(inbox.account)).expect("counts");
    assert_eq!((counts.inbox, counts.snoozed), (2, 1));
    let sidebar = sidebar_counts(&db).expect("counts");
    assert_eq!((sidebar.inbox, sidebar.needs_you), (2, 0));
    assert_eq!(
        (sidebar.folders[0].threads, sidebar.folders[0].unread),
        (2, 2)
    );

    let query = ThreadListQuery {
        mailbox: Mailbox::Snoozed,
        ..Default::default()
    };
    let row = list_threads(&db, &query).expect("list").remove(0);
    assert_eq!(row.wake_at, Some(wake_at));
    // The folder view of the inbox hides it as well.
    let query = ThreadListQuery {
        folder_id: Some(inbox.folder),
        ..Default::default()
    };
    assert_eq!(list_threads(&db, &query).expect("list").len(), 2);
}

#[test]
fn a_mail_whose_time_has_come_is_at_the_top_without_any_other_step() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    snooze(&db, &[inbox.ids[0]], now() - 1);

    assert_eq!(keys(&db, Mailbox::Inbox), ["old", "new", "mid"]);
    assert!(keys(&db, Mailbox::Snoozed).is_empty());
    // It sorts by its return, so a mail that arrived later stands above it.
    let later = make_envelope(200, "later", "later", now() + 1);
    insert_envelope(&db, inbox.account, inbox.folder, &later);
    assert_eq!(keys(&db, Mailbox::Inbox), ["later", "old", "new", "mid"]);

    assert!(has_returned_threads(&db, now()).expect("check"));
    assert_eq!(returned(&db), ["old"]);
    assert!(returned(&db).is_empty(), "announced once");
    assert!(!has_returned_threads(&db, now()).expect("check"));
}

#[test]
fn a_new_mail_brings_its_conversation_back_and_ends_the_snooze() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    snooze(&db, &[inbox.ids[0]], now() + HOUR);
    let reply = make_envelope(200, "old", "Re: old", now());
    insert_envelope(&db, inbox.account, inbox.folder, &reply);

    assert_eq!(keys(&db, Mailbox::Inbox), ["old", "new", "mid"]);
    assert!(keys(&db, Mailbox::Snoozed).is_empty());
    assert!(returned(&db).is_empty(), "the new mail is announced itself");
    let left: i64 = db
        .query_row("SELECT count(*) FROM snoozed_messages", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert_eq!(left, 0, "it must not return a second time");
}

#[test]
fn undo_puts_back_what_was_there() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    let undo = |before: &[SnoozeBefore]| {
        let tx = db.unchecked_transaction().expect("begin");
        restore_snoozes(&tx, before).expect("restore");
        tx.commit().expect("commit");
    };
    let first = snooze(&db, &inbox.ids, now() + HOUR);
    let second = snooze(&db, &inbox.ids[..1], now() + 5 * HOUR);
    assert_eq!(keys(&db, Mailbox::Snoozed), ["mid", "new", "old"]);
    undo(&second);
    assert_eq!(keys(&db, Mailbox::Snoozed), ["mid", "new", "old"]);
    let tx = db.unchecked_transaction().expect("begin");
    delete_messages_by_ids(&tx, &inbox.ids[..1]).expect("delete");
    tx.commit().expect("commit");
    undo(&second);
    undo(&first);
    assert_eq!(keys(&db, Mailbox::Inbox), ["new", "mid"]);
}

#[test]
fn only_inbox_mail_is_snoozed_and_can_be_woken_early() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    let sent = make_folder(&db, inbox.account, "Sent", Some("\\Sent"));
    let answer = make_envelope(1, "old", "Re: old", now());
    let answer = insert_envelope(&db, inbox.account, sent, &answer);
    assert!(snooze(&db, &[answer], now() + HOUR).is_empty());
    assert_eq!(snooze(&db, &[answer, inbox.ids[0]], now() + HOUR).len(), 1);
    // The own answer stays among the sent mail and does not bring it back.
    assert_eq!(keys(&db, Mailbox::Sent), ["old"]);
    assert_eq!(keys(&db, Mailbox::Snoozed), ["old"]);

    let tx = db.unchecked_transaction().expect("begin");
    assert_eq!(wake_messages(&tx, &[inbox.ids[0]], now()).expect("wake"), 1);
    assert_eq!(wake_messages(&tx, &[inbox.ids[0]], now()).expect("wake"), 0);
    tx.commit().expect("commit");
    assert_eq!(keys(&db, Mailbox::Inbox), ["old", "new", "mid"]);
    assert!(
        returned(&db).is_empty(),
        "the user did it, no notice needed"
    );
}

#[test]
fn a_snooze_survives_a_folder_that_the_server_numbered_anew() {
    let db = open_in_memory().expect("open");
    let inbox = seed(&db);
    snooze(&db, &[inbox.ids[0]], now() + HOUR);
    // The same mails: only their numbers are new.
    let sent = |id: usize| {
        let sql = "SELECT date FROM messages WHERE id = ?1";
        db.query_row(sql, [inbox.ids[id]], |row| row.get::<_, i64>(0))
            .expect("date")
    };
    let sent = [(1, "old", sent(0)), (2, "new", sent(2))];
    let tx = db.unchecked_transaction().expect("begin");
    reset_folder_uidvalidity(&tx, inbox.folder, 99).expect("reset");
    for (uid, key, date) in sent {
        let mut mail = make_envelope(uid, key, key, date);
        mail.message_id = Some(format!("<{key}@example.com>"));
        insert_envelope(&tx, inbox.account, inbox.folder, &mail);
    }
    assert_eq!(
        relink_staged_metadata(&tx, inbox.account).expect("relink"),
        1
    );
    tx.commit().expect("commit");
    assert_eq!(keys(&db, Mailbox::Snoozed), ["old"]);
    assert_eq!(keys(&db, Mailbox::Inbox), ["new"]);
}

#[test]
fn a_snooze_outlives_a_crash_and_the_way_back_from_the_safety_copy() {
    let dir = tempfile::tempdir().expect("dir");
    // On macOS the temporary folder is behind a link, which is refused.
    let path = dir.path().canonicalize().expect("path").join("mail.db");
    let key = || DbKey::new([7; 32]);
    let inbox = {
        let db = DbHandle::open(&path, key()).expect("open");
        let inbox = db.write(|tx| Ok(seed(tx))).expect("seed");
        db.write(|tx| snooze_messages(tx, &inbox.ids[..1], now() + HOUR))
            .expect("snooze");
        db.save_safety_copy().expect("copy");
        // A write that fails halfway hides nothing.
        let failed: crate::Result<()> = db.write(|tx| {
            snooze_messages(tx, &inbox.ids[1..2], now() + HOUR)?;
            Err(crate::DbError::Damaged)
        });
        assert!(failed.is_err());
        // Without a clean end, as after a crash.
        std::mem::forget(db);
        inbox
    };
    let check = |db: &DbHandle| {
        assert_eq!(
            db.read(|c| Ok(keys(c, Mailbox::Snoozed))).expect("read"),
            ["old"]
        );
        assert_eq!(
            db.read(|c| Ok(keys(c, Mailbox::Inbox))).expect("read"),
            ["new", "mid"]
        );
    };
    check(&DbHandle::open(&path, key()).expect("open again"));

    std::fs::remove_file(&path).expect("lose the database");
    let (db, restored) = DbHandle::open_or_restore(&path, key()).expect("restore");
    assert!(restored.is_some());
    check(&db);
    // The time passes while nothing runs.
    db.write(|tx| {
        tx.execute("UPDATE snoozed_messages SET wake_at = 1", [])?;
        Ok(())
    })
    .expect("pass time");
    let list = db.read(|c| Ok(keys(c, Mailbox::Inbox))).expect("read");
    assert_eq!(list.len(), inbox.ids.len());
}
