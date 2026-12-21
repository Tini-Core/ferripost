//! The searchable-message filter shared by every retrieval channel.
//!
//! Every search channel excludes drafts and messages in Drafts, Junk, Spam and
//! Trash. Check special-use flags and case-insensitive folder names.

/// `JOIN` + `WHERE` fragment appended directly after `FROM messages m` (the
/// messages alias must be `m`). It joins the folder as `f`, requires `m.draft =
/// 0` and excludes Drafts/Junk/Spam/Trash folders using `special_use` with the
/// backslash stripped, plus case-insensitive trimmed path names (including the
/// German `Entwürfe`/`Papierkorb`).
///
/// The fragment ends with `AND `, so callers append their own conditions
/// after it; every value stays a bound parameter. Chains after any number of
/// existing `JOIN … ON …` clauses because it brings its own `WHERE`.
pub(crate) const SEARCHABLE_JOIN_AND_WHERE: &str = "\
    JOIN folders f ON f.id = m.folder_id \
    WHERE m.draft = 0 \
      AND lower(replace(coalesce(f.special_use, ''), char(92), '')) \
          NOT IN ('junk', 'spam', 'trash', 'drafts') \
      AND lower(trim(f.path)) \
          NOT IN ('junk', 'spam', 'trash', 'drafts', 'entwürfe', 'papierkorb') \
      AND ";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{seed_account, seed_folder, seed_message};
    use ferripost_core::{AccountId, FolderId};
    use ferripost_test_harness::TestDb;
    use rusqlite::{Connection, params};

    fn folder_with(
        conn: &Connection,
        account: AccountId,
        path: &str,
        special_use: Option<&str>,
    ) -> FolderId {
        let folder = seed_folder(conn, account, path).expect("seed folder");
        if let Some(special_use) = special_use {
            conn.execute(
                "UPDATE folders SET special_use = ?1 WHERE id = ?2",
                params![special_use, folder.0.get()],
            )
            .expect("set special_use");
        }
        folder
    }

    /// Exercise each folder exclusion independently.
    #[test]
    fn filter_excludes_non_searchable_folders() {
        let db = TestDb::open_in_memory().expect("in-memory db");
        let account = seed_account(&db.conn, "a").expect("seed account");
        let cases: &[(&str, Option<&str>, bool)] = &[
            ("INBOX", None, true),
            ("Archive", Some("\\Archive"), true),
            ("Sent", Some("\\Sent"), true),
            ("Projects/2024", None, true),
            // Path-name exclusions (no special_use set).
            ("Drafts", None, false),
            ("Junk", None, false),
            ("Trash", None, false),
            ("Entwürfe", None, false),
            ("PAPIERKORB", None, false),
            // special_use exclusions whose paths are NOT in the path list,
            // like real Gmail folders.
            ("[Gmail]/Drafts", Some("\\Drafts"), false),
            ("[Gmail]/Junk", Some("\\Junk"), false),
            ("[Gmail]/Spam", Some("\\Spam"), false),
            ("[Gmail]/Trash", Some("\\Trash"), false),
        ];
        let mut expected_searchable: Vec<i64> = Vec::new();
        let mut expected_hidden: Vec<i64> = Vec::new();
        let mut inbox = None;
        for (index, (path, special_use, searchable)) in cases.iter().enumerate() {
            let folder = folder_with(&db.conn, account, path, *special_use);
            if index == 0 {
                inbox = Some(folder);
            }
            let message = seed_message(
                &db.conn,
                folder,
                index as u32,
                &format!("t{index}"),
                "garten",
                None,
                None,
                0,
                "",
            )
            .expect("seed message");
            if *searchable {
                expected_searchable.push(message.0.get());
            } else {
                expected_hidden.push(message.0.get());
            }
        }
        // A draft flag inside a searchable folder is hidden as well.
        let draft = seed_message(
            &db.conn,
            inbox.expect("inbox seeded first"),
            99,
            "t-draft",
            "garten",
            None,
            None,
            0,
            "",
        )
        .expect("seed draft");
        db.conn
            .execute(
                "UPDATE messages SET draft = 1 WHERE id = ?1",
                params![draft.0.get()],
            )
            .expect("flag draft");
        expected_hidden.push(draft.0.get());

        let sql =
            format!("SELECT m.id FROM messages m {SEARCHABLE_JOIN_AND_WHERE} m.account_id = ?1");
        let mut stmt = db.conn.prepare(&sql).expect("prepare filter query");
        let mut found: Vec<i64> = stmt
            .query_map(params![account.0.get()], |row| row.get(0))
            .expect("run filter query")
            .map(|row| row.expect("row"))
            .collect();
        found.sort_unstable();
        expected_searchable.sort_unstable();
        expected_hidden.sort_unstable();
        assert_eq!(found, expected_searchable, "searchable set mismatch");
        for hidden in expected_hidden {
            assert!(!found.contains(&hidden), "hidden message {hidden} leaked");
        }
    }
}
