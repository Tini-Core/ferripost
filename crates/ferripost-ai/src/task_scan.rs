//! "Scan for tasks": reads older mail for tasks because the user asked for it.
//!
//! New mail is sorted anyway, and its tasks come with that. A scan adds the
//! mail of the last year that nobody has sorted yet, for example after a new
//! account. The jobs lie in the same queue, marked as requested, so a scan
//! goes on after a restart.

use ferripost_db::DbError;
use rusqlite::{Connection, Transaction, params};

use crate::triage::PROMPT_VERSION;

const WINDOW_MS: i64 = 365 * 24 * 3_600_000;

const FIND_MAIL: &str = "INSERT INTO ai_jobs (message_id, kind, status, requested)
  SELECT m.id, 'triage', 'pending', 1
  FROM folders f
  CROSS JOIN messages m ON m.folder_id = f.id
  JOIN accounts a ON a.id = m.account_id
  WHERE f.special_use = '\\Inbox'
    AND coalesce(m.date, m.internal_date) >= ?1
    AND m.body_state = 'full'
    AND a.ai_enabled = 1
    AND NOT EXISTS (SELECT 1 FROM ai_annotations an
                    WHERE an.message_id = m.id AND an.prompt_version = ?2)
  ORDER BY coalesce(m.date, m.internal_date) DESC";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanProgress {
    pub done: i64,
    pub total: i64,
}

/// Adds the mail to read, newest first, and says how much it is.
pub fn start(tx: &Transaction<'_>, now: i64) -> Result<i64, DbError> {
    tx.execute(
        &format!(
            "{FIND_MAIL} ON CONFLICT (message_id, kind) DO UPDATE
               SET requested = 1, status = 'pending', attempts = 0, next_attempt_at = NULL
               WHERE ai_jobs.status IN ('pending', 'error')"
        ),
        params![now - WINDOW_MS, PROMPT_VERSION],
    )?;
    Ok(progress(tx)?.map_or(0, |progress| progress.total))
}

/// Adds mail that arrived or was downloaded since the scan began, as happens
/// with a new account. Returns how many mails that are.
pub fn extend(tx: &Transaction<'_>, now: i64) -> Result<usize, DbError> {
    if progress(tx)?.is_none() {
        return Ok(0);
    }
    Ok(tx.execute(
        &format!("{FIND_MAIL} ON CONFLICT (message_id, kind) DO NOTHING"),
        params![now - WINDOW_MS, PROMPT_VERSION],
    )?)
}

/// How far the scan is. `None` without one.
pub fn progress(conn: &Connection) -> Result<Option<ScanProgress>, DbError> {
    let progress = conn.query_row(
        "SELECT count(*), count(*) FILTER (WHERE status IN ('done', 'error'))
         FROM ai_jobs WHERE requested = 1",
        [],
        |row| {
            Ok(ScanProgress {
                total: row.get(0)?,
                done: row.get(1)?,
            })
        },
    )?;
    Ok((progress.total > 0).then_some(progress))
}

/// Ends the scan. What was read stays; new mail is still sorted by itself.
pub fn end(tx: &Transaction<'_>) -> Result<(), DbError> {
    tx.execute(
        "DELETE FROM ai_jobs WHERE requested = 1 AND status = 'pending'",
        [],
    )?;
    tx.execute("UPDATE ai_jobs SET requested = 0 WHERE requested = 1", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_db::repos::{AiJobResult, claim_next_ai_job, finish_ai_job};
    use ferripost_test_harness::TestDb;

    const DAY: i64 = 24 * 3_600_000;
    const NOW: i64 = 1_000 * DAY;

    fn fixture(ages: &[i64]) -> (TestDb, Vec<i64>) {
        let mut db = TestDb::open_in_memory().expect("db");
        let account = db.seed_account("a").expect("account");
        let folder = db.seed_folder(account, "INBOX").expect("folder");
        db.conn
            .execute("UPDATE folders SET special_use = '\\Inbox'", [])
            .expect("inbox");
        let mut ids = Vec::new();
        for (uid, age) in (1..).zip(ages) {
            let id = db.seed_message(folder, uid, "Mail").expect("mail").0.get();
            db.conn
                .execute(
                    "UPDATE messages SET date = ?1, body_state = 'full' WHERE id = ?2",
                    [NOW - age * DAY, id],
                )
                .expect("date");
            ids.push(id);
        }
        (db, ids)
    }

    #[test]
    fn a_scan_reads_a_year_newest_first_and_can_be_stopped() {
        let (mut db, ids) = fixture(&[200, 40, 400, 90]);
        let tx = db.conn.transaction().expect("tx");
        assert_eq!(progress(&tx).expect("progress"), None);
        assert_eq!(start(&tx, NOW).expect("start"), 3);
        let first = claim_next_ai_job(&tx, NOW).expect("claim").expect("a job");
        assert_eq!(first.message_id, ids[1]);
        finish_ai_job(&tx, first.id, AiJobResult::Done(None)).expect("finish");
        // Mail that is downloaded during the scan joins it.
        assert_eq!(extend(&tx, NOW).expect("extend"), 0);
        tx.execute("UPDATE messages SET date = ?1 WHERE id = ?2", [NOW, ids[2]])
            .expect("in the last year now");
        assert_eq!(extend(&tx, NOW).expect("extend"), 1);
        // A second request does not read the same mail again.
        assert_eq!(start(&tx, NOW).expect("again"), 4);
        assert_eq!(
            progress(&tx).expect("progress"),
            Some(ScanProgress { done: 1, total: 4 })
        );
        end(&tx).expect("end");
        assert_eq!(progress(&tx).expect("progress"), None);
        assert!(claim_next_ai_job(&tx, NOW).expect("claim").is_none());
    }

    #[test]
    fn new_mail_comes_before_the_scan() {
        let (mut db, ids) = fixture(&[90, 1]);
        let tx = db.conn.transaction().expect("tx");
        tx.execute(
            "UPDATE messages SET body_state = 'none' WHERE id = ?1",
            [ids[1]],
        )
        .expect("not loaded yet");
        assert_eq!(start(&tx, NOW).expect("start"), 1);
        tx.execute(
            "INSERT INTO ai_jobs (message_id, kind) VALUES (?1, 'triage')",
            [ids[1]],
        )
        .expect("new mail");
        let first = claim_next_ai_job(&tx, NOW).expect("claim").expect("a job");
        assert_eq!(first.message_id, ids[1]);
    }
}
