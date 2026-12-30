use super::*;
use crate::imap::{
    BodyStructurePart, ImapEnvelope, ImapFlagUpdate, ImapFolderInfo, MailboxStatus, VanishedRange,
};
use std::sync::Mutex;

type StoreFlagsCall = (String, Vec<u32>, Vec<String>, Vec<String>);

struct MockSession {
    stored_flags: Mutex<Vec<StoreFlagsCall>>,
    moved: Mutex<Vec<(String, Vec<u32>, String)>>,
    deleted: Mutex<Vec<(String, Vec<u32>)>>,
    appended: Mutex<Vec<(String, Vec<u8>)>>,
    uidvalidity: u64,
    sent_envelopes: Vec<ImapEnvelope>,
}

impl MockSession {
    fn new() -> Self {
        Self {
            stored_flags: Mutex::new(Vec::new()),
            moved: Mutex::new(Vec::new()),
            deleted: Mutex::new(Vec::new()),
            appended: Mutex::new(Vec::new()),
            uidvalidity: 1,
            sent_envelopes: Vec::new(),
        }
    }

    fn with_uidvalidity(uidvalidity: u64) -> Self {
        Self {
            uidvalidity,
            ..Self::new()
        }
    }
}

impl ImapSession for MockSession {
    fn list_folders(
        &self,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<ImapFolderInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn select(
        &self,
        _p: &str,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, MailboxStatus> {
        Box::pin(async {
            Ok(MailboxStatus {
                uidvalidity: 1,
                uidnext: 10,
                highest_modseq: None,
                exists: 0,
                condstore: false,
                qresync: false,
            })
        })
    }
    fn fetch_envelopes(
        &self,
        _p: &str,
        uid_start: u32,
        uid_end: u32,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, crate::imap::ImapSyncBatch> {
        let envs = self.sent_envelopes.clone();
        Box::pin(async move {
            Ok(crate::imap::ImapSyncBatch::CompleteSnapshot {
                uid_start,
                uid_end,
                envelopes: envs,
            })
        })
    }
    fn fetch_raw(
        &self,
        _p: &str,
        _u: u32,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<u8>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn fetch_bodystructure(
        &self,
        _p: &str,
        _u: u32,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<BodyStructurePart>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn fetch_part(
        &self,
        _p: &str,
        _u: u32,
        _pt: &str,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<u8>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn fetch_changed_since(
        &self,
        _p: &str,
        _m: u64,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<ImapFlagUpdate>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn fetch_vanished(
        &self,
        _p: &str,
        _m: u64,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<VanishedRange>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn store_flags(
        &self,
        path: &str,
        uids: &[u32],
        add: &[String],
        remove: &[String],
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        let entry = (
            path.to_owned(),
            uids.to_vec(),
            add.to_vec(),
            remove.to_vec(),
        );
        if let Ok(mut v) = self.stored_flags.lock() {
            v.push(entry);
        }
        Box::pin(async { Ok(()) })
    }
    fn move_messages(
        &self,
        path: &str,
        uids: &[u32],
        target: &str,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        let entry = (path.to_owned(), uids.to_vec(), target.to_owned());
        if let Ok(mut v) = self.moved.lock() {
            v.push(entry);
        }
        Box::pin(async { Ok(()) })
    }
    fn delete_messages(
        &self,
        path: &str,
        uids: &[u32],
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        let entry = (path.to_owned(), uids.to_vec());
        if let Ok(mut v) = self.deleted.lock() {
            v.push(entry);
        }
        Box::pin(async { Ok(()) })
    }
    fn append_message(
        &self,
        path: &str,
        _flags: &[String],
        raw: &[u8],
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        let entry = (path.to_owned(), raw.to_vec());
        if let Ok(mut v) = self.appended.lock() {
            v.push(entry);
        }
        Box::pin(async { Ok(()) })
    }
    fn current_uidvalidity(
        &self,
        _p: &str,
        _c: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, u64> {
        let uv = self.uidvalidity;
        Box::pin(async move { Ok(uv) })
    }
}

fn seed_db() -> (Connection, i64, i64) {
    let db = ferripost_db::open_in_memory().expect("db");
    db.execute(
            "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES('t','t@example.invalid','imap','password','localhost',993,'localhost',465,0)",
            [],
        )
        .expect("account");
    let account = db.last_insert_rowid();
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,sync_mode)
             VALUES(?1,'INBOX','\\Inbox',1,'full')",
        rusqlite::params![account],
    )
    .expect("inbox");
    let inbox = db.last_insert_rowid();
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,sync_mode)
             VALUES(?1,'Trash','\\Trash',1,'flags')",
        rusqlite::params![account],
    )
    .expect("trash");
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,sync_mode)
             VALUES(?1,'Sent','\\Sent',1,'full')",
        rusqlite::params![account],
    )
    .expect("sent");
    (db, account, inbox)
}

#[test]
fn uid_set_rejects_malformed_elements() {
    // Zero is rejected.
    assert!(parse_op_payload(r#"{"folderId":1,"uids":[0],"uidValidity":1}"#).is_err());
    // Negative is rejected.
    assert!(parse_op_payload(r#"{"folderId":1,"uids":[-1],"uidValidity":1}"#).is_err());
    // Overflow (> u32::MAX) is rejected.
    assert!(parse_op_payload(r#"{"folderId":1,"uids":[4294967296],"uidValidity":1}"#).is_err());
    // Non-integer is rejected.
    assert!(parse_op_payload(r#"{"folderId":1,"uids":["abc"],"uidValidity":1}"#).is_err());
    // Empty set is rejected.
    assert!(parse_op_payload(r#"{"folderId":1,"uids":[],"uidValidity":1}"#).is_err());
    // Mixed valid+invalid rejects the ENTIRE set (no silent dropping).
    assert!(parse_op_payload(r#"{"folderId":1,"uids":[1,0,2],"uidValidity":1}"#).is_err());
    // Valid set parses.
    let payload = parse_op_payload(r#"{"folderId":1,"uids":[1,2,4294967295],"uidValidity":1}"#)
        .expect("valid");
    assert_eq!(payload.uids.len(), 3);
    assert_eq!(payload.uids[0].get(), 1);
    assert_eq!(payload.uids[2].get(), u32::MAX);
}

#[tokio::test]
async fn set_flags_executes_with_live_uidvalidity_match() {
    let (db, account, inbox) = seed_db();
    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();

    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::SetFlags,
        &format!(r#"{{"folderId":{inbox},"uids":[1,2],"add":["\\Seen"],"uidValidity":1}}"#),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");
    assert_eq!(outcome, OpOutcome::Done);

    let stored = session.stored_flags.lock().expect("lock");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].1, vec![1, 2]);
}

/// Server-side UIDVALIDITY change (mailbox rebuild) must quarantine the
/// op even when the local DB record is stale.
#[tokio::test]
async fn server_side_epoch_change_quarantines_op() {
    let (db, account, inbox) = seed_db();
    // Local DB says uidvalidity=1, op stamped with 1...
    // ...but the LIVE server now reports uidvalidity=99 (rebuilt).
    let session = MockSession::with_uidvalidity(99);
    let cancel = CancellationToken::new();

    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::SetFlags,
        &format!(r#"{{"folderId":{inbox},"uids":[1],"add":["\\Seen"],"uidValidity":1}}"#),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");

    assert_eq!(
        outcome,
        OpOutcome::Dead(outbox_repo::DeadReason::Uidvalidity),
        "stale-UID op must be quarantined, not executed"
    );
    let stored = session.stored_flags.lock().expect("lock");
    assert!(stored.is_empty(), "no IMAP command must be sent");
}

/// A foreign folder (different account) must be rejected.
#[tokio::test]
async fn foreign_folder_rejected() {
    let (db, account, _inbox) = seed_db();
    // Create a second account with its own folder.
    db.execute(
            "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES('t2','t2@example.invalid','imap','password','localhost',993,'localhost',465,0)",
            [],
        )
        .expect("account2");
    let account2 = db.last_insert_rowid();
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,sync_mode)
             VALUES(?1,'INBOX','\\Inbox',1,'full')",
        rusqlite::params![account2],
    )
    .expect("folder2");
    let foreign_folder = db.last_insert_rowid();

    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();

    // Op from account 1 targeting account 2's folder.
    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::SetFlags,
        &format!(r#"{{"folderId":{foreign_folder},"uids":[1],"add":["\\Seen"],"uidValidity":1}}"#),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");

    assert_eq!(
        outcome,
        OpOutcome::Dead(outbox_repo::DeadReason::FolderGone),
        "foreign folder must be rejected"
    );
    let stored = session.stored_flags.lock().expect("lock");
    assert!(stored.is_empty());
}

#[tokio::test]
async fn move_resolves_target_and_executes() {
    let (db, account, inbox) = seed_db();
    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();

    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::Move,
        &format!(
            r#"{{"folderId":{inbox},"uids":[5],"targetSpecialUse":"\\Trash","uidValidity":1}}"#
        ),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");
    assert_eq!(outcome, OpOutcome::Done);

    let moved = session.moved.lock().expect("lock");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].2, "Trash");
}

#[tokio::test]
async fn delete_moves_to_trash_for_imap_provider() {
    let (db, account, inbox) = seed_db();
    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();

    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::Delete,
        &format!(r#"{{"folderId":{inbox},"uids":[3],"uidValidity":1}}"#),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");
    assert_eq!(outcome, OpOutcome::Done);

    let moved = session.moved.lock().expect("lock");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].2, "Trash");
    let deleted = session.deleted.lock().expect("lock");
    assert!(deleted.is_empty());
}

#[tokio::test]
async fn append_executes_without_uidvalidity() {
    let (db, account, _inbox) = seed_db();
    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();

    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD
        .encode(b"From: a@b.c\r\nMessage-ID: <m1@x>\r\n\r\nHi");
    outbox_repo::enqueue_op(
        &db,
        account,
        outbox_repo::OpKind::Append,
        &format!(r#"{{"rawBase64":"{raw}","targetSpecialUse":"\\Sent","flags":["\\Seen"]}}"#),
    )
    .expect("enqueue");

    let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
    let outcome = execute_op(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &ops[0],
        &cancel,
    )
    .await
    .expect("execute");
    assert_eq!(outcome, OpOutcome::Done);

    let appended = session.appended.lock().expect("lock");
    assert_eq!(appended.len(), 1);
    assert_eq!(appended[0].0, "Sent");
}

#[tokio::test]
async fn mail_moves_into_a_folder_of_the_same_account_only() {
    let (db, account, inbox) = seed_db();
    db.execute(
        "INSERT INTO folders(id,account_id,path,gone) VALUES(70,?1,'Kunden/M&APw-ller',0),
                                                            (71,?1,'Weg',1)",
        [account],
    )
    .expect("folders");
    let session = MockSession::with_uidvalidity(1);
    let cancel = CancellationToken::new();
    for (target, expected) in [
        (70, OpOutcome::Done),
        (71, OpOutcome::Dead(outbox_repo::DeadReason::NoTarget)),
        (999, OpOutcome::Dead(outbox_repo::DeadReason::NoTarget)),
    ] {
        db.execute("DELETE FROM op_queue", []).expect("empty");
        outbox_repo::enqueue_op(
            &db,
            account,
            outbox_repo::OpKind::Move,
            &format!(
                r#"{{"folderId":{inbox},"uids":[5],"targetFolderId":{target},"uidValidity":1}}"#
            ),
        )
        .expect("enqueue");
        let ops = outbox_repo::list_ready_ops(&db, account, i64::MAX).expect("ready");
        let account = AccountId::try_from(account).expect("id");
        let outcome = execute_op(&session, &db, account, &ops[0], &cancel).await;
        assert_eq!(outcome.expect("execute"), expected, "{target}");
    }
    let moved = session.moved.lock().expect("lock");
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].2, "Kunden/M&APw-ller", "the server's own name");
}
