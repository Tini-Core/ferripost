//! Groups of threads that the user acts on at once.

use std::collections::HashSet;

use ferripost_core::now_ms;
use rusqlite::{Connection, params};

use super::snooze::snoozed_threads;
use super::threads::{Mailbox, ThreadListQuery, resolve_target_folder_ids};
use crate::Result;

/// What tells the mails of the inbox from the snoozed ones, which are in the
/// same folder.
struct Snooze {
    /// Mails that are snoozed beyond this time do not count.
    limit: i64,
    /// The only threads that count, for the view of the snoozed ones.
    only: Option<HashSet<String>>,
}

impl Snooze {
    fn of(db: &Connection, query: &ThreadListQuery) -> Result<Self> {
        let now = now_ms();
        if query.folder_id.is_some() || query.mailbox != Mailbox::Snoozed {
            return Ok(Self {
                limit: now,
                only: None,
            });
        }
        let hidden = snoozed_threads(db, query.account_id, now)?;
        Ok(Self {
            limit: i64::MAX,
            only: Some(hidden.into_iter().map(|(key, _)| key).collect()),
        })
    }

    fn shows(&self, thread: &String) -> bool {
        self.only.as_ref().is_none_or(|only| only.contains(thread))
    }
}

/// The threads of `keys` that still have mail in the mailbox of the query.
pub fn threads_in_mailbox(
    db: &Connection,
    query: &ThreadListQuery,
    keys: &[String],
) -> Result<HashSet<String>> {
    let folders = resolve_target_folder_ids(db, query)?;
    let snooze = Snooze::of(db, query)?;
    let mut stmt = db.prepare(
        "SELECT DISTINCT k.value FROM json_each(?1) k
         WHERE EXISTS (
           SELECT 1 FROM messages m
           WHERE m.thread_key = k.value
             AND m.folder_id IN (SELECT value FROM json_each(?2))
             AND m.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?3))",
    )?;
    let found = stmt
        .query_map(
            params![
                serde_json::to_string(keys)?,
                serde_json::to_string(&folders)?,
                snooze.limit
            ],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(found.into_iter().filter(|key| snooze.shows(key)).collect())
}

/// `keys` and all threads of the mailbox from the same senders. The sender of
/// a thread is who wrote its latest mail, apart from the user.
///
/// A thread in which anybody else wrote is a conversation and stays out: who
/// clears away the mail of one sender must not lose the mail of others.
pub fn threads_from_same_senders(
    db: &Connection,
    query: &ThreadListQuery,
    keys: &[String],
) -> Result<Vec<String>> {
    let folders = resolve_target_folder_ids(db, query)?;
    let snooze = Snooze::of(db, query)?;
    let mut stmt = db.prepare(
        "WITH own(addr) AS MATERIALIZED (SELECT lower(email) FROM accounts),
         senders(addr) AS MATERIALIZED (
           SELECT DISTINCT addr FROM (
             SELECT lower(m.from_addr) addr,
                    row_number() OVER (
                      PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) rn
             FROM messages m
             WHERE m.thread_key IN (SELECT value FROM json_each(?1))
               AND m.from_addr <> ''
               AND lower(m.from_addr) NOT IN (SELECT addr FROM own)
           ) WHERE rn = 1)
         SELECT value FROM json_each(?1)
         UNION
         SELECT m.thread_key FROM messages m
         WHERE lower(m.from_addr) IN (SELECT addr FROM senders)
           AND m.folder_id IN (SELECT value FROM json_each(?2))
           AND m.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?3)
           AND NOT EXISTS (
             SELECT 1 FROM messages other
             WHERE other.thread_key = m.thread_key
               AND coalesce(lower(other.from_addr), '') NOT IN (SELECT addr FROM senders)
               AND coalesce(lower(other.from_addr), '') NOT IN (SELECT addr FROM own))",
    )?;
    let found = stmt
        .query_map(
            params![
                serde_json::to_string(keys)?,
                serde_json::to_string(&folders)?,
                snooze.limit
            ],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(found
        .into_iter()
        .filter(|key| snooze.shows(key) || keys.contains(key))
        .collect())
}
