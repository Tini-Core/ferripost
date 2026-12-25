use super::*;
use rusqlite::{Connection, params};
use std::collections::HashSet;

struct Mails {
    db: Connection,
    account: i64,
    inbox: i64,
    sent: i64,
}

fn mails() -> Mails {
    let db = crate::open_in_memory().expect("db");
    let account = make_account(&db, "me@example.invalid", "Work");
    let inbox = make_folder(&db, account, "INBOX", Some("\\Inbox"));
    let sent = make_folder(&db, account, "Sent", Some("\\Sent"));
    Mails {
        db,
        account,
        inbox,
        sent,
    }
}

impl Mails {
    fn add(&self, folder: i64, thread: &str, from: Option<&str>) {
        self.db
            .execute(
                "INSERT INTO messages(account_id, folder_id, uid, thread_key, from_addr, date)
                 SELECT ?1, ?2, count(*) + 1, ?3, ?4, count(*) + 1 FROM messages",
                params![self.account, folder, thread, from],
            )
            .expect("message");
    }

    fn same_senders(&self, keys: &[&str]) -> Vec<String> {
        let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
        let query = ThreadListQuery::default();
        let mut found = threads_from_same_senders(&self.db, &query, &keys).expect("threads");
        found.sort();
        found
    }
}

const SHOP: Option<&str> = Some("news@shop.example");

#[test]
fn a_sender_brings_all_their_mail_but_no_conversation_with_others() {
    let mails = mails();
    mails.add(mails.inbox, "a", SHOP);
    mails.add(mails.inbox, "b", Some("News@Shop.example"));
    mails.add(mails.inbox, "answered", SHOP);
    mails.add(mails.sent, "answered", Some("Me@example.invalid"));
    mails.add(mails.inbox, "with-ann", SHOP);
    mails.add(mails.inbox, "with-ann", Some("ann@example.invalid"));
    mails.add(mails.inbox, "with-unknown", SHOP);
    mails.add(mails.inbox, "with-unknown", None);
    mails.add(mails.inbox, "other", Some("bob@example.invalid"));
    mails.add(mails.sent, "elsewhere", SHOP);
    assert_eq!(mails.same_senders(&["a"]), ["a", "answered", "b"]);
    // The chosen thread stays chosen, and its latest writer counts.
    assert_eq!(
        mails.same_senders(&["with-ann"]),
        ["with-ann"],
        "Ann wrote nothing on her own"
    );
    assert_eq!(
        mails.same_senders(&["a", "other"]),
        ["a", "answered", "b", "other"]
    );
}

#[test]
fn own_mail_and_mail_without_a_sender_bring_nothing_else() {
    let mails = mails();
    mails.add(mails.inbox, "note", Some("me@example.invalid"));
    mails.add(mails.inbox, "note-2", Some("me@example.invalid"));
    mails.add(mails.inbox, "blank", None);
    mails.add(mails.inbox, "blank-2", None);
    assert_eq!(mails.same_senders(&["note"]), ["note"]);
    assert_eq!(mails.same_senders(&["blank"]), ["blank"]);
    assert!(mails.same_senders(&[]).is_empty());
}

#[test]
fn only_threads_in_the_mailbox_are_kept() {
    let mails = mails();
    mails.add(mails.inbox, "here", SHOP);
    mails.add(mails.sent, "sent", SHOP);
    let keys = ["here", "sent", "gone"].map(str::to_owned);
    let kept = threads_in_mailbox(&mails.db, &ThreadListQuery::default(), &keys).expect("kept");
    assert_eq!(kept, HashSet::from(["here".to_owned()]));
}

#[test]
fn a_group_never_reaches_across_the_line_between_inbox_and_snoozed() {
    let mails = mails();
    mails.add(mails.inbox, "here", SHOP);
    mails.add(mails.inbox, "asleep", SHOP);
    mails
        .db
        .execute(
            "INSERT INTO snoozed_messages(message_id, wake_at, announced)
             SELECT id, ?1, 0 FROM messages WHERE thread_key = 'asleep'",
            [now() + 3_600_000],
        )
        .expect("snooze");
    assert_eq!(mails.same_senders(&["here"]), ["here"]);

    let both = ["here".to_owned(), "asleep".to_owned()];
    let shown = |mailbox| {
        let query = ThreadListQuery {
            mailbox,
            ..Default::default()
        };
        let there = threads_in_mailbox(&mails.db, &query, &both).expect("there");
        let mut same = threads_from_same_senders(&mails.db, &query, &both[1..]).expect("same");
        same.sort();
        (there.into_iter().collect::<Vec<_>>(), same)
    };
    assert_eq!(
        shown(Mailbox::Snoozed),
        (vec![both[1].clone()], vec![both[1].clone()])
    );
    // The picked thread itself always stays part of the result.
    assert_eq!(shown(Mailbox::Inbox).0, [both[0].clone()]);
}
