//! A daily copy of everything that no server has, and the way back from a
//! damaged database.
//!
//! The copy is a complete database of its own, encrypted with the same key. It
//! only leaves out what the next sync fetches again: mail texts and the search
//! indexes. Two generations are kept. A damaged database is moved aside and
//! never deleted.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::{DbError, DbHandle, DbKey, DbPool, Result, cipher, migrate};

/// Tables that are filled again from the server. Any other table is copied, so
/// that a new one is safe without a change here.
const REFETCHED: [&str; 8] = [
    "attachment_queue",
    "attachment_texts",
    "message_bodies",
    "message_header_details",
    "message_security",
    "message_embedding_state",
    "message_vectors",
    "mail_threat_checks",
];

/// Only one copy is written at a time.
static WRITING: Mutex<()> = Mutex::new(());

/// What was done about a damaged database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// When the copy was made.
    pub copied_at: SystemTime,
    /// Where the damaged file lies now, if there was one.
    pub damaged: Option<PathBuf>,
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

fn latest(path: &Path) -> PathBuf {
    beside(path, ".safety")
}

fn previous(path: &Path) -> PathBuf {
    beside(path, ".safety-old")
}

/// Exists while a check has found damage. The next start repairs it.
fn marker(path: &Path) -> PathBuf {
    beside(path, ".needs-repair")
}

impl DbError {
    /// Whether the file itself is broken, not only one operation.
    pub fn is_damage(&self) -> bool {
        match self {
            Self::Damaged => true,
            Self::Sql(rusqlite::Error::SqliteFailure(error, _)) => matches!(
                error.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            ),
            _ => false,
        }
    }
}

/// Makes the folder entry of a renamed file durable.
fn sync_folder(path: &Path) -> Result<()> {
    File::open(path.parent().ok_or(DbError::Backup)?)?.sync_all()?;
    Ok(())
}

fn check(db: &Connection) -> Result<()> {
    let result: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if result == "ok" {
        Ok(())
    } else {
        Err(DbError::Damaged)
    }
}

fn strings(db: &Connection, sql: &str) -> Result<Vec<String>> {
    let rows = db
        .prepare(sql)?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Replaces the rows of one table with those of the attached database.
fn copy_table(db: &Connection, table: &str) -> Result<()> {
    let columns: String = db.query_row(
        "SELECT group_concat('\"' || name || '\"') FROM pragma_table_info(?1)",
        [table],
        |row| row.get(0),
    )?;
    db.execute_batch(&format!(
        "DELETE FROM main.\"{table}\";
         INSERT INTO main.\"{table}\" ({columns}) SELECT {columns} FROM source.\"{table}\";"
    ))?;
    Ok(())
}

/// Copies all tables but [`REFETCHED`] into the empty database `copy`.
fn fill(copy: &mut Connection, source: &Path, key: &DbKey) -> Result<()> {
    copy.pragma_update(None, "foreign_keys", false)?;
    cipher::attach(copy, source, key)?;
    let tx = copy.transaction()?;
    // The rows arrive with what triggers would add.
    let triggers = strings(
        &tx,
        "SELECT sql FROM main.sqlite_schema WHERE type = 'trigger'",
    )?;
    for name in strings(
        &tx,
        "SELECT name FROM main.sqlite_schema WHERE type = 'trigger'",
    )? {
        tx.execute_batch(&format!("DROP TRIGGER main.\"{name}\""))?;
    }
    // Search indexes are virtual tables with shadow tables of their own.
    for table in strings(
        &tx,
        "SELECT name FROM pragma_table_list
         WHERE schema = 'main' AND type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
    )? {
        if !REFETCHED.contains(&table.as_str()) {
            copy_table(&tx, &table)?;
        }
    }
    tx.execute_batch(
        "UPDATE messages SET body_state = 'none', body_attempts = 0;
         DELETE FROM main.sqlite_sequence;
         INSERT INTO main.sqlite_sequence SELECT * FROM source.sqlite_sequence;",
    )?;
    for trigger in triggers {
        tx.execute_batch(&trigger)?;
    }
    if tx.prepare("PRAGMA main.foreign_key_check")?.exists([])? {
        return Err(DbError::Backup);
    }
    tx.commit()?;
    copy.execute_batch("DETACH DATABASE source")?;
    Ok(())
}

/// Builds a file under a fixed name, so that one that a crash left behind is
/// removed the next time, then moves it to `target`.
fn build(part: &Path, target: &Path, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let clear = || {
        for file in [part.to_path_buf(), beside(part, "-journal")] {
            match std::fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    };
    clear()?;
    let built = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(part)
        .map_err(DbError::from)
        .and_then(|file| {
            fill(part)?;
            file.sync_all()?;
            Ok(())
        });
    if let Err(error) = built {
        let _ = clear();
        return Err(error);
    }
    std::fs::rename(part, target)?;
    sync_folder(target)
}

fn save(path: &Path, key: &DbKey) -> Result<()> {
    build(&beside(path, ".safety-new"), &latest(path), |part| {
        let mut copy = cipher::open(part, key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        migrate::run(&mut copy, None)?;
        fill(&mut copy, path, key)?;
        check(&copy)?;
        copy.close().map_err(|(_, error)| error)?;
        // Only now, with the new one complete, the last copy moves back.
        match std::fs::rename(latest(path), previous(path)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    })
}

/// Turns the copy into the new database. What the damaged one still gives
/// away is newer and wins.
fn rebuild(copy: &Path, damaged: Option<&Path>, key: &DbKey, target: &Path) -> Result<()> {
    std::fs::copy(copy, target)?;
    let mut db = cipher::open(target, key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    check(&db)?;
    migrate::run(&mut db, None)?;
    // The copy doesn't know what went out since it was made. Nothing in it is
    // sent on its own: the user decides about mails, and invitations are only
    // sent for a new change.
    db.execute_batch(
        "UPDATE outbox SET state = 'unknown', last_error = 'restored from a copy'
           WHERE state IN ('pending', 'sending');
         DELETE FROM cal_itip_queue;",
    )?;
    if let Some(damaged) = damaged
        && let Err(error) = salvage(&mut db, damaged, key)
    {
        eprintln!("ferripost: nothing more could be read from the damaged database: {error}");
    }
    check(&db)?;
    db.close().map_err(|(_, error)| error)?;
    Ok(())
}

/// Takes over what the user wrote last. Each group is read completely or left
/// as it is in the copy.
fn salvage(db: &mut Connection, damaged: &Path, key: &DbKey) -> Result<()> {
    db.pragma_update(None, "foreign_keys", false)?;
    cipher::attach(db, damaged, key)?;
    let version: u32 = db.query_row("PRAGMA source.user_version", [], |row| row.get(0))?;
    if version == migrate::LATEST_VERSION {
        for tables in [
            &["drafts", "draft_files"][..],
            &["outbox"],
            &["settings"],
            // The vault only has the secrets for the last version of a key.
            &[
                "pgp_keys_store_own",
                "smime_certs_store_own",
                "vault_seal_generations",
                "vault_pending_deletes",
            ],
            &["pgp_keys_store_peers"],
            &["smime_certs_store_peers"],
            &["tofu_pins"],
        ] {
            let tx = db.transaction()?;
            let taken = tables.iter().try_for_each(|table| copy_table(&tx, table));
            if taken.is_ok() {
                tx.execute(
                    "DELETE FROM outbox WHERE account_id NOT IN (SELECT id FROM accounts)",
                    [],
                )?;
                tx.commit()?;
            }
        }
    }
    db.execute_batch("DETACH DATABASE source")?;
    db.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

fn restore(path: &Path, key: &DbKey) -> Result<Restored> {
    let present = path.metadata().is_ok_and(|file| file.len() > 0);
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let aside = beside(path, &format!(".damaged-{stamp}"));
    let mut last = DbError::Backup;
    for copy in [latest(path), previous(path)] {
        let Ok(copied_at) = copy.metadata().and_then(|file| file.modified()) else {
            continue;
        };
        let restored = build(&beside(path, ".restoring"), path, |part| {
            rebuild(&copy, present.then_some(path), key, part)?;
            if present {
                // The database has a name at every moment. Without one, the
                // next start would begin with an empty one.
                std::fs::hard_link(path, &aside)?;
            }
            // The log belongs to the damaged file and must not reach the new one.
            for log in ["-wal", "-shm"] {
                match std::fs::rename(beside(path, log), beside(&aside, log)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        match restored {
            Ok(()) => {
                let _ = std::fs::remove_file(marker(path));
                return Ok(Restored {
                    copied_at,
                    damaged: present.then_some(aside),
                });
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Whether there is a copy of the database at `path`, even if that is gone.
pub fn has_safety_copy(path: &Path) -> bool {
    latest(path).exists() || previous(path).exists()
}

impl DbHandle {
    /// Like [`Self::open`]. A database that is damaged, or gone although there
    /// is a copy, is restored first.
    pub fn open_or_restore(path: &Path, key: DbKey) -> Result<(Self, Option<Restored>)> {
        cipher::register_vec()?;
        let gone = path.metadata().map_or(true, |file| file.len() == 0);
        let has_copy = has_safety_copy(path);
        let mut restored = None;
        if gone && has_copy {
            // An empty database must not hide that there was one.
            restored = Some(restore(path, &key)?);
        } else if marker(path).exists() {
            // A failed read can also come from a busy or loose disk. Only
            // damage that is still there justifies the older copy.
            let checked = cipher::open(path, &key, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .and_then(|db| check(&db));
            match checked {
                Ok(()) => std::fs::remove_file(marker(path))?,
                Err(error) if error.is_damage() && has_copy => match restore(path, &key) {
                    Ok(done) => restored = Some(done),
                    Err(error) => eprintln!("ferripost: could not repair the database: {error}"),
                },
                Err(_) => {}
            }
        }
        match Self::open(path, DbKey::new(*key)) {
            Err(error) if error.is_damage() && has_copy && restored.is_none() => {
                // With a wrong key the copy can't be read either. Then nothing
                // is touched.
                let restored = restore(path, &key)?;
                Ok((Self::open(path, key)?, Some(restored)))
            }
            opened => Ok((opened?, restored)),
        }
    }

    /// Checks the whole database and makes a new copy. Blocks for a while. On
    /// damage the older copies stay, and the next start restores.
    pub fn save_safety_copy(&self) -> Result<()> {
        let DbPool::Wal { path, key, .. } = &self.pool else {
            return Ok(());
        };
        let _one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        let checked = self.dedicated_connection().and_then(|db| check(&db));
        if checked.as_ref().is_err_and(DbError::is_damage) {
            File::create(marker(path))?.sync_all()?;
        }
        checked?;
        save(path, key)
    }

    /// When the last copy was made.
    pub fn safety_copy_time(&self) -> Option<SystemTime> {
        let DbPool::Wal { path, .. } = &self.pool else {
            return None;
        };
        latest(path).metadata().ok()?.modified().ok()
    }

    /// Makes a new copy and deletes the older one, so that a removed account
    /// is gone from both.
    pub fn renew_safety_copies(&self) -> Result<()> {
        self.save_safety_copy()?;
        if let DbPool::Wal { path, .. } = &self.pool
            && let Err(error) = std::fs::remove_file(previous(path))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "safety_copy_tests.rs"]
mod tests;
