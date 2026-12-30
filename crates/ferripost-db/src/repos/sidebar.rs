//! What the sidebar shows: the folders of every account and the counts next to
//! the views.

use rusqlite::Connection;

use super::{TaskStatus, get_mailbox_counts};
use crate::Result;

/// Priority from which a conversation counts as "Needs you".
pub const NEEDS_YOU_PRIORITY: i64 = 4;

/// A fully synced folder with its conversation counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCounts {
    pub id: i64,
    pub account_id: i64,
    pub path: String,
    pub delimiter: Option<String>,
    pub special_use: Option<String>,
    pub threads: u32,
    pub unread: u32,
}

/// Everything the sidebar needs, read in one go.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidebarCounts {
    pub folders: Vec<FolderCounts>,
    pub inbox: u32,
    pub needs_you: u32,
    pub waiting: u32,
    pub open_tasks: u32,
}

/// Reads the folder tree and the counts of the views. Trash, drafts and "All
/// Mail" are not fully synced and stay out of the tree.
pub fn sidebar_counts(db: &Connection) -> Result<SidebarCounts> {
    let now = ferripost_core::now_ms();
    let mut folders = db.prepare_cached(
        "SELECT f.id, f.account_id, f.path, f.delimiter, f.special_use,
                count(DISTINCT m.thread_key),
                count(DISTINCT CASE WHEN m.seen = 0 THEN m.thread_key END)
         FROM folders f LEFT JOIN messages m ON m.folder_id = f.id
           AND m.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?1)
         WHERE f.sync_mode = 'full'
            -- Deleted on the server, but its mails are still here.
            OR (f.gone = 1 AND f.special_use IS NULL AND m.id IS NOT NULL)
         GROUP BY f.id
         ORDER BY f.account_id, f.path COLLATE NOCASE",
    )?;
    let folders = folders
        .query_map([now], |row| {
            Ok(FolderCounts {
                id: row.get(0)?,
                account_id: row.get(1)?,
                path: row.get(2)?,
                delimiter: row.get(3)?,
                special_use: row.get(4)?,
                threads: row.get(5)?,
                unread: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let needs_you = db
        .prepare_cached(
            "SELECT count(DISTINCT m.thread_key)
             FROM folders f JOIN messages m ON m.folder_id = f.id
             WHERE f.special_use = '\\Inbox' AND m.thread_key IN (
               SELECT rated.thread_key FROM ai_annotations a
               JOIN messages rated ON rated.id = a.message_id
               WHERE a.priority >= ?1)
               AND m.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?2)",
        )?
        .query_row([NEEDS_YOU_PRIORITY, now], |row| row.get(0))?;
    let open_tasks = db
        .prepare_cached("SELECT count(*) FROM tasks WHERE status = ?1")?
        .query_row([TaskStatus::Open.as_str()], |row| row.get(0))?;
    Ok(SidebarCounts {
        folders,
        inbox: u32::try_from(get_mailbox_counts(db, None)?.inbox).unwrap_or(0),
        needs_you,
        waiting: super::list_open_followups(db)?
            .len()
            .try_into()
            .unwrap_or(u32::MAX),
        open_tasks,
    })
}
