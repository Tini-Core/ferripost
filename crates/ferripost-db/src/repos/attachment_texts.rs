//! What stands in attached files, and which mails still have files to read.

use ferripost_core::FileKind;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::messages::{fold_sharp_s, searchable_mail};
use crate::Result;

/// Mail that could not be fetched this often is given up.
const MAX_ATTEMPTS: i64 = 5;

/// A file whose text the search can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadableFile {
    pub id: i64,
    pub part_id: String,
    pub filename: Option<String>,
    pub kind: FileKind,
}

/// A mail with files to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMail {
    pub message_id: i64,
    pub account_id: i64,
    pub size: i64,
}

/// The files of a mail that can be read, in their order.
pub fn readable_files(db: &Connection, message_id: i64) -> Result<Vec<ReadableFile>> {
    let mut statement = db.prepare_cached(
        "SELECT id, part_id, filename, mime_type FROM attachments WHERE message_id = ?1 ORDER BY id",
    )?;
    let mut rows = statement.query([message_id])?;
    let mut files = Vec::new();
    while let Some(row) = rows.next()? {
        let filename: Option<String> = row.get(2)?;
        let mime_type: Option<String> = row.get(3)?;
        if let Some(kind) = FileKind::of(mime_type.as_deref(), filename.as_deref()) {
            files.push(ReadableFile {
                id: row.get(0)?,
                part_id: row.get(1)?,
                filename,
                kind,
            });
        }
    }
    Ok(files)
}

/// Queues a mail whose files were just stored, if any of them can be read.
pub(super) fn queue_files(db: &Connection, message_id: i64) -> Result<()> {
    if !readable_files(db, message_id)?.is_empty() {
        db.execute(
            "INSERT OR REPLACE INTO attachment_queue (message_id) VALUES (?1)",
            [message_id],
        )?;
    }
    Ok(())
}

/// The queue without mail that the search leaves out: nobody needs the files of
/// spam to be opened.
const FROM_QUEUE: &str = "FROM attachment_queue q
     JOIN messages m ON m.id = q.message_id
     JOIN folders f ON f.id = m.folder_id
     WHERE m.draft = 0
       AND lower(replace(coalesce(f.special_use, ''), char(92), ''))
           NOT IN ('junk', 'spam', 'trash', 'drafts')";

/// Whether the files of this mail are still to be read.
pub fn is_queued(db: &Connection, message_id: i64) -> Result<bool> {
    Ok(db
        .prepare_cached(&format!("SELECT 1 {FROM_QUEUE} AND q.message_id = ?1"))?
        .exists([message_id])?)
}

/// The next mail to fetch for its files, the latest first, below `before` and
/// not from the accounts in `without`.
pub fn next_queued_mail(
    db: &Connection,
    before: i64,
    without: &[i64],
) -> Result<Option<QueuedMail>> {
    let without = serde_json::to_string(without).unwrap_or_default();
    Ok(db
        .prepare_cached(&format!(
            "SELECT q.message_id, m.account_id, coalesce(m.size, 0) {FROM_QUEUE}
             AND q.message_id < ?1
             AND m.account_id NOT IN (SELECT value FROM json_each(?2))
             ORDER BY q.message_id DESC LIMIT 1"
        ))?
        .query_row(params![before, without], |row| {
            Ok(QueuedMail {
                message_id: row.get(0)?,
                account_id: row.get(1)?,
                size: row.get(2)?,
            })
        })
        .optional()?)
}

/// How many mails have files that are not read yet.
pub fn count_queued_mail(db: &Connection) -> Result<i64> {
    let sql = format!("SELECT count(*) {FROM_QUEUE}");
    Ok(db.query_row(&sql, [], |row| row.get(0))?)
}

/// Counts a failed attempt to fetch the mail, and gives up after a few.
pub fn record_attachment_attempt(tx: &Transaction<'_>, message_id: i64) -> Result<()> {
    tx.execute(
        "UPDATE attachment_queue SET attempts = attempts + 1 WHERE message_id = ?1",
        [message_id],
    )?;
    tx.execute(
        "DELETE FROM attachment_queue WHERE message_id = ?1 AND attempts >= ?2",
        params![message_id, MAX_ATTEMPTS],
    )?;
    Ok(())
}

/// Stores what stands in the files of a mail and takes the mail off the queue.
/// A mail that left the queue in the meantime stays as it is.
pub fn store_attachment_texts(
    tx: &Transaction<'_>,
    message_id: i64,
    texts: &[(i64, String)],
) -> Result<()> {
    let queued = tx.execute(
        "DELETE FROM attachment_queue WHERE message_id = ?1",
        [message_id],
    )?;
    if queued == 0 {
        return Ok(());
    }
    for (attachment_id, text) in texts {
        // The mail may have been stored again, with new rows for its files.
        tx.execute(
            "INSERT OR REPLACE INTO attachment_texts (attachment_id, text)
             SELECT id, ?2 FROM attachments WHERE id = ?1 AND message_id = ?3",
            params![attachment_id, text, message_id],
        )?;
    }
    refresh_attachment_words(tx, message_id)
}

/// Brings the index of mails with read files up to date for one mail.
pub(super) fn refresh_attachment_words(db: &Connection, message_id: i64) -> Result<()> {
    db.prepare_cached("DELETE FROM attachment_words WHERE rowid = ?1")?
        .execute([message_id])?;
    let texts = db
        .prepare_cached(
            "SELECT t.text FROM attachments a JOIN attachment_texts t ON t.attachment_id = a.id
             WHERE a.message_id = ?1 ORDER BY a.id",
        )?
        .query_map([message_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if texts.is_empty() {
        return Ok(());
    }
    let Some(mail) = searchable_mail(db, message_id)? else {
        return Ok(());
    };
    let [subject, sender, recipients, body] = &mail.columns;
    db.prepare_cached(
        "INSERT INTO attachment_words (rowid, subject, sender, recipients, body, files)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        message_id,
        subject,
        sender,
        recipients,
        body,
        fold_sharp_s(&texts.join("\n"))
    ])?;
    Ok(())
}
