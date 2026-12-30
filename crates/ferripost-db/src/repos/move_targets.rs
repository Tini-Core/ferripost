//! Moving mail into a folder: which folders there are, and which mails of a
//! conversation move.

use std::collections::HashMap;

use rusqlite::{Connection, params};

use super::threads::resolve_target_folder_ids;
use super::{FolderRecord, ThreadListQuery, list_folders};
use crate::Result;

/// The folders of an account that mail can be moved into. Trash, junk, drafts
/// and sent mail have actions of their own.
pub fn move_targets(db: &Connection, account_id: i64) -> Result<Vec<FolderRecord>> {
    let gone = db
        .prepare_cached("SELECT id FROM folders WHERE account_id = ?1 AND gone = 1")?
        .query_map([account_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut folders = list_folders(db, account_id)?;
    folders.retain(|folder| {
        matches!(folder.role.as_deref(), None | Some("\\Inbox" | "\\Archive"))
            && !gone.contains(&folder.id)
    });
    Ok(folders)
}

/// The accounts that the mails of these threads belong to.
pub fn accounts_of_threads(db: &Connection, thread_keys: &[String]) -> Result<Vec<i64>> {
    let accounts = db
        .prepare_cached(
            "SELECT DISTINCT account_id FROM messages
             WHERE thread_key IN (SELECT value FROM json_each(?1))",
        )?
        .query_map([serde_json::to_string(thread_keys)?], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(accounts)
}

/// The folders that a mailbox shows.
pub fn shown_folders(db: &Connection, query: &ThreadListQuery) -> Result<Vec<i64>> {
    resolve_target_folder_ids(db, query)
}

/// The mails of these threads that an action takes out of the mailbox `query`.
///
/// Mails of the same conversation that lie elsewhere stay there: filing a new
/// answer must not pull the older mails out of the folder the user chose for
/// them. A thread that was opened from the search may have nothing in the
/// mailbox. Then its mail in the inbox moves, or else all that the user did
/// not write.
pub fn messages_to_move(
    db: &Connection,
    query: &ThreadListQuery,
    thread_keys: &[String],
) -> Result<Vec<i64>> {
    let shown = resolve_target_folder_ids(db, query)?;
    let mut stmt = db.prepare(
        "SELECT m.id, m.thread_key,
                CASE WHEN m.folder_id IN (SELECT value FROM json_each(?2)) THEN 0
                     WHEN f.special_use = '\\Inbox' THEN 1
                     ELSE 2 END
         FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.thread_key IN (SELECT value FROM json_each(?1))
           AND (m.folder_id IN (SELECT value FROM json_each(?2))
                OR coalesce(f.special_use, '') IN ('', '\\Inbox', '\\Archive', '\\Junk'))
         ORDER BY m.id",
    )?;
    let rows = stmt.query_map(
        params![
            serde_json::to_string(thread_keys)?,
            serde_json::to_string(&shown)?
        ],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let mut nearest: HashMap<String, (u8, Vec<i64>)> = HashMap::new();
    for row in rows {
        let (id, thread, distance): (i64, String, u8) = row?;
        let (best, ids) = nearest.entry(thread).or_insert((distance, Vec::new()));
        if distance < *best {
            *best = distance;
            ids.clear();
        }
        if distance == *best {
            ids.push(id);
        }
    }
    let mut ids: Vec<i64> = nearest.into_values().flat_map(|(_, ids)| ids).collect();
    ids.sort_unstable();
    Ok(ids)
}

/// The folders that waiting moves of an account lead to, by id.
pub fn waiting_move_targets(db: &Connection, account_id: i64) -> Result<Vec<i64>> {
    let folders = db
        .prepare_cached(
            "SELECT DISTINCT json_extract(payload_json, '$.targetFolderId') FROM op_queue
             WHERE account_id = ?1 AND status = 'pending' AND kind = 'move'
               AND CASE WHEN json_valid(payload_json)
                        THEN json_extract(payload_json, '$.targetFolderId') END IS NOT NULL",
        )?
        .query_map([account_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(folders)
}

/// Notes which folders the server lists, and which of the user's own ones are
/// read: all of them with the folder view on, else those that mail was moved
/// into. A folder that was read once goes on, or its mails would grow stale.
pub fn choose_own_folders(db: &Connection, account_id: i64, listed: &[&str]) -> Result<()> {
    if listed.is_empty() {
        return Ok(());
    }
    db.execute(
        "UPDATE folders SET gone = path NOT IN (SELECT value FROM json_each(?2))
         WHERE account_id = ?1",
        params![account_id, serde_json::to_string(listed)?],
    )?;
    db.execute(
        "UPDATE folders SET sync_mode = CASE
           WHEN gone THEN 'off'
           WHEN filed_at IS NOT NULL OR uidnext IS NOT NULL
             OR EXISTS (SELECT 1 FROM settings WHERE key = 'mail.showFolders' AND value = '1')
           THEN 'full' ELSE 'off' END
         WHERE account_id = ?1 AND (special_use IS NULL OR gone)",
        [account_id],
    )?;
    Ok(())
}
