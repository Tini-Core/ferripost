//! Sent-mail follow-up radar.
//!
//! Finds SENT mails that have had no foreign reply for `wait_days`..=21 days.
//! Pure self-mail (notes to oneself) and forwards without a request are
//! skipped. The one-time "does this mail expect a reply?" AI check lives with
//! the caller; this module owns the deterministic candidate scan and the
//! resolution of answered threads.

use ferripost_core::AppError;
use ferripost_db::repos::settings_ai;
use rusqlite::Connection;

/// Oldest sent mail still considered (days).
pub const MAX_AGE_DAYS: i64 = 21;
/// Default wait before a sent mail becomes a follow-up candidate.
pub const DEFAULT_WAIT_DAYS: i64 = 3;
/// Settings key for the wait.
pub const WAIT_DAYS_KEY: &str = "followup.waitDays";
/// Candidate scan batch size.
pub const CHECK_BATCH: usize = 50;

/// One follow-up candidate.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowupCandidate {
    pub message_id: i64,
    pub thread_key: String,
    pub account_id: i64,
    pub subject: Option<String>,
    pub sent_at: i64,
    pub to_json: Option<String>,
    pub body: String,
}

/// Wait days from settings, clamped to 1..=MAX_AGE_DAYS; broken values fall
/// back to the default.
pub fn wait_days(conn: &Connection) -> i64 {
    let raw = settings_ai::get_setting(conn, WAIT_DAYS_KEY).ok().flatten();
    let Some(raw) = raw else {
        return DEFAULT_WAIT_DAYS;
    };
    match raw.trim().parse::<i64>() {
        Ok(value) if (1..=MAX_AGE_DAYS).contains(&value) => value,
        _ => DEFAULT_WAIT_DAYS,
    }
}

/// True when every recipient is the account owner (pure self-mail: tests,
/// notes to oneself) — such mails never become follow-ups.
pub fn is_self_mail(to_json: Option<&str>, own_email: &str) -> bool {
    let own = own_email.to_lowercase();
    let Some(raw) = to_json else {
        return true; // no recipients recorded: treat as self-mail (conservative)
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw) else {
        return true;
    };
    let Some(recipients) = parsed.as_array() else {
        return true;
    };
    let mut any_foreign = false;
    for recipient in recipients {
        let address = recipient
            .get("address")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if !address.is_empty() && address != own {
            any_foreign = true;
        }
    }
    !any_foreign
}

/// Scans for sent mails without a foreign reply in the
/// `wait_days`..=MAX_AGE_DAYS window. Skips mails that already have a
/// followups row and pure self-mail. `now_millis` is the current time in ms.
///
/// Cursor paging: the SQL fetches rows in `(date DESC, id DESC)` order in
/// batches of `page_size`, and ineligible rows (self-mail, FYI forwards) are
/// skipped IN RUST after each batch — never via `LIMIT` before filtering.
/// An entirely ineligible first page therefore never starves older valid
/// candidates: paging continues from the last seen `(date, id)` cursor until
/// `limit` eligible candidates are collected or the window is exhausted.
pub fn scan_sent(
    conn: &Connection,
    now_millis: i64,
    limit: usize,
) -> Result<Vec<FollowupCandidate>, AppError> {
    const PAGE_SIZE: usize = 50;
    let wait = wait_days(conn);
    let cutoff = now_millis - wait * 24 * 3600 * 1000;
    let max_age = now_millis - MAX_AGE_DAYS * 24 * 3600 * 1000;
    let mut out = Vec::new();
    // Stable (date, id) cursor: start above the newest possible row.
    let mut cursor: Option<(i64, i64)> = None;
    loop {
        if out.len() >= limit {
            break;
        }
        let remaining = limit - out.len();
        let fetch = PAGE_SIZE.min(remaining.max(PAGE_SIZE));
        let rows = fetch_page(conn, max_age, cutoff, cursor, fetch)?;
        if rows.is_empty() {
            break;
        }
        let mut last: Option<(i64, i64)> = None;
        for (id, thread_key, account_id, account_email, subject, date, to_json, body) in &rows {
            let row_date = date.unwrap_or(0);
            last = Some((row_date, *id));
            // Skip pure self-mails.
            if is_self_mail(to_json.as_deref(), account_email) {
                continue;
            }
            // Skip forwards without a request (FYI-only forwards).
            if crate::triage::is_forward_without_request(subject.as_deref(), body) {
                continue;
            }
            out.push(FollowupCandidate {
                message_id: *id,
                thread_key: thread_key.clone(),
                account_id: *account_id,
                subject: subject.clone(),
                sent_at: row_date,
                to_json: to_json.clone(),
                body: body.clone(),
            });
            if out.len() >= limit {
                break;
            }
        }
        // Advance the cursor past the last row of this page.
        match last {
            Some(c) => cursor = Some(c),
            None => break,
        }
        if rows.len() < fetch {
            break; // last page
        }
    }
    Ok(out)
}

/// The row type of one sent-mail candidate fetch.
type SentRow = (
    i64,
    String,
    i64,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    String,
);

fn map_sent_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SentRow> {
    Ok((
        r.get::<_, i64>("id")?,
        r.get::<_, String>("thread_key")?,
        r.get::<_, i64>("account_id")?,
        r.get::<_, String>("account_email")?,
        r.get::<_, Option<String>>("subject")?,
        r.get::<_, Option<i64>>("date")?,
        r.get::<_, Option<String>>("to_json")?,
        r.get::<_, String>("body")?,
    ))
}

/// Fetches one page of sent-mail rows older than the `(date, id)` cursor.
/// The SQL pre-filters only on deterministic SQL-side conditions (folder,
/// date window, already-tracked, already-answered); the self-mail and
/// FYI-forward checks happen in Rust after the fetch so they never consume
/// page slots.
fn fetch_page(
    conn: &Connection,
    max_age: i64,
    cutoff: i64,
    cursor: Option<(i64, i64)>,
    limit: usize,
) -> Result<Vec<SentRow>, AppError> {
    let (cursor_clause, cursor_date, cursor_id) = match cursor {
        Some((d, id)) => ("AND (m.date < ?4 OR (m.date = ?4 AND m.id < ?5))", d, id),
        None => ("", 0, 0),
    };
    let sql = format!(
        "SELECT m.id, m.thread_key, m.account_id, a.email AS account_email, m.subject,
                m.date, m.to_json, coalesce(b.text_plain, '') AS body
           FROM messages m
           JOIN folders f ON f.id = m.folder_id
           JOIN accounts a ON a.id = m.account_id
           LEFT JOIN message_bodies b ON b.message_id = m.id
          WHERE f.special_use = '\\Sent'
            AND m.date BETWEEN ?1 AND ?2
            AND NOT EXISTS (SELECT 1 FROM followups fu WHERE fu.message_id = m.id)
            AND NOT EXISTS (
              SELECT 1 FROM messages r
               WHERE r.thread_key = m.thread_key
                 AND r.date > m.date
                 AND lower(coalesce(r.from_addr, '')) != lower(a.email)
            )
            {cursor_clause}
          ORDER BY m.date DESC, m.id DESC
          LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql).map_err(|_| AppError::Unavailable)?;
    let mut out = Vec::new();
    if cursor.is_some() {
        let rows = stmt
            .query_map(
                rusqlite::params![max_age, cutoff, limit as i64, cursor_date, cursor_id],
                map_sent_row,
            )
            .map_err(|_| AppError::Unavailable)?;
        for row in rows {
            out.push(row.map_err(|_| AppError::Unavailable)?);
        }
    } else {
        let rows = stmt
            .query_map(
                rusqlite::params![max_age, cutoff, limit as i64],
                map_sent_row,
            )
            .map_err(|_| AppError::Unavailable)?;
        for row in rows {
            out.push(row.map_err(|_| AppError::Unavailable)?);
        }
    }
    Ok(out)
}

/// Resolves waiting follow-ups once a reply from someone else has arrived.
/// Returns the number of resolved rows.
pub fn resolve_answered(conn: &Connection, now_millis: i64) -> Result<usize, AppError> {
    let changed = conn
        .execute(
            "UPDATE followups SET state = 'resolved', resolved_at = ?1
              WHERE state = 'waiting' AND EXISTS (
                SELECT 1 FROM messages r
                JOIN messages sent ON sent.id = followups.message_id
                JOIN accounts a ON a.id = sent.account_id
                WHERE r.thread_key = followups.thread_key
                  AND r.date > sent.date
                  AND lower(coalesce(r.from_addr, '')) != lower(a.email)
              )",
            rusqlite::params![now_millis],
        )
        .map_err(|_| AppError::Unavailable)?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    struct Fixture {
        conn: Connection,
        account: i64,
        sent_folder: i64,
        inbox_folder: i64,
    }

    impl Fixture {
        fn new() -> Self {
            let conn = ferripost_db::open_in_memory().expect("db");
            conn.execute(
                "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                 VALUES('a','me@example.invalid','imap','password','localhost',993,'localhost',465,0)",
                [],
            )
            .expect("account");
            let account = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO folders(account_id,path,special_use) VALUES(?1,'Sent','\\Sent')",
                params![account],
            )
            .expect("sent folder");
            let sent_folder = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO folders(account_id,path,special_use) VALUES(?1,'INBOX','\\Inbox')",
                params![account],
            )
            .expect("inbox");
            let inbox_folder = conn.last_insert_rowid();
            Self {
                conn,
                account,
                sent_folder,
                inbox_folder,
            }
        }

        fn send(&self, subject: &str, to_json: &str, date: i64, thread: &str) -> i64 {
            self.send_with_body(subject, to_json, date, thread, "Body text")
        }

        fn send_with_body(
            &self,
            subject: &str,
            to_json: &str,
            date: i64,
            thread: &str,
            body: &str,
        ) -> i64 {
            self.conn
                .execute(
                    "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date,to_json)
                     VALUES(?1,?2,(SELECT coalesce(max(uid),0)+1 FROM messages WHERE folder_id=?2),?3,?4,'me@example.invalid',?5,?6)",
                    params![self.account, self.sent_folder, thread, subject, date, to_json],
                )
                .expect("send");
            let id = self.conn.last_insert_rowid();
            self.conn
                .execute(
                    "INSERT INTO message_bodies(message_id,text_plain) VALUES(?1,?2)",
                    params![id, body],
                )
                .expect("body");
            id
        }

        fn receive(&self, from: &str, date: i64, thread: &str) -> i64 {
            self.conn
                .execute(
                    "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
                     VALUES(?1,?2,(SELECT coalesce(max(uid),0)+1 FROM messages WHERE folder_id=?2),?3,'Re',?4,?5)",
                    params![self.account, self.inbox_folder, thread, from, date],
                )
                .expect("receive");
            self.conn.last_insert_rowid()
        }
    }

    const DAY: i64 = 24 * 3600 * 1000;
    const NOW: i64 = 1_800_000_000_000; // fixed "now" in ms

    #[test]
    fn wait_days_setting_is_clamped() {
        let fixture = Fixture::new();
        assert_eq!(wait_days(&fixture.conn), DEFAULT_WAIT_DAYS);
        settings_ai::set_setting(&fixture.conn, WAIT_DAYS_KEY, "7").expect("set");
        assert_eq!(wait_days(&fixture.conn), 7);
        settings_ai::set_setting(&fixture.conn, WAIT_DAYS_KEY, "99").expect("set");
        assert_eq!(wait_days(&fixture.conn), DEFAULT_WAIT_DAYS);
        settings_ai::set_setting(&fixture.conn, WAIT_DAYS_KEY, "abc").expect("set");
        assert_eq!(wait_days(&fixture.conn), DEFAULT_WAIT_DAYS);
    }

    #[test]
    fn self_mail_detection() {
        assert!(is_self_mail(
            Some(r#"[{"address":"me@example.invalid"}]"#),
            "me@example.invalid"
        ));
        assert!(is_self_mail(None, "me@example.invalid"));
        assert!(is_self_mail(Some("not json"), "me@example.invalid"));
        assert!(!is_self_mail(
            Some(r#"[{"address":"other@example.invalid"}]"#),
            "me@example.invalid"
        ));
        assert!(!is_self_mail(
            Some(r#"[{"address":"me@example.invalid"},{"address":"other@example.invalid"}]"#),
            "me@example.invalid"
        ));
    }

    #[test]
    fn scan_finds_unanswered_sent_mail_in_window() {
        let fixture = Fixture::new();
        // 5 days old, foreign recipient, no reply: candidate.
        let candidate = fixture.send(
            "Question",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t1",
        );
        // 2 days old: inside the wait window, not yet a candidate.
        fixture.send(
            "Fresh",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 2 * DAY,
            "t2",
        );
        // 30 days old: beyond MAX_AGE_DAYS.
        fixture.send(
            "Old",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 30 * DAY,
            "t3",
        );
        // 5 days old but already answered by a foreign reply.
        fixture.send(
            "Answered",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t4",
        );
        fixture.receive("other@example.invalid", NOW - 4 * DAY, "t4");
        // 5 days old, pure self-mail: skipped.
        fixture.send(
            "Note to self",
            r#"[{"address":"me@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t5",
        );
        // 5 days old, FYI forward without request: skipped.
        fixture.send_with_body(
            "Fwd: Newsletter",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t6",
            "FYI",
        );

        let found = scan_sent(&fixture.conn, NOW, CHECK_BATCH).expect("scan");
        let ids: Vec<i64> = found.iter().map(|c| c.message_id).collect();
        assert_eq!(ids, vec![candidate]);
    }

    #[test]
    fn ineligible_first_page_does_not_starve_older_candidates() {
        let fixture = Fixture::new();
        // Fill the candidate window with 60 ineligible self-mails (all ~5
        // days old, newest first). Under the old LIMIT-before-filter code,
        // the first page of 50 would be entirely self-mail and the eligible
        // older message below would never be reached.
        for i in 0..60 {
            fixture.send(
                &format!("Self note {i}"),
                r#"[{"address":"me@example.invalid"}]"#,
                NOW - 5 * DAY - (i as i64) * 60 * 1000,
                &format!("self-{i}"),
            );
        }
        // One eligible older message (6 days old, foreign recipient).
        let eligible = fixture.send(
            "Real question",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 6 * DAY,
            "eligible-1",
        );
        let found = scan_sent(&fixture.conn, NOW, CHECK_BATCH).expect("scan");
        let ids: Vec<i64> = found.iter().map(|c| c.message_id).collect();
        assert!(
            ids.contains(&eligible),
            "eligible older message must not be starved by ineligible first page; got {ids:?}"
        );
    }

    #[test]
    fn resolve_answered_marks_replied_threads() {
        let fixture = Fixture::new();
        let sent = fixture.send(
            "Question",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t1",
        );
        fixture
            .conn
            .execute(
                "INSERT INTO followups(message_id,thread_key,state,expects_reply,checked_at)
                 VALUES(?1,'t1','waiting',1,?2)",
                params![sent, NOW - 5 * DAY],
            )
            .expect("followup");
        // No reply yet: nothing resolves.
        assert_eq!(resolve_answered(&fixture.conn, NOW).expect("resolve"), 0);
        // Foreign reply arrives: resolves.
        fixture.receive("other@example.invalid", NOW - DAY, "t1");
        assert_eq!(resolve_answered(&fixture.conn, NOW).expect("resolve"), 1);
        // Own reply does not resolve.
        let sent2 = fixture.send(
            "Another",
            r#"[{"address":"other@example.invalid"}]"#,
            NOW - 5 * DAY,
            "t2",
        );
        fixture
            .conn
            .execute(
                "INSERT INTO followups(message_id,thread_key,state,expects_reply,checked_at)
                 VALUES(?1,'t2','waiting',1,?2)",
                params![sent2, NOW - 5 * DAY],
            )
            .expect("followup");
        fixture.receive("me@example.invalid", NOW - DAY, "t2");
        assert_eq!(resolve_answered(&fixture.conn, NOW).expect("resolve"), 0);
    }
}
