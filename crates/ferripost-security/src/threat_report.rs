//! Loads everything the threat rules need for one stored message and combines
//! them with the stored model verdict.

use ferripost_db::repos::{get_message_header_details, html_to_text, received_checks};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{AuthResult, ThreatAssessment, ThreatInput, mail_signals};

type Result<T> = ferripost_db::Result<T>;

/// The rule input of a stored message, or `None` when it does not exist.
pub fn load_threat_input(conn: &Connection, message_id: i64) -> Result<Option<ThreatInput>> {
    let row = conn
        .query_row(
            "SELECT m.subject, m.from_name, m.from_addr, m.reply_to, b.text_plain, b.html_raw,
                    COALESCE((SELECT sent_count FROM contact_stats c
                              WHERE c.account_id = m.account_id AND c.addr = lower(m.from_addr)), 0)
             FROM messages m LEFT JOIN message_bodies b ON b.message_id = m.id
             WHERE m.id = ?1",
            [message_id],
            |row| {
                Ok((
                    ThreatInput {
                        subject: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        sender_name: row.get(1)?,
                        sender_address: row.get(2)?,
                        html: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        known_sender: row.get::<_, i64>(6)? > 0,
                        ..ThreatInput::default()
                    },
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((mut input, reply_to, text)) = row else {
        return Ok(None);
    };
    input.reply_to = json_addresses(reply_to.as_deref());
    input.text = match text {
        Some(text) if !text.trim().is_empty() => text,
        _ => html_to_text(&input.html),
    };
    input.attachment_names = conn
        .prepare_cached(
            "SELECT filename FROM attachments
             WHERE message_id = ?1 AND filename IS NOT NULL ORDER BY id LIMIT 50",
        )?
        .query_map([message_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some(headers) = get_message_header_details(conn, message_id)? {
        let checks = received_checks(&headers.raw_headers);
        input.spf = auth_result(checks.spf.as_deref());
        input.dkim = auth_result(checks.dkim.as_deref());
        input.dmarc = auth_result(checks.dmarc.as_deref());
        input.server_spam_flag = checks.spam_flag;
    }
    Ok(Some(input))
}

/// The security report shown above a message: local rules computed now plus the
/// verdict a decision model stored earlier.
pub fn threat_assessment(conn: &Connection, message_id: i64) -> Result<Option<ThreatAssessment>> {
    let Some(input) = load_threat_input(conn, message_id)? else {
        return Ok(None);
    };
    let in_junk = conn
        .query_row(
            "SELECT f.special_use = '\\Junk' FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.id = ?1",
            [message_id],
            |row| row.get::<_, Option<bool>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(false);
    Ok(Some(ThreatAssessment::new(
        mail_signals(&input),
        stored_model_scores(conn, message_id)?,
        in_junk,
    )))
}

/// Model name with the phishing and spam scores. A separate check fills in what
/// the triage decision left open.
#[allow(clippy::type_complexity)]
fn stored_model_scores(
    conn: &Connection,
    message_id: i64,
) -> Result<Option<(String, Option<f64>, Option<f64>)>> {
    let read = |sql: &str| {
        conn.query_row(sql, params![message_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<f64>>(1)?,
                row.get::<_, Option<f64>>(2)?,
            ))
        })
        .optional()
    };
    let triage = read("SELECT model, phishing, spam FROM ai_decisions WHERE message_id = ?1")?;
    let check = read("SELECT model, phishing, spam FROM mail_threat_checks WHERE message_id = ?1")?;
    Ok(match triage {
        Some((model, Some(phishing), spam)) => Some((
            model,
            Some(phishing),
            spam.or(check.and_then(|check| check.2)),
        )),
        _ => check,
    })
}

fn json_addresses(json: Option<&str>) -> Vec<String> {
    json.and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| Some(entry.get("address")?.as_str()?.to_owned()))
        .collect()
}

fn auth_result(word: Option<&str>) -> AuthResult {
    match word {
        Some("pass") => AuthResult::Pass,
        Some("fail") => AuthResult::Fail,
        Some("softfail") => AuthResult::Softfail,
        _ => AuthResult::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThreatLevel;

    fn conn() -> Connection {
        let conn = ferripost_db::open_in_memory().expect("database");
        conn.execute_batch(
            "INSERT INTO accounts(id, provider, credential_type, email, account_name, imap_host,
                                  imap_port, smtp_host, smtp_port, created_at)
               VALUES (1, 'imap', 'password', 'me@example.org', 'Me', 'h', 993, 'h', 465, 0);
             INSERT INTO folders(id, account_id, path, special_use)
               VALUES (1, 1, 'INBOX', '\\Inbox'), (2, 1, 'Junk', '\\Junk');
             INSERT INTO messages(id, account_id, folder_id, uid, subject, from_name, from_addr,
                                  reply_to, thread_key, date)
               VALUES (1, 1, 1, 1, 'Konto', 'PayPal', 'service@paypa1.com',
                       '[{\"name\":\"\",\"address\":\"a@elsewhere.example\"}]', 't1', 1);
             INSERT INTO message_bodies(message_id, html_raw)
               VALUES (1, '<p>Hallo <b>Welt</b></p>');
             INSERT INTO attachments(message_id, part_id, filename, mime_type)
               VALUES (1, '2', 'rechnung.pdf.exe', 'application/octet-stream');",
        )
        .expect("database");
        conn
    }

    #[test]
    fn the_rule_input_comes_from_the_stored_message() {
        let conn = conn();
        conn.execute_batch(
            "INSERT INTO message_header_details(message_id, raw_headers, fetched_at) VALUES (1,
               'Authentication-Results: mx.example.org; spf=softfail smtp.mailfrom=x;
 dkim=none; dkim=pass header.d=x; dmarc=fail header.from=paypa1.com
X-Spam-Flag: YES
', 1);
             INSERT INTO contact_stats(account_id, addr, sent_count)
               VALUES (1, 'service@paypa1.com', 2)
               ON CONFLICT(account_id, addr) DO UPDATE SET sent_count = excluded.sent_count;",
        )
        .expect("database");
        let input = load_threat_input(&conn, 1)
            .expect("database")
            .expect("a row");
        assert_eq!(input.text, "Hallo Welt");
        assert_eq!(input.reply_to, ["a@elsewhere.example"]);
        assert_eq!(input.attachment_names, ["rechnung.pdf.exe"]);
        assert_eq!(input.spf, AuthResult::Softfail);
        assert_eq!(input.dkim, AuthResult::Pass);
        assert_eq!(input.dmarc, AuthResult::Fail);
        assert!(input.server_spam_flag);
        assert!(input.known_sender);
        assert!(load_threat_input(&conn, 99).expect("database").is_none());
    }

    #[test]
    fn a_separate_check_fills_in_a_missing_spam_score() {
        let conn = conn();
        let before = threat_assessment(&conn, 1)
            .expect("database")
            .expect("a row");
        assert_eq!(before.model, None);
        assert_ne!(before.phishing.level, ThreatLevel::Clear);
        conn.execute_batch(
            "INSERT INTO ai_decisions(message_id, model, phishing, created_at)
               VALUES (1, 'triage', 1.9, 1);
             INSERT INTO mail_threat_checks(message_id, model, phishing, spam, created_at)
               VALUES (1, 'check', 0.1, 1.8, 1);
             UPDATE messages SET folder_id = 2;",
        )
        .expect("database");
        let after = threat_assessment(&conn, 1)
            .expect("database")
            .expect("a row");
        assert_eq!(after.model.as_deref(), Some("triage"));
        assert_eq!(after.phishing.model_score, Some(1.9));
        assert_eq!(after.spam.model_score, Some(1.8));
        assert!(after.in_junk);
    }
}
