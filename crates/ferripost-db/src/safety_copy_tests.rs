use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::*;
use crate::repos::{self, OutboxState};

const KEY: [u8; 32] = [7; 32];

fn key() -> DbKey {
    DbKey::new(KEY)
}

fn open(path: &Path) -> (DbHandle, Option<Restored>) {
    DbHandle::open_or_restore(path, key()).expect("open")
}

/// A mailbox with a mail, drafts and a mail that waits in the outbox.
fn seeded() -> (TempDir, PathBuf, DbHandle) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().canonicalize().expect("path").join("mail.sqlite");
    let (db, restored) = open(&path);
    assert_eq!(restored, None);
    db.write(|tx| {
        Ok(tx.execute_batch(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
               VALUES(4,'a','a@example.invalid','imap','password','localhost',993,'localhost',465,0);
             INSERT INTO folders(id,account_id,path) VALUES(9,4,'INBOX');
             INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_addr,date,body_state,body_attempts)
               VALUES(77,4,9,1,'t','Hello','b@example.invalid',5,'full',2);
             INSERT INTO message_bodies VALUES(77,'the text',NULL);
             INSERT INTO followups(message_id, thread_key) VALUES(77,'t');
             INSERT INTO settings VALUES('compose.undoSeconds','9')
               ON CONFLICT(key) DO UPDATE SET value = '9';",
        )?)
    })
    .expect("seed");
    write_draft(&db, "before the copy");
    db.write_err(|tx| repos::enqueue_outbox(tx, 4, "{}", 1, "<a@b>"))
        .expect("queued");
    (dir, path, db)
}

fn write_draft(db: &DbHandle, text: &str) {
    db.write_err(|tx| {
        repos::upsert_draft(tx, "new", text, "", 1)?;
        repos::set_draft_files(tx, "new", [("k", "f", "x/y", &b"file"[..])].into_iter())
    })
    .expect("draft");
}

fn draft(db: &DbHandle) -> Option<String> {
    let draft = db.read_err(|c| repos::get_draft(c, "new")).expect("read");
    draft.map(|draft| draft.text)
}

/// Every row of every table, to compare databases.
fn contents(db: &DbHandle, tables: &[String]) -> Vec<String> {
    let mut all = Vec::new();
    db.read(|c| {
        for table in tables {
            let mut statement = c.prepare(&format!("SELECT * FROM \"{table}\""))?;
            let columns = statement.column_count();
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let values = (0..columns)
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                all.push(format!("{table} {values:?}"));
            }
        }
        Ok(())
    })
    .expect("contents");
    all
}

/// Overwrites part of the file, as a broken disk would.
fn damage(path: &Path, from: u64, length: usize) {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("file");
    file.seek(SeekFrom::Start(from)).expect("seek");
    file.write_all(&vec![0xAA; length]).expect("damage");
}

fn damaged_files(path: &Path) -> usize {
    let folder = std::fs::read_dir(path.parent().expect("folder")).expect("folder");
    let names = folder.map(|entry| entry.expect("entry").file_name());
    names
        .filter(|name| name.to_string_lossy().contains(".damaged-"))
        .count()
}

#[test]
fn the_copy_holds_everything_but_what_the_server_has() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("saved");
    let tables = db
        .read_err(|c| strings(c, "SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND name NOT IN ('sqlite_schema','sqlite_sequence','messages')"))
        .expect("tables");
    let kept: Vec<String> = tables
        .into_iter()
        .filter(|table| !REFETCHED.contains(&table.as_str()))
        .collect();
    let copy = DbHandle::open(&latest(&path), key()).expect("a database of its own");
    let wanted = contents(&db, &kept);
    assert!(wanted.len() > 5);
    assert_eq!(contents(&copy, &kept), wanted);
    let body: (String, i64, i64) = copy
        .read(|c| {
            Ok(c.query_row(
                "SELECT body_state, body_attempts, (SELECT count(*) FROM message_bodies) FROM messages",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .expect("message");
    assert_eq!(body, ("none".to_owned(), 0, 0), "fetched again");
    // The copy keeps the triggers of the schema.
    let triggers = |db: &DbHandle| {
        db.read_err(|c| {
            strings(
                c,
                "SELECT sql FROM sqlite_schema WHERE type='trigger' ORDER BY name",
            )
        })
        .expect("triggers")
    };
    assert_eq!(triggers(&copy), triggers(&db));
}

#[test]
fn an_unreadable_database_is_replaced_and_kept() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("saved");
    write_draft(&db, "after the copy");
    drop(db);
    damage(&path, 0, 4096);
    let (db, restored) = open(&path);
    let restored = restored.expect("restored");
    assert!(restored.damaged.expect("kept").exists());
    assert_eq!(draft(&db).as_deref(), Some("before the copy"));
    // The copy can't know whether this mail went out since.
    let row = db.read_err(|c| repos::get_outbox(c, 1)).expect("read");
    assert_eq!(row.expect("row").state, OutboxState::Unknown);
    drop(db);
    assert_eq!(open(&path).1, None, "only once");
}

#[test]
fn damage_deep_in_the_file_is_found_and_newer_drafts_survive() {
    let (_dir, path, db) = seeded();
    // Mail texts fill most of the file.
    db.write(|tx| {
        Ok(tx.execute(
            "UPDATE message_bodies SET text_plain = ?1",
            ["x".repeat(4_000_000)],
        )?)
    })
    .expect("big mail");
    db.save_safety_copy().expect("saved");
    write_draft(&db, "after the copy");
    db.write_err(|tx| repos::mark_outbox_unknown(tx, 1, "").map(|_| ()))
        .expect("nothing to do");
    drop(db);
    damage(&path, 2_000_000, 4096);

    let (db, restored) = open(&path);
    assert_eq!(restored, None, "opening doesn't notice it");
    let age = db.safety_copy_time().expect("a copy").elapsed();
    assert!(age.is_ok_and(|age| age.as_secs() < 60));
    let error = db.save_safety_copy().expect_err("the check notices it");
    assert!(error.is_damage(), "{error}");
    drop(db);

    let (db, restored) = open(&path);
    assert!(restored.is_some());
    assert_eq!(draft(&db).as_deref(), Some("after the copy"));
    let files = db
        .read_err(|c| repos::draft_files(c, "new"))
        .expect("files");
    assert_eq!(files.len(), 1);
    // The outbox was readable, so this mail is known to wait.
    let row = db.read_err(|c| repos::get_outbox(c, 1)).expect("read");
    assert_eq!(row.expect("row").state, OutboxState::Pending);
    db.save_safety_copy().expect("sound again");
    assert_eq!(damaged_files(&path), 1);
}

#[test]
fn a_missing_or_emptied_database_never_becomes_a_new_one() {
    for emptied in [false, true] {
        let (_dir, path, db) = seeded();
        db.save_safety_copy().expect("saved");
        drop(db);
        if emptied {
            std::fs::write(&path, b"").expect("emptied");
        } else {
            std::fs::remove_file(&path).expect("removed");
        }
        let (db, restored) = open(&path);
        assert_eq!(restored.expect("restored").damaged, None);
        assert_eq!(draft(&db).as_deref(), Some("before the copy"));
    }
}

#[test]
fn a_damaged_copy_falls_back_to_the_older_one() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("first");
    write_draft(&db, "second");
    db.save_safety_copy().expect("second");
    drop(db);
    damage(&latest(&path), 0, 4096);
    damage(&path, 0, 4096);
    assert_eq!(draft(&open(&path).0).as_deref(), Some("before the copy"));
}

#[test]
fn a_wrong_key_touches_nothing() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("saved");
    drop(db);
    let before = std::fs::read(&path).expect("file");
    assert!(DbHandle::open_or_restore(&path, DbKey::new([8; 32])).is_err());
    assert_eq!(std::fs::read(&path).expect("file"), before);
    assert_eq!(damaged_files(&path), 0);
    assert_eq!(draft(&open(&path).0).as_deref(), Some("before the copy"));
}

#[test]
fn a_removed_account_leaves_no_copy_behind() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("first");
    db.save_safety_copy().expect("second");
    db.write_err(|tx| repos::delete_account_tx(tx, 4))
        .expect("deleted");
    db.renew_safety_copies().expect("renewed");
    assert!(!previous(&path).exists());
    db.renew_safety_copies().expect("nothing older to delete");
    std::fs::remove_file(latest(&path)).expect("removed");
    db.renew_safety_copies().expect("the first copy");
    let copy = DbHandle::open(&latest(&path), key()).expect("copy");
    let accounts =
        db.read(|c| Ok(c.query_row("SELECT count(*) FROM accounts", [], |r| r.get::<_, i64>(0))?));
    assert_eq!(accounts.expect("count"), 0_i64);
    let mails = copy
        .read(|c| Ok(c.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0))?));
    assert_eq!(mails.expect("count"), 0_i64);
}

#[test]
fn a_sound_database_is_never_replaced() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("saved");
    write_draft(&db, "after the copy");
    drop(db);
    std::fs::write(marker(&path), b"").expect("marker");
    let (db, restored) = open(&path);
    assert_eq!(restored, None);
    assert_eq!(draft(&db).as_deref(), Some("after the copy"));
    assert!(!marker(&path).exists());
}

#[test]
fn closing_leaves_one_complete_file() {
    let (_dir, path, db) = seeded();
    drop(db);
    assert!(!beside(&path, "-wal").exists());
}

/// A full disk refuses the new text and keeps the old one.
#[test]
fn a_full_disk_loses_nothing_that_was_saved() {
    let (_dir, path, db) = seeded();
    let limit = |db: &DbHandle, extra: Option<i64>| {
        db.write(|tx| {
            let pages: i64 = tx.query_row("PRAGMA page_count", [], |row| row.get(0))?;
            let limit = extra.map_or(1_000_000_000, |extra| pages + extra);
            Ok(tx.query_row(&format!("PRAGMA max_page_count = {limit}"), [], |_| Ok(()))?)
        })
        .expect("limit");
    };
    limit(&db, Some(20));
    let long = |number: usize| format!("{number} {}", "x".repeat(number * 5_000));
    let save = |number| {
        db.write_err(|tx| repos::upsert_draft(tx, "new", &long(number), "", 1).map(|_| ()))
    };
    let mut saved = 0;
    while save(saved + 1).is_ok() {
        saved += 1;
        assert!(saved < 100, "the limit has no effect");
    }
    assert!(saved > 0);
    assert_eq!(draft(&db), Some(long(saved)));
    drop(db);
    let (db, restored) = open(&path);
    assert_eq!(restored, None, "a full disk is no damage");
    assert_eq!(draft(&db), Some(long(saved)));
    db.save_safety_copy().expect("sound");
}

/// An older app must not put its older copy over the storage of a newer one.
#[test]
fn a_newer_database_is_no_damage() {
    let (_dir, path, db) = seeded();
    db.save_safety_copy().expect("saved");
    write_draft(&db, "after the copy");
    let set = |version: u32| {
        let file = cipher::open(&path, &key(), OpenFlags::SQLITE_OPEN_READ_WRITE).expect("file");
        file.pragma_update(None, "user_version", version)
            .expect("version");
    };
    drop(db);
    set(migrate::LATEST_VERSION + 1);
    let opened = DbHandle::open_or_restore(&path, key());
    assert!(matches!(opened, Err(DbError::DatabaseTooNew { .. })));
    assert_eq!(damaged_files(&path), 0);
    set(migrate::LATEST_VERSION);
    assert_eq!(draft(&open(&path).0).as_deref(), Some("after the copy"));
}

#[test]
fn private_keys_survive_a_damaged_database() {
    let sealed = |db: &DbHandle| -> Option<i64> {
        let version = "SELECT max(seal_version) FROM pgp_keys_store_own";
        db.read(|c| Ok(c.query_row(version, [], |row| row.get(0))?))
            .expect("version")
    };
    let put = |db: &DbHandle, version: i64| {
        let sql = "INSERT OR REPLACE INTO pgp_keys_store_own
            VALUES('F', NULL, '[]', 0, NULL, NULL, 'public', 'generated', x'00', ?1)";
        db.write(|tx| Ok(tx.execute(sql, [version])?)).expect("key");
    };
    // Nothing of the damaged file can be read.
    let (_dir, path, db) = seeded();
    put(&db, 1);
    db.save_safety_copy().expect("saved");
    drop(db);
    damage(&path, 0, 4096);
    assert_eq!(sealed(&open(&path).0), Some(1));

    // The key was sealed anew after the copy, and only a mail is damaged.
    let (_dir, path, db) = seeded();
    db.write(|tx| {
        let long = "x".repeat(4_000_000);
        Ok(tx.execute("UPDATE message_bodies SET text_plain = ?1", [long])?)
    })
    .expect("big mail");
    put(&db, 1);
    db.save_safety_copy().expect("saved");
    put(&db, 2);
    drop(db);
    damage(&path, 2_000_000, 4096);
    let (db, _) = open(&path);
    db.save_safety_copy().expect_err("the check notices it");
    drop(db);
    assert_eq!(sealed(&open(&path).0), Some(2));
}
