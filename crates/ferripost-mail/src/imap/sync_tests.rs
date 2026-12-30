use super::*;
use crate::imap::{
    BodyStructurePart, ImapFlagUpdate, ImapFolderInfo, ImapSyncEngineHandle, PriorityScheduler,
    SharedNamespace, SyncPriority, VanishedRange,
};
use ferripost_db::{DbHandle, open_in_memory};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// In-memory mock IMAP session for tests.
struct MockSession {
    places: Vec<SharedNamespace>,
    folders: Vec<ImapFolderInfo>,
    envelopes: Mutex<Vec<ImapEnvelope>>,
    status: MailboxStatus,
    raw_messages: Mutex<std::collections::HashMap<u32, Vec<u8>>>,
    bodystructures: Mutex<std::collections::HashMap<u32, Vec<BodyStructurePart>>>,
    incomplete: bool,
    /// The first UID inside the period the user keeps.
    first_recent: Option<u32>,
    fetch_envelopes_calls: AtomicUsize,
    fetch_raw_calls: AtomicUsize,
    fetch_part_calls: AtomicUsize,
}

impl MockSession {
    fn new() -> Self {
        Self {
            places: Vec::new(),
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
            first_recent: None,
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
    fn shared_namespaces(
        &self,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Vec<SharedNamespace>> {
        let places = self.places.clone();
        Box::pin(async move { Ok(places) })
    }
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
    fn first_uid_since(
        &self,
        _path: &str,
        _since_ms: i64,
        _cancel: &CancellationToken,
    ) -> ferripost_core::ServiceFuture<'_, Option<u32>> {
        let first = self.first_recent;
        Box::pin(async move { Ok(first) })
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
async fn own_folders_are_listed_and_read_once_they_are_used() {
    let db = open_in_memory().expect("db");
    let account = seed_account(&db);
    let mut session = MockSession::new();
    session.folders.push(ImapFolderInfo {
        path: "Projekte".to_owned(),
        delimiter: None,
        special_use: None,
        flags: vec![],
    });
    let cancel = CancellationToken::new();
    let id = AccountId::try_from(account).expect("id");
    let mode = |folders: &[folder_repo::FolderRecord], path: &str| {
        let folder = folders.iter().find(|folder| folder.path == path);
        folder.expect("folder").sync_mode
    };

    let folders = sync_folder_list(&session, &db, id, &cancel).await;
    let folders = folders.expect("list");
    assert_eq!(mode(&folders, "Projekte"), folder_repo::SyncMode::Off);

    db.execute(
        "UPDATE folders SET filed_at = 1 WHERE path = 'Projekte'",
        [],
    )
    .expect("used");
    let folders = sync_folder_list(&session, &db, id, &cancel).await;
    let folders = folders.expect("list");
    assert_eq!(mode(&folders, "Projekte"), folder_repo::SyncMode::Full);

    session.folders.pop();
    let folders = sync_folder_list(&session, &db, id, &cancel).await;
    let folders = folders.expect("list");
    assert_eq!(mode(&folders, "Projekte"), folder_repo::SyncMode::Off);
    assert_eq!(mode(&folders, "INBOX"), folder_repo::SyncMode::Full);
}

fn listed(path: &str, special_use: Option<&str>) -> ImapFolderInfo {
    ImapFolderInfo {
        path: path.to_owned(),
        delimiter: Some("/".to_owned()),
        special_use: special_use.map(str::to_owned),
        flags: vec![],
    }
}

/// The user's own mailbox and info@, as a mail server lists them.
fn shared_session(folders: &[(&str, Option<&str>)]) -> MockSession {
    let mut session = MockSession::new();
    session.places = vec![SharedNamespace {
        prefix: "Shared/".to_owned(),
        delimiter: "/".to_owned(),
    }];
    let folders = folders.iter();
    session.folders = folders.map(|(path, role)| listed(path, *role)).collect();
    session
}

async fn roles(session: &MockSession, db: &Connection, account: i64) -> Vec<(String, String)> {
    let id = AccountId::try_from(account).expect("id");
    let folders = sync_folder_list(session, db, id, &CancellationToken::new()).await;
    let folders = folders.expect("list").into_iter();
    folders
        .map(|folder| (folder.path, folder.role.unwrap_or_default()))
        .collect()
}

fn add_info(db: &mut Connection, login_id: i64) -> i64 {
    let tx = db.transaction().expect("begin");
    let new = ferripost_db::repos::NewSharedMailbox {
        login_id,
        email: "info@linden.example".to_owned(),
        account_name: "Info".to_owned(),
        root: Some(SharedRoot {
            path: "Shared/info".to_owned(),
            delimiter: "/".to_owned(),
        }),
        created_at: 1,
    };
    let id = ferripost_db::repos::add_shared_mailbox(&tx, &new).expect("shared");
    tx.commit().expect("commit");
    id
}

#[tokio::test]
async fn a_shared_mailbox_has_its_own_folders_and_roles() {
    let mut db = open_in_memory().expect("db");
    let own = seed_account(&db);
    let session = shared_session(&[
        ("INBOX", None),
        ("Shared/info", None),
        ("Shared/info/Gesendet", Some("\\Sent")),
        ("Shared/info/Trash", None),
        ("Shared/info2", None),
        ("Shared/info2/Sent", Some("\\Sent")),
        ("Sent", None),
    ]);
    let pair = |path: &str, role: &str| (path.to_owned(), role.to_owned());
    let role_of = |folders: &[(String, String)], path: &str| {
        let folder = folders.iter().find(|folder| folder.0 == path);
        folder.map(|folder| folder.1.clone())
    };

    // Before it is added, no mail of the user is filed there.
    let folders = roles(&session, &db, own).await;
    assert_eq!(role_of(&folders, "Sent").as_deref(), Some("\\Sent"));
    for path in ["Shared/info", "Shared/info/Gesendet", "Shared/info2/Sent"] {
        assert_eq!(role_of(&folders, path).as_deref(), Some(""), "{path}");
    }

    let info = add_info(&mut db, own);
    let mut folders = roles(&session, &db, info).await;
    folders.sort();
    assert_eq!(
        folders,
        [
            pair("Shared/info", "\\Inbox"),
            pair("Shared/info/Gesendet", "\\Sent"),
            pair("Shared/info/Trash", "\\Trash"),
        ]
    );
    let folders = roles(&session, &db, own).await;
    assert_eq!(role_of(&folders, "Shared/info"), None);
    assert_eq!(role_of(&folders, "INBOX").as_deref(), Some("\\Inbox"));
}

#[tokio::test]
async fn an_inbox_that_is_listed_twice_is_read_once() {
    let mut db = open_in_memory().expect("db");
    let own = seed_account(&db);
    let info = add_info(&mut db, own);
    let session = shared_session(&[("Shared/info", None), ("Shared/info/INBOX", None)]);
    let folders = roles(&session, &db, info).await;
    assert_eq!(folders.len(), 1);
    assert_eq!(
        folders[0],
        ("Shared/info/INBOX".to_owned(), "\\Inbox".to_owned())
    );

    // Without access nothing is forgotten.
    let id = AccountId::try_from(info).expect("id");
    let gone = sync_folder_list(&shared_session(&[]), &db, id, &CancellationToken::new()).await;
    assert_eq!(gone.err(), Some(AppError::Unavailable));
    let kept = folder_repo::list_folders(&db, info).expect("folders");
    assert_eq!(kept.len(), 1);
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
        None,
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
        None,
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

/// The PUBLIC `ImapSyncEngineHandle::sync` over a real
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
        .sync_with_priority(
            FolderId::try_from(folder_id).expect("fid"),
            SyncPriority::Normal,
            &CancellationToken::new(),
        )
        .await
        .expect("public sync_with_priority must succeed");

    let count: i64 = db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM messages WHERE folder_id = ?1",
                [folder_id],
                |r| r.get(0),
            )?)
        })
        .expect("count");
    assert_eq!(count, 2, "both envelopes must be committed durably");
    let uidnext: Option<i64> = db
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT uidnext FROM folders WHERE id = ?1",
                [folder_id],
                |r| r.get(0),
            )?)
        })
        .expect("uidnext");
    assert_eq!(uidnext, Some(3));
}

/// No-change sync on a QRESYNC + CONDSTORE server MUST do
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
    engine
        .sync_with_priority(fid, SyncPriority::Normal, &CancellationToken::new())
        .await
        .expect("first sync");
    assert_eq!(
        session.fetch_envelopes_calls.load(Ordering::SeqCst),
        1,
        "first sync of 200 messages must not double-fetch"
    );

    // Second (no-change) sync on QRESYNC+CONDSTORE server: ZERO envelope fetches.
    engine
        .sync_with_priority(fid, SyncPriority::Normal, &CancellationToken::new())
        .await
        .expect("second sync");
    assert_eq!(
        session.fetch_envelopes_calls.load(Ordering::SeqCst),
        1,
        "no-change QRESYNC sync must perform ZERO envelope window fetches"
    );
}

/// Expunge reconciliation without QRESYNC must cover the FULL stored UID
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
        .sync_with_priority(
            FolderId::try_from(folder_id).expect("fid"),
            SyncPriority::Normal,
            &CancellationToken::new(),
        )
        .await
        .expect("sync");

    let remaining: Vec<i64> = db
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT uid FROM messages WHERE folder_id = ?1")?;
            Ok(stmt
                .query_map([folder_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .expect("remaining");
    assert_eq!(remaining, vec![700], "old expunged UID 5 must be removed");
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
                None,
                &cancel,
                &cancel
            )
            .await
            .is_err()
        );
        let state: (i64, i64) = db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT uidnext,(SELECT COUNT(*) FROM messages) FROM folders WHERE id=?1",
                    [f],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?)
            })
            .expect("state");
        assert_eq!(state, (2, 1));
    }
}

#[tokio::test]
async fn first_sync_reads_only_the_chosen_period() {
    let conn = open_in_memory().expect("db");
    let account = seed_account(&conn);
    conn.execute(
        "INSERT INTO folders(account_id,path,special_use,sync_mode)
         VALUES(?1,'INBOX','\\Inbox','full')",
        [account],
    )
    .expect("folder");
    let folder = conn.last_insert_rowid();
    let mut session = MockSession::with_status(MailboxStatus {
        uidvalidity: 1,
        uidnext: 1_001,
        highest_modseq: None,
        exists: 1_000,
        condstore: false,
        qresync: false,
    });
    session.first_recent = Some(400);
    for uid in 1..=1_000 {
        session.add_envelope(ImapEnvelope {
            uid,
            message_id: Some(format!("<m{uid}@x>")),
            ..Default::default()
        });
    }
    let db = Arc::new(DbHandle::from_connection(conn));
    let cancel = CancellationToken::new();
    for _ in 0..2 {
        sync_folder(
            &session,
            &db,
            AccountId::try_from(account).expect("id"),
            FolderId::try_from(folder).expect("id"),
            Some(1_000),
            &cancel,
            &CancellationToken::new(),
        )
        .await
        .expect("sync");
        let stored: (i64, i64, i64, i64) = db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT count(*), min(uid), max(uid), (SELECT uidnext FROM folders)
                     FROM messages",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?)
            })
            .expect("read");
        assert_eq!(stored, (601, 400, 1_000, 1_001));
    }
}
