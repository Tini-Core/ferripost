//! Snoozed mail: out of the inbox until a time the user chose.
//!
//! Nothing is moved, here or on the server. A row in `snoozed_messages` only
//! hides an inbox mail while its time lies ahead, and every reader compares it
//! with the clock. So a mail is back in time even if the app was closed or
//! crashed, and a lost row can only bring a mail back early.
//!
//! A conversation is hidden while all its inbox mails are snoozed. A new mail
//! in it has no row and so brings the conversation back at once.

use rusqlite::{Connection, Transaction, params};

use crate::Result;

/// What was stored for a mail before it was snoozed, to take that back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnoozeBefore {
    message_id: i64,
    row: Option<(i64, bool)>,
}

/// A conversation whose time has come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnedThread {
    pub thread_key: String,
    pub sender: Option<String>,
    pub subject: Option<String>,
}

fn set(tx: &Transaction<'_>, message_id: i64, wake_at: i64, announced: bool) -> Result<()> {
    tx.execute(
        "INSERT INTO snoozed_messages(message_id, wake_at, announced) VALUES (?1, ?2, ?3)
         ON CONFLICT(message_id) DO UPDATE SET
           wake_at = excluded.wake_at, announced = excluded.announced",
        params![message_id, wake_at, announced],
    )?;
    Ok(())
}

/// Hides the inbox mails among `ids` until `wake_at`, or moves the time of
/// those that are snoozed already. Returns what was stored before, empty when
/// none of them is in the inbox.
pub fn snooze_messages(
    tx: &Transaction<'_>,
    ids: &[i64],
    wake_at: i64,
) -> Result<Vec<SnoozeBefore>> {
    let before = tx
        .prepare(
            "SELECT m.id, s.wake_at, s.announced
             FROM messages m
             JOIN folders f ON f.id = m.folder_id
             LEFT JOIN snoozed_messages s ON s.message_id = m.id
             WHERE m.id IN (SELECT value FROM json_each(?1)) AND f.special_use = '\\Inbox'",
        )?
        .query_map([serde_json::to_string(ids)?], |row| {
            let wake_at: Option<i64> = row.get(1)?;
            let announced: Option<bool> = row.get(2)?;
            Ok(SnoozeBefore {
                message_id: row.get(0)?,
                row: wake_at.zip(announced),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for mail in &before {
        set(tx, mail.message_id, wake_at, false)?;
    }
    Ok(before)
}

/// Puts back what [`snooze_messages`] found. Mails that are gone stay gone.
pub fn restore_snoozes(tx: &Transaction<'_>, before: &[SnoozeBefore]) -> Result<()> {
    for mail in before {
        tx.execute(
            "DELETE FROM snoozed_messages WHERE message_id = ?1",
            [mail.message_id],
        )?;
        let exists = tx
            .prepare_cached("SELECT 1 FROM messages WHERE id = ?1")?
            .exists([mail.message_id])?;
        if let Some((wake_at, announced)) = mail.row.filter(|_| exists) {
            set(tx, mail.message_id, wake_at, announced)?;
        }
    }
    Ok(())
}

/// Brings snoozed mails among `ids` back to the top of the inbox now. The user
/// asked for it, so nobody has to be told. Returns how many there were.
pub fn wake_messages(tx: &Transaction<'_>, ids: &[i64], now: i64) -> Result<usize> {
    Ok(tx.execute(
        "UPDATE snoozed_messages SET wake_at = ?2, announced = 1
         WHERE wake_at > ?2 AND message_id IN (SELECT value FROM json_each(?1))",
        params![serde_json::to_string(ids)?, now],
    )?)
}

/// The hidden conversations with the time of their return, the next one first.
pub fn snoozed_threads(
    db: &Connection,
    account_id: Option<i64>,
    now: i64,
) -> Result<Vec<(String, i64)>> {
    let rows = db
        .prepare_cached(
            "SELECT m.thread_key, min(s.wake_at)
             FROM snoozed_messages s JOIN messages m ON m.id = s.message_id
             WHERE s.wake_at > ?2 AND (?1 IS NULL OR m.account_id = ?1)
               AND NOT EXISTS (
                 SELECT 1 FROM messages x JOIN folders f ON f.id = x.folder_id
                 WHERE x.thread_key = m.thread_key AND f.special_use = '\\Inbox'
                   AND x.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?2))
             GROUP BY m.thread_key
             ORDER BY 2, 1",
        )?
        .query_map(params![account_id, now], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The conversations that are back since `now` or earlier and were not
/// announced yet. Each is returned once.
///
/// Also ends the snooze of conversations that a new mail brought back early,
/// so that they do not return a second time.
pub fn take_returned_threads(tx: &Transaction<'_>, now: i64) -> Result<Vec<ReturnedThread>> {
    tx.execute(
        "DELETE FROM snoozed_messages WHERE wake_at > ?1 AND message_id IN (
           SELECT m.id FROM messages m WHERE m.thread_key IN (
             SELECT x.thread_key FROM messages x JOIN folders f ON f.id = x.folder_id
             WHERE f.special_use = '\\Inbox'
               AND x.thread_key IN (SELECT h.thread_key FROM snoozed_messages s
                                    JOIN messages h ON h.id = s.message_id)
               AND x.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?1)))",
        [now],
    )?;
    let returned = tx
        .prepare(
            // With max() the other columns come from the newest mail.
            "SELECT m.thread_key, coalesce(m.from_name, m.from_addr), m.subject,
                    max(coalesce(m.date, m.internal_date, 0))
             FROM snoozed_messages s JOIN messages m ON m.id = s.message_id
             WHERE s.wake_at <= ?1 AND s.announced = 0
             GROUP BY m.thread_key
             ORDER BY min(s.wake_at), m.thread_key",
        )?
        .query_map([now], |row| {
            Ok(ReturnedThread {
                thread_key: row.get(0)?,
                sender: row.get(1)?,
                subject: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute(
        "UPDATE snoozed_messages SET announced = 1 WHERE wake_at <= ?1 AND announced = 0",
        [now],
    )?;
    Ok(returned)
}

/// Whether [`take_returned_threads`] has something to do, without a write.
pub fn has_returned_threads(db: &Connection, now: i64) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM snoozed_messages WHERE wake_at <= ?1 AND announced = 0")?
        .exists([now])?)
}
