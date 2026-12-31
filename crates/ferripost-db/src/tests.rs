use super::*;
use std::fs;
use vault::{MemoryVault, SecretVault};

#[test]
fn memory_vault_lifecycle() -> std::result::Result<(), vault::VaultError> {
    let v = MemoryVault::default();
    v.put("fixture", Zeroizing::new(vec![0; 8]))?;
    assert_eq!(v.get("fixture")?.map(|s| s.len()), Some(8));
    v.remove("fixture")?;
    assert!(v.get("fixture")?.is_none());
    Ok(())
}

/// Takes migration 068 and the later ones back. Older ones need that first.
const WITHOUT_068: &str = "ALTER TABLE cal_accounts DROP COLUMN provider;
    DROP TABLE mail_templates; DROP VIEW own_addresses; DROP TABLE sender_addresses;
    ALTER TABLE accounts DROP COLUMN login_account_id;
    ALTER TABLE accounts DROP COLUMN shared_root;
    ALTER TABLE accounts DROP COLUMN shared_delimiter;";

/// Takes the migrations since 059 back, so that they can run again.
const WITHOUT_059: &str = "ALTER TABLE folders DROP COLUMN filed_at;
    ALTER TABLE folders DROP COLUMN gone;
    DROP TABLE attachment_words;
    DROP TABLE attachment_texts;
    DROP TABLE attachment_queue;
    DROP TABLE snoozed_messages;
    DROP TABLE message_words;
    DROP TABLE messages_fts;
    CREATE VIRTUAL TABLE messages_fts USING fts5(subject, sender, recipients, body);
    DROP TABLE message_vectors;
    CREATE TABLE message_vecs(message_id INTEGER PRIMARY KEY);
    DROP INDEX idx_ai_jobs_requested;
    ALTER TABLE ai_jobs DROP COLUMN requested;
    DROP TABLE draft_files;
    ALTER TABLE drafts DROP COLUMN mail_json;
    ALTER TABLE drafts DROP COLUMN discarded_at;
    ALTER TABLE drafts DROP COLUMN discarded_from;";

fn fixture_key() -> DbKey {
    Zeroizing::new([42; 32])
}

fn assert_encrypted(path: &Path) -> Result<()> {
    assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
    let plain = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert!(
        plain
            .query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
            .is_err()
    );
    Ok(())
}

#[test]
fn encrypted_roundtrip_requires_correct_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let db = DbHandle::open(&path, fixture_key())?;
    db.write(|tx| Ok(tx.execute("INSERT INTO settings VALUES (?1,?2)", ["fixture", "ok"])?))?;
    drop(db);
    assert_encrypted(&path)?;
    assert!(DbHandle::open(&path, Zeroizing::new([7; 32])).is_err());
    let db = DbHandle::open(&path, fixture_key())?;
    db.read(|conn| {
        let version: String = conn.pragma_query_value(None, "cipher_version", |r| r.get(0))?;
        assert!(version.starts_with("4."));
        let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
        assert_eq!(mode, "wal");
        for (name, value) in [
            ("foreign_keys", 1),
            ("synchronous", 2),
            ("cache_size", -32000),
            ("temp_store", 2),
        ] {
            assert_eq!(
                conn.pragma_query_value(None, name, |r| r.get::<_, i32>(0))?,
                value
            );
        }
        let value: String = conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            ["fixture"],
            |r| r.get(0),
        )?;
        assert_eq!(value, "ok");
        Ok(())
    })
}

#[test]
fn encrypted_backup_precedes_upgrade_and_survives_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let db = DbHandle::open(&path, fixture_key())?;
    db.write(|tx| {
        tx.execute_batch(WITHOUT_068)?;
        tx.execute_batch(WITHOUT_059)?;
        Ok(tx.execute_batch("DROP TABLE cal_occurrence_reply; ALTER TABLE outbox DROP COLUMN planned; PRAGMA user_version=55;")?)
    })?;
    drop(db);
    let db = DbHandle::open(&path, fixture_key())?;
    assert_eq!(
        db.read(|c| Ok(c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?))?,
        migrate::LATEST_VERSION
    );
    let backup = dir.path().join("mail.db.bak-v55");
    assert_encrypted(&backup)?;
    let copy = cipher::open(
        &backup.canonicalize()?,
        &fixture_key(),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert_eq!(migrate::check_version(&copy)?, 55);
    assert!(!copy.table_exists(None, "cal_occurrence_reply")?);
    Ok(())
}

#[test]
fn downgrade_is_refused_and_migration_failure_restores_foreign_keys() -> Result<()> {
    let mut db = open_in_memory()?;
    db.pragma_update(None, "user_version", migrate::LATEST_VERSION + 1)?;
    assert!(matches!(
        migrate::run(&mut db, None),
        Err(DbError::DatabaseTooNew { .. })
    ));
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(WITHOUT_059)?;
    db.execute_batch(
        "PRAGMA user_version=55; DROP TABLE cal_occurrence_reply;
        PRAGMA foreign_keys=OFF;
        INSERT INTO folders(account_id,path) VALUES(999,'fixture');
        PRAGMA foreign_keys=ON;",
    )?;
    assert!(matches!(
        migrate::run(&mut db, None),
        Err(DbError::ForeignKey(56))
    ));
    assert_eq!(migrate::check_version(&db)?, 55);
    assert!(!db.table_exists(None, "cal_occurrence_reply")?);
    assert!(db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))?);
    Ok(())
}

#[test]
fn migration_057_defaults_ai_to_local_ollama_and_apple_dictation() -> Result<()> {
    let db = open_in_memory()?;
    let get = |key: &str| -> Result<Option<String>> {
        let mut stmt = db.prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = stmt.query([key])?;
        Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
    };
    assert_eq!(get("ai.triageProfile")?.as_deref(), Some("ollama"));
    assert_eq!(get("ai.draftProfile")?.as_deref(), Some("ollama"));
    assert_eq!(get("ai.sttProfile")?.as_deref(), Some("apple"));
    let first_profile: String = db.query_row(
        "SELECT id FROM ai_profiles ORDER BY sort_order ASC, created_at ASC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(first_profile, "ollama");
    Ok(())
}

#[test]
fn wal_readers_see_only_committed_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = DbHandle::open(&dir.path().join("mail.db"), fixture_key())?;
    let count = || {
        db.read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM settings WHERE key=?1",
                ["fixture"],
                |r| r.get::<_, i64>(0),
            )?)
        })
    };
    db.write(|tx| {
        tx.execute("INSERT INTO settings VALUES (?1,?2)", ["fixture", "ok"])?;
        assert_eq!(count().expect("concurrent read"), 0);
        Ok(())
    })?;
    assert_eq!(count()?, 1);
    Ok(())
}

/// The new mail was a setting with a shortened text, and drafts of joined
/// threads lay in a table that nothing showed.
#[test]
fn migration_060_keeps_old_mail_searchable() -> Result<()> {
    let mut db = open_in_memory()?;
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(WITHOUT_059)?;
    db.execute_batch(
        "PRAGMA user_version=59; ALTER TABLE outbox DROP COLUMN planned;
        INSERT INTO messages_fts(rowid, subject, sender, recipients, body)
          VALUES(7, 'Wintergarten', 'Lena', 'Jonas', 'Die Heizung fehlt noch');
        CREATE TABLE draft_files(id INTEGER);",
    )?;
    migrate::run(&mut db, None)?;
    for (table, text) in [("message_words", "heizung"), ("messages_fts", "ntergart")] {
        let sql = format!("SELECT rowid FROM {table} WHERE {table} MATCH ?1");
        let found: i64 = db.query_row(&sql, [text], |row| row.get(0))?;
        assert_eq!(found, 7, "{table}");
    }
    Ok(())
}

#[test]
fn migration_059_brings_every_old_draft_along() -> Result<()> {
    let mut db = open_in_memory()?;
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(WITHOUT_059)?;
    db.execute_batch(
        r#"PRAGMA user_version=58; ALTER TABLE outbox DROP COLUMN planned;
        INSERT INTO settings VALUES('compose.draft',
          '{"accountId":7,"to":["a@example.invalid"],"subject":"Plan","body":"short","html":""}');
        INSERT INTO drafts(thread_key,text,html,updated_at) VALUES
          ('new','the whole text','<p>the whole text</p>',5),
          ('thread-1','an answer','',6);
        CREATE TABLE draft_conflicts(id INTEGER PRIMARY KEY, thread_key TEXT,
          original_thread_key TEXT, display_name TEXT, subject TEXT, text TEXT, html TEXT,
          updated_at INTEGER, merged_at INTEGER);
        INSERT INTO draft_conflicts VALUES(1,'thread-1','old','Lena','Trip','lost text','',4,6);"#,
    )?;
    migrate::run(&mut db, None)?;

    let new = repos::get_draft(&db, "new")?.expect("the new mail");
    assert_eq!(
        (new.text.as_str(), new.subject.as_deref()),
        ("the whole text", Some("Plan"))
    );
    let mail: serde_json::Value = serde_json::from_str(&new.mail_json.expect("mail"))?;
    assert_eq!(mail["to"][0], "a@example.invalid");
    assert!(mail.get("body").is_none());
    assert_eq!(repos::get_setting(&db, "compose.draft")?, None);

    let texts: Vec<String> = repos::list_drafts(&db)?
        .into_iter()
        .map(|d| d.text)
        .collect();
    assert_eq!(texts, ["an answer", "the whole text", "lost text"]);
    Ok(())
}

/// A panic while saving must not stop every later save.
#[test]
fn saving_works_again_after_a_panic_in_a_write() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = DbHandle::open(&dir.path().join("mail.db"), fixture_key())?;
    let put = |tx: &Transaction<'_>, value: &str| {
        tx.execute(
            "INSERT OR REPLACE INTO settings VALUES('fixture', ?1)",
            [value],
        )
    };
    for relaxed in [false, true] {
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let broken = |tx: &Transaction<'_>| -> Result<()> {
                put(tx, "half")?;
                panic!("synthetic")
            };
            if relaxed {
                db.write_refetchable(broken)
            } else {
                db.write_err(broken)
            }
        }));
        assert!(crashed.is_err());
        let stored = db.read_err(|conn| repos::get_setting(conn, "fixture"))?;
        assert_eq!(stored, None, "half a write is undone");
    }
    db.write(|tx| Ok(put(tx, "whole")?))?;
    assert_eq!(
        db.read_err(|conn| repos::get_setting(conn, "fixture"))?
            .as_deref(),
        Some("whole")
    );
    let mode: i64 = db
        .writer()
        .pragma_query_value(None, "synchronous", |row| row.get(0))?;
    assert_eq!(mode, 2, "commits are durable again");
    Ok(())
}

/// What went wrong reaches the caller, not only that something did.
#[test]
fn the_reason_of_a_failure_survives_the_transaction() {
    let db = DbHandle::open_in_memory().expect("db");
    let written = db.write(|tx| -> Result<()> {
        repos::set_setting(tx, "fixture", "half")?;
        Err(DbError::NotFound("event"))
    });
    assert!(matches!(written, Err(DbError::NotFound("event"))));
    let stored = db.read(|conn| repos::get_setting(conn, "fixture"));
    assert_eq!(stored.expect("read"), None, "half a write is undone");
    let broken = db.read(|_| Ok(serde_json::from_str::<i64>("{")?));
    assert!(matches!(broken, Err(DbError::Json(_))));
}

/// The size limit of a database fails like a full disk does.
#[test]
fn a_full_disk_is_noticed_and_nothing_is_lost() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = DbHandle::open(&dir.path().join("mail.db"), fixture_key())?;
    db.write(|tx| repos::set_setting(tx, "fixture", "saved"))?;
    let limit = |pages: i64| {
        let limited = db
            .writer()
            .query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()));
        limited.expect("limit");
    };
    limit(1);
    let long = "x".repeat(200_000);
    for relaxed in [false, true] {
        let write = |tx: &Transaction<'_>| repos::set_setting(tx, "fixture", &long);
        let written = if relaxed {
            db.write_refetchable(write)
        } else {
            db.write(write)
        };
        assert!(written.is_err());
        assert!(db.disk_full());
        let failure = db.last_failure().expect("failure").to_string();
        assert!(
            failure.contains("full") && !failure.contains("xx"),
            "{failure}"
        );
    }
    let stored = db.read(|conn| repos::get_setting(conn, "fixture"))?;
    assert_eq!(stored.as_deref(), Some("saved"));
    assert!(db.disk_full(), "reading makes no room");

    limit(1_000_000);
    db.write(|tx| repos::set_setting(tx, "fixture", &long))?;
    assert!(!db.disk_full());
    Ok(())
}

/// The error log names the cause, although callers turn it into their own type.
#[test]
fn the_last_failure_says_what_sqlite_said() {
    let db = DbHandle::open_in_memory().expect("db");
    let sql = |sql: &'static str| {
        db.read_err::<(), DbError>(|conn| Ok(conn.query_row(sql, [], |_| Ok(()))?))
    };
    assert!(sql("SELECT 1 FROM missing").is_err());
    let failure = db.last_failure().expect("failure").to_string();
    assert!(failure.contains("no such table"), "{failure}");
    let own = db.write(|_| -> Result<()> { Err(DbError::NotFound("event")) });
    assert!(own.is_err());
    assert_eq!(db.last_failure(), None, "not a failure of SQLite");
    assert!(!db.disk_full());
}

/// Tables that the code made on first use are taken over with their rows.
#[test]
fn migration_061_keeps_the_keys_that_are_there() -> Result<()> {
    let mut db = open_in_memory()?;
    let own_key = "INSERT INTO pgp_keys_store_own
        VALUES('F', NULL, '[]', 0, NULL, NULL, 'public', 'generated', x'00', 3)";
    db.execute_batch(own_key)?;
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(
        "ALTER TABLE folders DROP COLUMN filed_at; ALTER TABLE folders DROP COLUMN gone;
         DROP TABLE attachment_words; DROP TABLE attachment_texts; DROP TABLE attachment_queue;
         DROP TABLE snoozed_messages; DROP TABLE tofu_pins;
         ALTER TABLE outbox DROP COLUMN planned; PRAGMA user_version=60;",
    )?;
    migrate::run(&mut db, None)?;
    let version: i64 = db.query_row("SELECT seal_version FROM pgp_keys_store_own", [], |row| {
        row.get(0)
    })?;
    assert_eq!(version, 3);
    assert!(db.table_exists(None, "tofu_pins")?);
    Ok(())
}

#[test]
fn migration_064_queues_mail_that_is_there_already() -> Result<()> {
    let mut db = open_in_memory()?;
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(
        "ALTER TABLE folders DROP COLUMN filed_at; ALTER TABLE folders DROP COLUMN gone;
         DROP TABLE attachment_words; DROP TABLE attachment_texts; DROP TABLE attachment_queue;
         PRAGMA user_version=63;
         INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
           VALUES(1,'a','a@example.invalid','imap','password','h',993,'h',465,0);
         INSERT INTO folders(id,account_id,path) VALUES(1,1,'INBOX');
         INSERT INTO messages(id,account_id,folder_id,uid,thread_key,body_state)
           VALUES(5,1,1,1,'t','full'),(6,1,1,2,'u','full');
         INSERT INTO attachments(message_id,part_id,filename,mime_type)
           VALUES(5,'0.1','a.pdf',NULL),(5,'0.2','b.pdf',NULL),(6,'0.1','c.png','image/png');",
    )?;
    migrate::run(&mut db, None)?;
    let queued: i64 = db.query_row("SELECT message_id FROM attachment_queue", [], |row| {
        row.get(0)
    })?;
    assert_eq!(queued, 5);
    Ok(())
}

#[test]
fn migration_065_queues_only_pdf_files_that_had_no_text() -> Result<()> {
    let mut db = open_in_memory()?;
    db.execute_batch(WITHOUT_068)?;
    db.execute_batch(
        "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
           VALUES(1,'a','a@example.invalid','imap','password','h',993,'h',465,0);
         INSERT INTO folders(id,account_id,path) VALUES(1,1,'INBOX');
         INSERT INTO messages(id,account_id,folder_id,uid,thread_key,body_state)
           VALUES(5,1,1,1,'t','full'),(6,1,1,2,'u','full'),(7,1,1,3,'v','full'),(8,1,1,4,'w','full');
         INSERT INTO attachments(id,message_id,part_id,filename,mime_type)
           VALUES(1,5,'0.1','Scan.PDF',NULL),(2,6,'0.1','read.pdf',NULL),(3,7,'0.1','c.docx',NULL),
                 (4,8,'0.1',NULL,'application/pdf');
         INSERT INTO attachment_texts(attachment_id,text) VALUES(2,'text');
         INSERT INTO attachment_queue(message_id,attempts) VALUES(8,2);
         ALTER TABLE folders DROP COLUMN filed_at; ALTER TABLE folders DROP COLUMN gone;
         PRAGMA user_version=64;",
    )?;
    migrate::run(&mut db, None)?;
    let queued: String = db.query_row(
        "SELECT group_concat(message_id || ':' || attempts, ' ' ORDER BY message_id)
         FROM attachment_queue",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(queued, "5:0 8:2");
    Ok(())
}

/// The names and texts of everything that belongs to the table of mails.
fn mail_schema(db: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = db.prepare(
        "SELECT name, sql FROM sqlite_schema
         WHERE sql IS NOT NULL AND type IN ('index', 'trigger')
           AND (tbl_name = 'messages' OR sql LIKE '%messages%')
         ORDER BY name",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[test]
fn migration_067_keeps_every_mail_and_never_gives_an_id_out_twice() -> Result<()> {
    // The database as it was before, from its own migrations.
    let mut db = rusqlite::Connection::open_in_memory()?;
    migrate::run_to(&mut db, 66)?;
    db.execute_batch(
        "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
           VALUES(1,'a','a@example.invalid','imap','password','h',993,'h',465,0);
         INSERT INTO folders(id,account_id,path,special_use) VALUES(1,1,'INBOX','\\Inbox');
         INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_addr,flagged,
                              snippet,body_state,body_attempts,list_unsubscribe_url)
           VALUES(5,1,1,1,'t','One','ann@example.invalid',1,'text','full',2,'https://x.invalid'),
                 (9,1,1,2,'u','Two','ann@example.invalid',0,NULL,'none',0,NULL);
         INSERT INTO message_bodies(message_id,text_plain) VALUES(5,'the text');",
    )?;
    let columns = "SELECT group_concat(quote(m.id) || quote(uid) || quote(subject) || quote(flagged)
        || quote(snippet) || quote(body_state) || quote(body_attempts) || quote(list_unsubscribe_url)
        || quote(b.text_plain), ' ')
        FROM messages m LEFT JOIN message_bodies b ON b.message_id = m.id";
    let received = "SELECT received_count FROM contact_stats WHERE addr = 'ann@example.invalid'";
    let rows = |db: &Connection| db.query_row(columns, [], |row| row.get::<_, String>(0));
    let count = |db: &Connection| db.query_row(received, [], |row| row.get::<_, i64>(0));
    let (mails, schema) = (rows(&db)?, mail_schema(&db)?);
    assert_eq!(count(&db)?, 2);

    migrate::run(&mut db, None)?;
    assert_eq!(rows(&db)?, mails);
    assert_eq!(
        mail_schema(&db)?,
        schema,
        "indexes and triggers are all back"
    );
    assert_eq!(count(&db)?, 2, "copying is not receiving");

    db.execute("DELETE FROM messages WHERE id = 9", [])?;
    db.execute(
        "INSERT INTO messages(account_id,folder_id,uid,thread_key) VALUES(1,1,3,'v')",
        [],
    )?;
    assert_eq!(db.last_insert_rowid(), 10, "9 belongs to the deleted mail");
    Ok(())
}

#[test]
fn migration_070_reads_only_closed_openpgp_mail_again() -> Result<()> {
    let mut db = rusqlite::Connection::open_in_memory()?;
    migrate::run_to(&mut db, 69)?;
    db.execute_batch(
        "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,
                              smtp_host,smtp_port,created_at)
           VALUES(1,'a','a@example.invalid','imap','password','h',993,'h',465,0);
         INSERT INTO folders(id,account_id,path) VALUES(1,1,'INBOX');
         INSERT INTO messages(id,account_id,folder_id,uid,thread_key,body_state,body_attempts)
           VALUES(1,1,1,1,'t','full',3),(2,1,1,2,'t','full',3),(3,1,1,3,'t','full',3),
                 (4,1,1,4,'t','full',3),(5,1,1,5,'t','full',3);
         INSERT INTO message_security(message_id,format,encrypted,decryption,checked_at)
           VALUES(1,'pgp-mime',1,'failed',0),(2,'inline',1,'failed',0),(3,'pgp-mime',1,'ok',0),
                 (4,'smime',1,'failed',0);",
    )?;
    migrate::run(&mut db, None)?;
    let queued: String = db.query_row(
        "SELECT group_concat(id, ' ') FROM
           (SELECT id FROM messages WHERE body_state = 'none' AND body_attempts = 0 ORDER BY id)",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(queued, "1 2");
    Ok(())
}
