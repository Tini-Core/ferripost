//! What the user is writing (migrations 015 + 059).
//!
//! A draft leaves this table in two ways only: its mail goes to the outbox,
//! or it was discarded and nobody asked for it back within
//! [`DISCARDED_RETENTION_MS`].

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// The draft of the new mail that is open in the compose view.
pub const NEW_MAIL_KEY: &str = "new";
/// How long a discarded draft can be brought back.
pub const DISCARDED_RETENTION_MS: i64 = 30 * 24 * 3_600_000;

/// A saved draft: one per thread, and any number of new mails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRecord {
    pub thread_key: String,
    pub display_name: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub html: String,
    pub updated_at: i64,
    /// Recipients and options as the composer stores them.
    pub mail_json: Option<String>,
}

impl DraftRecord {
    /// Whether this is a new mail and not an answer in a thread.
    pub fn is_new_mail(&self) -> bool {
        is_new_mail_key(&self.thread_key)
    }
}

pub fn is_new_mail_key(key: &str) -> bool {
    key == NEW_MAIL_KEY || key.starts_with("new:")
}

/// A file attached to a draft.
#[derive(Clone, PartialEq, Eq)]
pub struct DraftFile {
    pub key: String,
    pub filename: String,
    pub mime_type: String,
    pub content: Vec<u8>,
}

/// Save (upsert) the text of a draft. Display name and subject are copied from
/// the thread's newest message so Ferris bar can label drafts of archived
/// threads.
pub fn upsert_draft(
    db: &Connection,
    thread_key: &str,
    text: &str,
    html: &str,
    updated_at: i64,
) -> Result<()> {
    let from_name: Option<String> = db
        .query_row(
            "SELECT from_name FROM messages
             WHERE thread_key = ?1 AND from_name IS NOT NULL
             ORDER BY date DESC LIMIT 1",
            params![thread_key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let subject: Option<String> = db
        .query_row(
            "SELECT subject FROM messages WHERE thread_key = ?1 ORDER BY date DESC LIMIT 1",
            params![thread_key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    db.execute(
        "INSERT INTO drafts (thread_key, display_name, subject, text, html, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(thread_key) DO UPDATE SET
           text = excluded.text,
           html = excluded.html,
           display_name = coalesce(excluded.display_name, drafts.display_name),
           subject = coalesce(excluded.subject, drafts.subject),
           updated_at = excluded.updated_at",
        params![thread_key, from_name, subject, text, html, updated_at],
    )?;
    Ok(())
}

/// Stores recipients and options of a draft whose text is saved. A new mail
/// has no thread to take its label from, so it brings its own.
pub fn set_draft_mail(
    db: &Connection,
    thread_key: &str,
    mail_json: &str,
    label: Option<(&str, &str)>,
) -> Result<()> {
    db.execute(
        "UPDATE drafts SET mail_json = ?2 WHERE thread_key = ?1",
        params![thread_key, mail_json],
    )?;
    if let Some((name, subject)) = label {
        db.execute(
            "UPDATE drafts SET display_name = ?2, subject = ?3 WHERE thread_key = ?1",
            params![thread_key, name, subject],
        )?;
    }
    Ok(())
}

/// Makes the stored files of a draft the given ones, as key, name, type and
/// content. A key stands for one content, so files that are already stored
/// are not written again.
pub fn set_draft_files<'a>(
    db: &Connection,
    thread_key: &str,
    files: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a [u8])>,
) -> Result<()> {
    let mut gone = db
        .prepare("SELECT file_key FROM draft_files WHERE draft_key = ?1")?
        .query_map([thread_key], |row| row.get(0))?
        .collect::<rusqlite::Result<std::collections::HashSet<String>>>()?;
    for (position, (key, filename, mime_type, content)) in files.enumerate() {
        if !gone.remove(key) {
            db.execute(
                "INSERT INTO draft_files (draft_key, file_key, position, filename, mime_type, content)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![thread_key, key, position as i64, filename, mime_type, content],
            )?;
        }
    }
    for key in gone {
        db.execute(
            "DELETE FROM draft_files WHERE draft_key = ?1 AND file_key = ?2",
            [thread_key, &key],
        )?;
    }
    Ok(())
}

pub fn draft_files(db: &Connection, thread_key: &str) -> Result<Vec<DraftFile>> {
    let files = db
        .prepare(
            "SELECT file_key, filename, mime_type, content FROM draft_files
             WHERE draft_key = ?1 ORDER BY position, rowid",
        )?
        .query_map([thread_key], |row| {
            Ok(DraftFile {
                key: row.get(0)?,
                filename: row.get(1)?,
                mime_type: row.get(2)?,
                content: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

const DRAFT_COLS: &str = "thread_key, display_name, subject, text, html, updated_at, mail_json";

fn row_to_draft(r: &rusqlite::Row<'_>) -> rusqlite::Result<DraftRecord> {
    Ok(DraftRecord {
        thread_key: r.get(0)?,
        display_name: r.get(1)?,
        subject: r.get(2)?,
        text: r.get(3)?,
        html: r.get(4)?,
        updated_at: r.get(5)?,
        mail_json: r.get(6)?,
    })
}

/// Get the draft for a thread.
pub fn get_draft(db: &Connection, thread_key: &str) -> Result<Option<DraftRecord>> {
    let sql =
        format!("SELECT {DRAFT_COLS} FROM drafts WHERE thread_key = ?1 AND discarded_at IS NULL");
    Ok(db
        .query_row(&sql, params![thread_key], row_to_draft)
        .optional()?)
}

/// All saved drafts, newest first.
pub fn list_drafts(db: &Connection) -> Result<Vec<DraftRecord>> {
    let sql = format!(
        "SELECT {DRAFT_COLS} FROM drafts WHERE discarded_at IS NULL ORDER BY updated_at DESC"
    );
    let rows = db
        .prepare(&sql)?
        .query_map([], row_to_draft)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Deletes a draft for good; returns `true` when one existed. Only for a draft
/// whose content is empty or lies in the outbox. The user discards with
/// [`discard_draft`].
pub fn delete_draft(db: &Connection, thread_key: &str) -> Result<bool> {
    let changed = db.execute(
        "DELETE FROM drafts WHERE thread_key = ?1",
        params![thread_key],
    )?;
    Ok(changed > 0)
}

fn fresh_key(db: &Connection, prefix: &str) -> Result<String> {
    Ok(
        db.query_row("SELECT ?1 || lower(hex(randomblob(8)))", [prefix], |row| {
            row.get(0)
        })?,
    )
}

/// Makes room at `thread_key`: its draft waits as a new mail of its own.
/// Returns its new key, or `None` when there was no draft.
pub fn set_draft_aside(db: &Connection, thread_key: &str) -> Result<Option<String>> {
    let key = fresh_key(db, "new:")?;
    let moved = db.execute(
        "UPDATE drafts SET thread_key = ?2 WHERE thread_key = ?1 AND discarded_at IS NULL",
        [thread_key, &key],
    )?;
    Ok((moved > 0).then_some(key))
}

/// Puts a draft that was set aside back to where it is written. The place must
/// be free.
pub fn take_draft_up(db: &Connection, key: &str, place: &str) -> Result<bool> {
    let moved = db.execute(
        "UPDATE drafts SET thread_key = ?2 WHERE thread_key = ?1 AND discarded_at IS NULL",
        [key, place],
    )?;
    Ok(moved > 0)
}

/// The user threw a draft away. Returns the key to bring it back with.
pub fn discard_draft(db: &Connection, thread_key: &str, now: i64) -> Result<Option<String>> {
    let key = fresh_key(db, "discarded:")?;
    let moved = db.execute(
        "UPDATE drafts SET thread_key = ?2, discarded_from = ?1, discarded_at = ?3
         WHERE thread_key = ?1 AND discarded_at IS NULL",
        params![thread_key, key, now],
    )?;
    Ok((moved > 0).then_some(key))
}

/// The draft that was discarded last.
pub fn last_discarded_draft(db: &Connection) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT thread_key FROM drafts WHERE discarded_at IS NOT NULL
             ORDER BY discarded_at DESC, rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

/// Brings a discarded draft back and returns its key: the old one, or one of
/// its own when another draft has taken the place.
pub fn bring_draft_back(db: &Connection, key: &str) -> Result<Option<String>> {
    let from: Option<String> = db
        .query_row(
            "SELECT discarded_from FROM drafts WHERE thread_key = ?1 AND discarded_at IS NOT NULL",
            [key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(from) = from else {
        return Ok(None);
    };
    let place = if get_draft(db, &from)?.is_none() {
        from
    } else {
        fresh_key(db, "new:")?
    };
    db.execute(
        "UPDATE drafts SET thread_key = ?2, discarded_from = NULL, discarded_at = NULL
         WHERE thread_key = ?1",
        [key, &place],
    )?;
    Ok(Some(place))
}

/// Deletes drafts that were discarded long ago.
pub fn expire_discarded_drafts(db: &Connection, now: i64) -> Result<usize> {
    Ok(db.execute(
        "DELETE FROM drafts WHERE discarded_at < ?1",
        [now - DISCARDED_RETENTION_MS],
    )?)
}
