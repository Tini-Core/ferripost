use super::*;
use crate::ImapSyncEngine;
use crate::imap::{
    BodyStructurePart, ImapFlagUpdate, ImapFolderInfo, ImapSyncEngineHandle, PriorityScheduler,
    VanishedRange,
};
use ferripost_db::{DbHandle, open_in_memory};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// In-memory mock IMAP session for tests.
struct MockSession {
    folders: Vec<ImapFolderInfo>,
    envelopes: Mutex<Vec<ImapEnvelope>>,
    status: MailboxStatus,
    raw_messages: Mutex<std::collections::HashMap<u32, Vec<u8>>>,
    bodystructures: Mutex<std::collections::HashMap<u32, Vec<BodyStructurePart>>>,
    incomplete: bool,
    fetch_envelopes_calls: AtomicUsize,
    fetch_raw_calls: AtomicUsize,
    fetch_part_calls: AtomicUsize,
}

impl MockSession {
    fn new() -> Self {
        Self {
            folders: vec![
                ImapFolderInfo {
                    path: "INBOX".to_owned(),
                    delimiter: None,
                    special_use: Some("\\Inbox".to_owned()),
                    flags: vec![],
                },
                ImapFolderInfo {
                    path: "Sent".to_owned(),
                    delimiter: None,
                    special_use: Some("\\Sent".to_owned()),
                    flags: vec![],
                },
                ImapFolderInfo {
                    path: "[Gmail]/All Mail".to_owned(),
                    delimiter: Some("/".to_owned()),
                    special_use: Some("\\All".to_owned()),
                    flags: vec!["\\All".to_owned()],
                },
            ],
            envelopes: Mutex::new(Vec::new()),
            status: MailboxStatus {
                uidvalidity: 1,
                uidnext: 1,
                highest_modseq: None,
                exists: 0,
                condstore: false,
                qresync: false,
            },
            raw_messages: Mutex::new(std::collections::HashMap::new()),
            bodystructures: Mutex::new(std::collections::HashMap::new()),
            incomplete: false,
            fetch_envelopes_calls: AtomicUsize::new(0),
            fetch_raw_calls: AtomicUsize::new(0),
            fetch_part_calls: AtomicUsize::new(0),
        }
    }

    fn with_status(status: MailboxStatus) -> Self {
        Self {
            status,
            ..Self::new()
        }
    }

    fn add_envelope(&self, env: ImapEnvelope) {
        if let Ok(mut envs) = self.envelopes.lock() {
            envs.push(env);
        }
    }
}

impl ImapSession for MockSession {
    fn list_folders(
        &self,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<ImapFolderInfo>> {
        let folders = self.folders.clone();
        Box::pin(async move { Ok(folders) })
    }
    fn select(
        &self,
        _path: &str,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, MailboxStatus> {
        let status = self.status.clone();
        Box::pin(async move { Ok(status) })
    }
    fn fetch_envelopes(
        &self,
        _path: &str,
        uid_start: u32,
        uid_end: u32,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, crate::imap::ImapSyncBatch> {
        self.fetch_envelopes_calls.fetch_add(1, Ordering::SeqCst);
        let envs: Vec<ImapEnvelope> = self
            .envelopes
            .lock()
            .map(|e| {
                e.iter()
                    .filter(|e| e.uid >= uid_start && e.uid <= uid_end)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if self.incomplete {
            return Box::pin(async move { Ok(ImapSyncBatch::Incomplete { envelopes: envs }) });
        }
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
        _path: &str,
        uid: u32,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<u8>> {
        self.fetch_raw_calls.fetch_add(1, Ordering::SeqCst);
        let raw = self
            .raw_messages
            .lock()
            .ok()
            .and_then(|m| m.get(&uid).cloned())
            .unwrap_or_default();
        Box::pin(async move { Ok(raw) })
    }
    fn fetch_bodystructure(
        &self,
        _path: &str,
        uid: u32,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<BodyStructurePart>> {
        let parts = self
            .bodystructures
            .lock()
            .ok()
            .and_then(|m| m.get(&uid).cloned())
            .unwrap_or_default();
        Box::pin(async move { Ok(parts) })
    }
    fn fetch_part(
        &self,
        _path: &str,
        _uid: u32,
        _part: &str,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<u8>> {
        self.fetch_part_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn fetch_changed_since(
        &self,
        _path: &str,
        _mod_seq: u64,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<ImapFlagUpdate>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn fetch_vanished(
        &self,
        _path: &str,
        _mod_seq: u64,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<VanishedRange>> {
        Box::pin(async move { Ok(Vec::new()) })
    }
    fn store_flags(
        &self,
        _path: &str,
        _uids: &[u32],
        _add: &[String],
        _remove: &[String],
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        Box::pin(async move { Ok(()) })
    }
    fn move_messages(
        &self,
        _path: &str,
        _uids: &[u32],
        _target: &str,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        Box::pin(async move { Ok(()) })
    }
    fn delete_messages(
        &self,
        _path: &str,
        _uids: &[u32],
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        Box::pin(async move { Ok(()) })
    }
    fn append_message(
        &self,
        _path: &str,
        _flags: &[String],
        _raw: &[u8],
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, ()> {
        Box::pin(async move { Ok(()) })
    }
    fn current_uidvalidity(
        &self,
        _path: &str,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, u64> {
        Box::pin(async move { Ok(1) })
    }
}

fn seed_account(db: &Connection) -> i64 {
    db.execute(
        "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
         VALUES('t','t@example.invalid','imap','password','localhost',993,'localhost',465,0)",
        [],
    )
    .expect("account");
    db.last_insert_rowid()
}

#[tokio::test]
async fn folder_list_skips_gmail_all() {
    let db = open_in_memory().expect("db");
    let account = seed_account(&db);
    let session = MockSession::new();
    let cancel = CancellationToken::new();

    let folders = sync_folder_list(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        &cancel,
    )
    .await
    .expect("sync list");

    // INBOX + Sent synced; [Gmail]/All Mail skipped.
    assert_eq!(folders.len(), 2);
    assert!(folders.iter().any(|f| f.path == "INBOX"));
    assert!(folders.iter().any(|f| f.path == "Sent"));
    assert!(!folders.iter().any(|f| f.path.contains("All Mail")));
}

#[tokio::test]
async fn envelope_ingest_and_uidnext_advance() {
    let db = open_in_memory().expect("db");
    let account = seed_account(&db);
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
         VALUES(?1,'INBOX','\\Inbox',1,1,'full')",
        rusqlite::params![account],
    )
    .expect("folder");
    let folder_id = db.last_insert_rowid();

    let session = MockSession::with_status(MailboxStatus {
        uidvalidity: 1,
        uidnext: 3,
        highest_modseq: None,
        exists: 2,
        condstore: false,
        qresync: false,
    });
    session.add_envelope(ImapEnvelope {
        uid: 1,
        message_id: Some("<m1@x>".to_owned()),
        subject: Some("Hello".to_owned()),
        from_addr: Some("a@b.c".to_owned()),
        ..Default::default()
    });
    session.add_envelope(ImapEnvelope {
        uid: 2,
        message_id: Some("<m2@x>".to_owned()),
        in_reply_to: Some("<m1@x>".to_owned()),
        references: vec!["<m1@x>".to_owned()],
        subject: Some("Re: Hello".to_owned()),
        from_addr: Some("b@c.d".to_owned()),
        ..Default::default()
    });

    let cancel = CancellationToken::new();
    let db = Arc::new(DbHandle::from_connection(db));
    sync_folder(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        FolderId::try_from(folder_id).expect("id"),
        &cancel,
        &CancellationToken::new(),
    )
    .await
    .expect("sync");
    db.read(|db| {
        // Both messages ingested.
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM messages WHERE folder_id = ?1",
                [folder_id],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(count, 2);

        // UIDNEXT advanced.
        let uidnext: Option<i64> = db
            .query_row(
                "SELECT uidnext FROM folders WHERE id = ?1",
                [folder_id],
                |r| r.get(0),
            )
            .expect("uidnext");
        assert_eq!(uidnext, Some(3));

        // Both messages share a thread key (reference graph lookup).
        let keys: Vec<String> = {
            let mut stmt = db
                .prepare("SELECT thread_key FROM messages ORDER BY uid")
                .expect("prepare");
            stmt.query_map([], |r| r.get(0))
                .expect("query")
                .collect::<Result<Vec<_>, _>>()
                .expect("collect")
        };
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], keys[1], "reply should thread with parent");
        Ok(())
    })
    .expect("read");
}

#[tokio::test]
async fn uidvalidity_reset_relinks() {
    let db = open_in_memory().expect("db");
    let account = seed_account(&db);
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
         VALUES(?1,'INBOX','\\Inbox',1,5,'full')",
        rusqlite::params![account],
    )
    .expect("folder");
    let folder_id = db.last_insert_rowid();
    // Seed a message under the old UIDVALIDITY.
    db.execute(
        "INSERT INTO messages(account_id,folder_id,uid,message_id,thread_key,subject)
         VALUES(?1,?2,1,'<old@x>','old-thread','Old')",
        rusqlite::params![account, folder_id],
    )
    .expect("message");

    // Server now reports UIDVALIDITY=2.
    let session = MockSession::with_status(MailboxStatus {
        uidvalidity: 2,
        uidnext: 1,
        highest_modseq: None,
        exists: 0,
        condstore: false,
        qresync: false,
    });

    let cancel = CancellationToken::new();
    let db = Arc::new(DbHandle::from_connection(db));
    sync_folder(
        &session,
        &db,
        AccountId::try_from(account).expect("id"),
        FolderId::try_from(folder_id).expect("id"),
        &cancel,
        &CancellationToken::new(),
    )
    .await
    .expect("sync");
    db.read(|db| {
        // Old messages deleted, UIDVALIDITY updated.
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM messages WHERE folder_id = ?1",
                [folder_id],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(count, 0);
        let uv: Option<i64> = db
            .query_row(
                "SELECT uidvalidity FROM folders WHERE id = ?1",
                [folder_id],
                |r| r.get(0),
            )
            .expect("uv");
        assert_eq!(uv, Some(2));
        Ok(())
    })
    .expect("read");
}

/// Review 3 Probe 1: the PUBLIC `ImapSyncEngineHandle::sync` over a real
/// `Arc<DbHandle>` must ingest envelopes durably without nested `BEGIN` or
/// nested tokio runtimes.
#[tokio::test]
async fn probe_1_public_imap_sync_engine_handle_ingests_durably() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("imap-probe1.sqlite");
    let db = Arc::new(DbHandle::open(&db_path, ferripost_db::DbKey::default()).expect("db"));

    let (account_id, folder_id) = db
        .write(|tx| {
            let acc = seed_account(tx);
            tx.execute(
                "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
                 VALUES(?1,'INBOX','\\Inbox',1,1,'full')",
                rusqlite::params![acc],
            )?;
            let fid = tx.last_insert_rowid();
            Ok((acc, fid))
        })
        .expect("seed");

    let session = Arc::new(MockSession::with_status(MailboxStatus {
        uidvalidity: 1,
        uidnext: 3,
        highest_modseq: Some(10),
        exists: 2,
        condstore: true,
        qresync: true,
    }));
    session.add_envelope(ImapEnvelope {
        uid: 1,
        message_id: Some("<probe1-a@x>".to_owned()),
        subject: Some("First".to_owned()),
        from_addr: Some("a@example.invalid".to_owned()),
        ..Default::default()
    });
    session.add_envelope(ImapEnvelope {
        uid: 2,
        message_id: Some("<probe1-b@x>".to_owned()),
        in_reply_to: Some("<probe1-a@x>".to_owned()),
        references: vec!["<probe1-a@x>".to_owned()],
        subject: Some("Re: First".to_owned()),
        from_addr: Some("b@example.invalid".to_owned()),
        ..Default::default()
    });

    let scheduler = PriorityScheduler::new(CancellationToken::new());
    let engine = ImapSyncEngineHandle::new(
        AccountId::try_from(account_id).expect("acc"),
        session.clone(),
        scheduler,
        Arc::clone(&db),
    );

    engine
        .sync(FolderId::try_from(folder_id).expect("fid"))
        .await
        .expect("public ImapSyncEngineHandle::sync must succeed");

    let count: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT count(*) FROM messages WHERE folder_id = ?1",
                [folder_id],
                |r| r.get(0),
            )
        })
        .expect("count");
    assert_eq!(count, 2, "both envelopes must be committed durably");
    let uidnext: Option<i64> = db
        .read(|conn| {
            conn.query_row(
                "SELECT uidnext FROM folders WHERE id = ?1",
                [folder_id],
                |r| r.get(0),
            )
        })
        .expect("uidnext");
    assert_eq!(uidnext, Some(3));
}

/// Review 3 Probe 4: no-change sync on a QRESYNC + CONDSTORE server MUST do
/// ZERO envelope window fetches; first sync of 200 messages MUST do exactly 1.
#[tokio::test]
async fn probe_4_qresync_no_change_does_zero_envelope_fetches_and_first_sync_no_double_fetch() {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (account_id, folder_id) = db
        .write(|tx| {
            let acc = seed_account(tx);
            tx.execute(
                "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
                 VALUES(?1,'INBOX','\\Inbox',1,1,'full')",
                rusqlite::params![acc],
            )?;
            let fid = tx.last_insert_rowid();
            Ok((acc, fid))
        })
        .expect("seed");

    let session = Arc::new(MockSession::with_status(MailboxStatus {
        uidvalidity: 1,
        uidnext: 201,
        highest_modseq: Some(42),
        exists: 200,
        condstore: true,
        qresync: true,
    }));
    for uid in 1..=200 {
        session.add_envelope(ImapEnvelope {
            uid,
            message_id: Some(format!("<m{uid}@x>")),
            subject: Some(format!("Subj {uid}")),
            from_addr: Some("a@example.invalid".to_owned()),
            ..Default::default()
        });
    }

    let scheduler = PriorityScheduler::new(CancellationToken::new());
    let engine = ImapSyncEngineHandle::new(
        AccountId::try_from(account_id).expect("acc"),
        session.clone(),
        scheduler,
        Arc::clone(&db),
    );
    let fid = FolderId::try_from(folder_id).expect("fid");

    // First sync of 200 messages: MUST be exactly 1 envelope fetch round-trip.
    engine.sync(fid).await.expect("first sync");
    assert_eq!(
        session.fetch_envelopes_calls.load(Ordering::SeqCst),
        1,
        "first sync of 200 messages must not double-fetch"
    );

    // Second (no-change) sync on QRESYNC+CONDSTORE server: ZERO envelope fetches.
    engine.sync(fid).await.expect("second sync");
    assert_eq!(
        session.fetch_envelopes_calls.load(Ordering::SeqCst),
        1,
        "no-change QRESYNC sync must perform ZERO envelope window fetches"
    );
}

/// P1-5: expunge reconciliation without QRESYNC must cover the FULL stored UID
/// set, including UIDs older than the newest 500.
#[tokio::test]
async fn expunge_reconciliation_covers_uids_older_than_500() {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (account_id, folder_id) = db
        .write(|tx| {
            let acc = seed_account(tx);
            tx.execute(
                "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
                 VALUES(?1,'INBOX','\\Inbox',1,701,'full')",
                rusqlite::params![acc],
            )?;
            let fid = tx.last_insert_rowid();
            // Seed an old UID 5 and a recent UID 700.
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,message_id,thread_key,subject)
                 VALUES(?1,?2,5,'<old5@x>','t5','Old')",
                rusqlite::params![acc, fid],
            )?;
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,message_id,thread_key,subject)
                 VALUES(?1,?2,700,'<new700@x>','t700','New')",
                rusqlite::params![acc, fid],
            )?;
            Ok((acc, fid))
        })
        .expect("seed");

    // Server has ONLY UID 700 (UID 5 was expunged). No QRESYNC.
    let session = Arc::new(MockSession::with_status(MailboxStatus {
        uidvalidity: 1,
        uidnext: 701,
        highest_modseq: None,
        exists: 1,
        condstore: false,
        qresync: false,
    }));
    session.add_envelope(ImapEnvelope {
        uid: 700,
        message_id: Some("<new700@x>".to_owned()),
        subject: Some("New".to_owned()),
        ..Default::default()
    });

    let scheduler = PriorityScheduler::new(CancellationToken::new());
    let engine = ImapSyncEngineHandle::new(
        AccountId::try_from(account_id).expect("acc"),
        session,
        scheduler,
        Arc::clone(&db),
    );
    engine
        .sync(FolderId::try_from(folder_id).expect("fid"))
        .await
        .expect("sync");

    let remaining: Vec<i64> = db
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT uid FROM messages WHERE folder_id = ?1")?;
            stmt.query_map([folder_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()
        })
        .expect("remaining");
    assert_eq!(remaining, vec![700], "old expunged UID 5 must be removed");
}

/// P1-5: `backfill_body` on a `multipart/signed` message MUST NOT take the
/// `text/plain` fast path; it must call `fetch_raw` for protected processing.
#[tokio::test]
async fn backfill_body_bypasses_fast_path_for_multipart_signed() {
    let db = open_in_memory().expect("db");
    let account = seed_account(&db);
    db.execute(
        "INSERT INTO folders(account_id,path,special_use,uidvalidity,uidnext,sync_mode)
         VALUES(?1,'INBOX','\\Inbox',1,2,'full')",
        rusqlite::params![account],
    )
    .expect("folder");
    let folder_id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO messages(account_id,folder_id,uid,message_id,thread_key,subject)
         VALUES(?1,?2,1,'<signed@x>','t1','Signed')",
        rusqlite::params![account, folder_id],
    )
    .expect("msg");
    let msg_id = db.last_insert_rowid();

    let session = MockSession::new();
    session.bodystructures.lock().expect("lock").insert(
        1,
        vec![
            BodyStructurePart {
                part_id: "0".to_owned(),
                mime_type: "multipart/signed".to_owned(),
                filename: None,
                content_id: None,
                size: 512,
                encoding: None,
            },
            BodyStructurePart {
                part_id: "1".to_owned(),
                mime_type: "text/plain".to_owned(),
                filename: None,
                content_id: None,
                size: 100,
                encoding: None,
            },
        ],
    );
    session.raw_messages.lock().expect("lock").insert(
        1,
        b"From: a@example.invalid\r\nSubject: Signed\r\nContent-Type: text/plain\r\n\r\nRaw body\r\n"
            .to_vec(),
    );

    backfill_body(&session, &db, "INBOX", msg_id, 1, &CancellationToken::new())
        .await
        .expect("backfill");
    assert_eq!(
        session.fetch_part_calls.load(Ordering::SeqCst),
        0,
        "text/plain shortcut must not be taken for multipart/signed"
    );
    assert_eq!(
        session.fetch_raw_calls.load(Ordering::SeqCst),
        1,
        "multipart/signed must fetch full raw message"
    );
}

#[test]
fn decode_mime_section_rejects_crlf_injection() {
    assert!(decode_mime_section(b"hello", "text/plain\r\nX-Injected: evil").is_none());
    assert!(decode_mime_section(b"hello", "text/plain\nX-Injected: evil").is_none());
    assert!(decode_mime_section(b"hello", "text/plain\0evil").is_none());
    assert_eq!(
        decode_mime_section(b"hello", "text/plain; charset=utf-8").as_deref(),
        Some("hello")
    );
}

#[tokio::test]
async fn incomplete_fetch_cannot_expunge_or_advance_uidnext() {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (a,f) = db.write(|tx| {
        let a = seed_account(tx);
        tx.execute("INSERT INTO folders(account_id,path,uidvalidity,uidnext,sync_mode) VALUES(?1,'INBOX',1,2,'full')",[a])?;
        let f = tx.last_insert_rowid();
        tx.execute("INSERT INTO messages(account_id,folder_id,uid,thread_key) VALUES(?1,?2,1,'t')",[a,f])?;
        Ok((a,f))
    }).expect("seed");
    for uidnext in [2, 3] {
        let mut session = MockSession::with_status(MailboxStatus {
            uidvalidity: 1,
            uidnext,
            highest_modseq: None,
            exists: 1,
            condstore: false,
            qresync: false,
        });
        session.incomplete = true;
        let cancel = CancellationToken::new();
        assert!(
            sync_folder(
                &session,
                &db,
                AccountId::try_from(a).expect("account"),
                FolderId::try_from(f).expect("folder"),
                &cancel,
                &cancel
            )
            .await
            .is_err()
        );
        let state: (i64, i64) = db
            .read(|conn| {
                conn.query_row(
                    "SELECT uidnext,(SELECT COUNT(*) FROM messages) FROM folders WHERE id=?1",
                    [f],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .expect("state");
        assert_eq!(state, (2, 1));
    }
}
