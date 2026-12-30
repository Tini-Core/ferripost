//! Actions on stored mail: read, flag, archive, move, spam, delete.
//!
//! The local rows change at once and the matching server operation is queued
//! in the same transaction, so the list never waits for the network.

use std::collections::BTreeMap;

use rusqlite::{Transaction, params};

use super::{OpKind, delete_messages_by_ids, enqueue_op};
use crate::Result;

/// How many messages one server operation names. A mail server may refuse a
/// longer command line (RFC 7162 suggests 8,192 bytes, a UID takes up to 11).
const UIDS_PER_OP: usize = 500;

/// What to do with a set of messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailAction {
    MarkRead,
    MarkUnread,
    Flag,
    Unflag,
    Archive,
    Spam,
    NotSpam,
    Delete,
    /// Into this folder of the same account.
    MoveTo(i64),
}

/// Where an action moves mail.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The mailbox with this role.
    Role(&'static str),
    Folder(i64),
}

impl MailAction {
    /// The mailbox the message moves to, or `None` for flag changes.
    fn target(self) -> Option<Target> {
        match self {
            Self::Archive => Some(Target::Role("\\Archive")),
            Self::Spam => Some(Target::Role("\\Junk")),
            Self::NotSpam => Some(Target::Role("\\Inbox")),
            Self::Delete => Some(Target::Role("\\Trash")),
            Self::MoveTo(folder) => Some(Target::Folder(folder)),
            Self::MarkRead | Self::MarkUnread | Self::Flag | Self::Unflag => None,
        }
    }

    /// Whether mail leaves this folder. The user's own sent mail in a thread
    /// stays where it is unless the whole thread is deleted, or the user picked
    /// it to be moved, see [`super::messages_to_move`].
    fn moves_from(self, group: &FolderGroup) -> bool {
        matches!(self, Self::Delete | Self::MoveTo(_))
            || !matches!(
                group.special_use.as_deref(),
                Some("\\Sent" | "\\Drafts" | "\\All")
            )
    }
}

/// The UIDs of one folder that an action applies to.
struct FolderGroup {
    account_id: i64,
    folder_id: i64,
    gmail: bool,
    special_use: Option<String>,
    messages: Vec<(i64, i64)>,
}

/// Applies `action` to `ids` and queues it for the server. A message that is
/// already in the target mailbox stays as it is. Returns how many messages
/// the action applied to.
pub fn apply_mail_action(tx: &Transaction<'_>, ids: &[i64], action: MailAction) -> Result<usize> {
    let mut applied = 0;
    for group in folder_groups(tx, ids)? {
        let message_ids: Vec<i64> = group.messages.iter().map(|(id, _)| *id).collect();
        let uids: Vec<i64> = group.messages.iter().map(|(_, uid)| *uid).collect();
        let (kind, mut payload) = if let Some(target) = action.target() {
            let there = match target {
                Target::Role(role) => group.special_use.as_deref() == Some(role),
                Target::Folder(id) => {
                    group.folder_id == id || !take_in(tx, id, group.account_id, group.gmail)?
                }
            };
            if there || !action.moves_from(&group) {
                continue;
            }
            delete_messages_by_ids(tx, &message_ids)?;
            if action == MailAction::Archive && group.gmail {
                // Gmail archives by taking the inbox label away.
                let payload = serde_json::json!({"folderId": group.folder_id});
                (OpKind::Delete, payload)
            } else {
                let mut payload = serde_json::json!({"folderId": group.folder_id});
                match target {
                    Target::Role(role) => payload["targetSpecialUse"] = role.into(),
                    Target::Folder(id) => payload["targetFolderId"] = id.into(),
                }
                (OpKind::Move, payload)
            }
        } else {
            let (column, flag, on) = match action {
                MailAction::MarkRead => ("seen", "\\Seen", true),
                MailAction::MarkUnread => ("seen", "\\Seen", false),
                MailAction::Flag => ("flagged", "\\Flagged", true),
                _ => ("flagged", "\\Flagged", false),
            };
            tx.execute(
                &format!(
                    "UPDATE messages SET {column} = ?1
                     WHERE id IN (SELECT value FROM json_each(?2))"
                ),
                params![i64::from(on), serde_json::to_string(&message_ids)?],
            )?;
            let change = if on { "add" } else { "remove" };
            let payload = serde_json::json!({
                "folderId": group.folder_id, change: [flag],
            });
            (OpKind::SetFlags, payload)
        };
        for some in uids.chunks(UIDS_PER_OP) {
            payload["uids"] = serde_json::json!(some);
            enqueue_op(tx, group.account_id, kind, &payload.to_string())?;
        }
        applied += uids.len();
    }
    Ok(applied)
}

/// Prepares a folder for mail that the user moves there: from now on it is
/// read like the archive, or the mail would be gone from the app. Returns
/// whether it is a folder of the account.
fn take_in(tx: &Transaction<'_>, folder_id: i64, account_id: i64, gmail: bool) -> Result<bool> {
    // Gmail shows one mail under several labels, and only one of them is
    // stored. A mail that had this label before stays as it is on the server,
    // so it is only found by reading the folder again.
    let changed = tx.execute(
        "UPDATE folders SET filed_at = ?3, sync_mode = 'full',
           uidnext = CASE WHEN ?4 THEN NULL ELSE uidnext END
         WHERE id = ?1 AND account_id = ?2 AND gone = 0",
        params![folder_id, account_id, ferripost_core::now_ms(), gmail],
    )?;
    Ok(changed > 0)
}

fn folder_groups(tx: &Transaction<'_>, ids: &[i64]) -> Result<Vec<FolderGroup>> {
    let mut stmt = tx.prepare(
        "SELECT m.id, m.uid, m.account_id, m.folder_id, a.provider = 'gmail', f.special_use
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         JOIN accounts a ON a.id = m.account_id
         WHERE m.id IN (SELECT value FROM json_each(?1))
         ORDER BY m.id",
    )?;
    let mut groups: BTreeMap<i64, FolderGroup> = BTreeMap::new();
    let mut rows = stmt.query([serde_json::to_string(ids)?])?;
    while let Some(row) = rows.next()? {
        let folder_id = row.get(3)?;
        let message = (row.get(0)?, row.get(1)?);
        match groups.entry(folder_id) {
            std::collections::btree_map::Entry::Occupied(mut group) => {
                group.get_mut().messages.push(message);
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(FolderGroup {
                    account_id: row.get(2)?,
                    folder_id,
                    gmail: row.get(4)?,
                    special_use: row.get(5)?,
                    messages: vec![message],
                });
            }
        }
    }
    Ok(groups.into_values().collect())
}
