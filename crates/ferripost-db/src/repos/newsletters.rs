//! Newsletters: how to leave one, whether that was done, and its old issues.

use rusqlite::{Connection, OptionalExtension, params};

use super::{get_setting, set_setting};
use crate::Result;

/// A mail that names a way to unsubscribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Newsletter {
    pub account_id: i64,
    pub from_name: Option<String>,
    pub from_addr: String,
    /// The `List-Unsubscribe` header as the sender wrote it.
    pub unsubscribe: String,
    /// The mail also has a `List-Unsubscribe-Post` header (RFC 8058).
    pub one_click: bool,
    /// When the user left it (ms).
    pub unsubscribed_at: Option<i64>,
}

fn key(account_id: i64, from_addr: &str) -> String {
    format!(
        "unsubscribed.{account_id}.{}",
        from_addr.trim().to_lowercase()
    )
}

/// The newsletter that a mail belongs to. `None` for other mail, for sent mail
/// and for junk, where an answer would only tell the sender that somebody
/// reads the address.
pub fn get_newsletter(db: &Connection, message_id: i64) -> Result<Option<Newsletter>> {
    let found = db
        .query_row(
            "SELECT m.account_id, m.from_name, m.from_addr, m.list_unsubscribe_url,
                    m.list_unsubscribe_post
             FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.id = ?1 AND m.list_unsubscribe_url IS NOT NULL AND m.from_addr IS NOT NULL
               AND coalesce(f.special_use, '') NOT IN ('\\Junk', '\\Sent', '\\Drafts')",
            [message_id],
            |row| {
                Ok(Newsletter {
                    account_id: row.get(0)?,
                    from_name: row.get(1)?,
                    from_addr: row.get(2)?,
                    unsubscribe: row.get(3)?,
                    one_click: row.get(4)?,
                    unsubscribed_at: None,
                })
            },
        )
        .optional()?;
    let Some(mut found) = found else {
        return Ok(None);
    };
    let left = get_setting(db, &key(found.account_id, &found.from_addr))?;
    found.unsubscribed_at = left.and_then(|at| at.parse().ok());
    Ok(Some(found))
}

pub fn mark_unsubscribed(
    db: &Connection,
    account_id: i64,
    from_addr: &str,
    now_ms: i64,
) -> Result<()> {
    set_setting(db, &key(account_id, from_addr), &now_ms.to_string())
}

/// The conversations in the inbox that hold only issues of this newsletter,
/// the latest first. One where somebody else wrote too stays out, and so does
/// other mail from the same address, such as a receipt.
pub fn newsletter_threads(
    db: &Connection,
    account_id: i64,
    from_addr: &str,
) -> Result<Vec<String>> {
    let mut stmt = db.prepare_cached(
        "SELECT m.thread_key FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE lower(m.from_addr) = lower(?2) AND m.account_id = ?1
           AND f.special_use = '\\Inbox'
           AND NOT EXISTS (
             SELECT 1 FROM messages other WHERE other.thread_key = m.thread_key
               AND (other.account_id <> ?1 OR other.list_unsubscribe = 0
                    OR lower(coalesce(other.from_addr, '')) <> lower(?2)))
         GROUP BY m.thread_key
         ORDER BY max(coalesce(m.date, m.internal_date, 0)) DESC",
    )?;
    let threads = stmt.query_map(params![account_id, from_addr], |row| row.get(0))?;
    Ok(threads.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DbHandle;

    /// Account 1 with an inbox (1), junk (2) and archive (3), account 2 with
    /// an inbox (4). Mails: id, account, folder, thread, sender, newsletter.
    fn mailbox(mails: &[(i64, i64, i64, &str, &str, bool)]) -> DbHandle {
        let db = DbHandle::open_in_memory().expect("db");
        db.write_err(|tx| {
            for id in [1, 2] {
                tx.execute(
                    "INSERT INTO accounts(id, account_name, email, provider, credential_type,
                       imap_host, imap_port, smtp_host, smtp_port, created_at)
                     VALUES(?1, ?1, ?1 || '@example.invalid', 'imap', 'password', 'h', 993, 'h',
                       465, 0)",
                    [id],
                )?;
            }
            tx.execute_batch(
                "INSERT INTO folders(id, account_id, path, special_use) VALUES
                   (1, 1, 'INBOX', '\\Inbox'), (2, 1, 'Junk', '\\Junk'),
                   (3, 1, 'Archive', '\\Archive'), (4, 2, 'INBOX', '\\Inbox');",
            )?;
            for (id, account, folder, thread, from, newsletter) in mails {
                tx.execute(
                    "INSERT INTO messages(id, account_id, folder_id, uid, thread_key, from_addr,
                       date, list_unsubscribe, list_unsubscribe_url)
                     VALUES(?1, ?2, ?3, ?1, ?4, ?5, ?1, ?6, iif(?6, '<https://n.example/>', NULL))",
                    params![id, account, folder, thread, from, newsletter],
                )?;
            }
            Ok::<_, crate::DbError>(())
        })
        .expect("mailbox");
        db
    }

    #[test]
    fn only_issues_of_the_newsletter_in_the_inbox_count() {
        let news = "News@n.example";
        let db = mailbox(&[
            (1, 1, 1, "old", news, true),
            (2, 1, 1, "new", "news@N.example", true),
            (3, 1, 3, "archived", news, true),
            (4, 2, 4, "other-account", news, true),
            (5, 1, 1, "receipt", news, false),
            (6, 1, 1, "talk", news, true),
            (7, 1, 1, "talk", "friend@example.invalid", false),
            (8, 1, 1, "other-news", "else@n.example", true),
            (9, 1, 1, "both-accounts", news, true),
            (10, 2, 4, "both-accounts", news, true),
        ]);
        let threads = db
            .read_err(|conn| newsletter_threads(conn, 1, news))
            .expect("threads");
        assert_eq!(threads, ["new", "old"]);
    }

    #[test]
    fn a_newsletter_remembers_that_it_was_left() {
        let db = mailbox(&[
            (1, 1, 1, "a", "News@n.example", true),
            (2, 1, 1, "b", "news@n.example", true),
            (3, 2, 4, "c", "news@n.example", true),
            (4, 1, 1, "d", "friend@example.invalid", false),
            (5, 1, 2, "e", "news@n.example", true),
        ]);
        let left = |id| {
            db.read_err(|conn| get_newsletter(conn, id))
                .expect("newsletter")
                .map(|newsletter| newsletter.unsubscribed_at)
        };
        assert_eq!(left(1), Some(None));
        db.write_err(|tx| mark_unsubscribed(tx, 1, "News@n.example", 5))
            .expect("marked");
        assert_eq!(left(1), Some(Some(5)));
        assert_eq!(left(2), Some(Some(5)));
        assert_eq!(left(3), Some(None), "another account");
        assert_eq!(left(4), None, "an ordinary mail");
        assert_eq!(left(5), None, "junk");
        assert_eq!(left(99), None);
    }
}
