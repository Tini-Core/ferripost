//! Thread detail view, mailbox counts and thread-level helpers

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::repos::messages::Recipient;

/// One message in a thread detail view.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadMessageDetail {
    pub id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
    pub reply_to: Vec<Recipient>,
    pub date: Option<i64>,
    pub seen: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub body_state: String,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
    pub list_unsubscribe: bool,
    /// Remote images allowed per the allowlist policy (SEC-9).
    pub remote_images_allowed: bool,
    /// The mail server confirmed that the sender's domain sent this mail.
    pub sender_domain_verified: bool,
    /// `true` when the message is end-to-end encrypted.
    pub e2e_encrypted: bool,
}

/// Thread counts per mailbox for the segmented control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MailboxCounts {
    pub inbox: i64,
    pub sent: i64,
    pub spam: i64,
}

/// The names under which the mail servers of a thread's accounts report
/// sender checks.
pub fn thread_authserv_ids(db: &Connection, thread_key: &str) -> Result<Vec<String>> {
    let mut stmt =
        db.prepare_cached("SELECT DISTINCT account_id FROM messages WHERE thread_key = ?1")?;
    let accounts = stmt
        .query_map([thread_key], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut names = Vec::new();
    for account in accounts {
        names.extend(super::own_authserv_ids(db, account)?);
    }
    Ok(names)
}

/// All messages of a thread, oldest first, with bodies and the remote-image
/// allowlist decision applied.
#[allow(clippy::too_many_arguments)]
pub fn get_thread_messages(
    db: &Connection,
    thread_key: &str,
    local_only: bool,
    remote_default: bool,
    verified_only: bool,
    trusted_authserv_ids: &[&str],
) -> Result<Vec<ThreadMessageDetail>> {
    let mut stmt = db.prepare(
        "SELECT m.id, m.account_id, m.folder_id, m.subject, m.from_name, m.from_addr,
                m.to_json, m.cc_json, m.reply_to, m.date, m.seen, m.flagged,
                m.has_attachments, m.body_state, m.list_unsubscribe,
                b.text_plain, b.html_raw,
                h.raw_headers, h.raw_headers_truncated,
                s.encrypted AS sec_encrypted
         FROM messages m
         LEFT JOIN message_bodies b ON b.message_id = m.id
         LEFT JOIN message_header_details h ON h.message_id = m.id
         LEFT JOIN message_security s ON s.message_id = m.id
         WHERE m.thread_key = ?1
         ORDER BY coalesce(m.date, m.internal_date, 0) ASC",
    )?;

    let rows = stmt
        .query_map(params![thread_key], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, i64>(11)?,
                r.get::<_, i64>(12)?,
                r.get::<_, String>(13)?,
                r.get::<_, i64>(14)?,
                r.get::<_, Option<String>>(15)?,
                r.get::<_, Option<String>>(16)?,
                r.get::<_, Option<String>>(17)?,
                r.get::<_, Option<i64>>(18)?,
                r.get::<_, Option<i64>>(19)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Load per-sender allowlist settings.
    let mut allowlist: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut stmt =
            db.prepare("SELECT key FROM settings WHERE key LIKE 'images.allow.%' AND value = '1'")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for k in keys {
            if let Some(addr) = k.strip_prefix("images.allow.") {
                allowlist.insert(addr.to_lowercase());
            }
        }
    }

    let mut out = Vec::with_capacity(rows.len());
    for (
        id,
        account_id,
        folder_id,
        subject,
        from_name,
        from_addr,
        to_json,
        cc_json,
        reply_to,
        date,
        seen,
        flagged,
        has_attachments,
        body_state,
        list_unsubscribe,
        text_plain,
        html_raw,
        raw_headers,
        raw_headers_truncated,
        sec_encrypted,
    ) in rows
    {
        let e2e_encrypted = sec_encrypted == Some(1);
        let from_addr_lower = from_addr.as_deref().map(str::to_lowercase);
        let sender_allowlisted = from_addr_lower
            .as_deref()
            .is_some_and(|a| allowlist.contains(a));

        let (remote_images_allowed, sender_domain_verified) = {
            let headers = raw_headers.map(|raw| crate::repos::headers::MessageHeaderDetails {
                message_id: id,
                raw_headers: raw,
                raw_headers_truncated: raw_headers_truncated == Some(1),
                ..Default::default()
            });
            let verified = headers.as_ref().is_some_and(|headers| {
                crate::repos::headers::is_sender_domain_verified(
                    headers,
                    from_addr.as_deref(),
                    trusted_authserv_ids,
                )
            });
            let allowed = crate::repos::headers::is_remote_images_allowed(
                local_only,
                remote_default,
                verified_only,
                sender_allowlisted,
                e2e_encrypted,
                headers.as_ref(),
                from_addr.as_deref(),
                trusted_authserv_ids,
            );
            (allowed, verified)
        };

        out.push(ThreadMessageDetail {
            id,
            account_id,
            folder_id,
            subject,
            from_name,
            from_addr: from_addr.clone(),
            to: to_json
                .as_deref()
                .and_then(|j| serde_json::from_str(j).ok())
                .unwrap_or_default(),
            cc: cc_json
                .as_deref()
                .and_then(|j| serde_json::from_str(j).ok())
                .unwrap_or_default(),
            reply_to: reply_to
                .as_deref()
                .and_then(|j| serde_json::from_str(j).ok())
                .unwrap_or_default(),
            date,
            seen: seen != 0,
            flagged: flagged != 0,
            has_attachments: has_attachments != 0,
            body_state,
            body_text: text_plain,
            body_html: html_raw,
            list_unsubscribe: list_unsubscribe != 0,
            remote_images_allowed,
            sender_domain_verified,
            e2e_encrypted,
        });
    }
    Ok(out)
}

/// Thread counts per mailbox (for the segmented control), optionally per
/// account. Reads the covering index `idx_msg_folder_thread`.
pub fn get_mailbox_counts(db: &Connection, account_id: Option<i64>) -> Result<MailboxCounts> {
    let count_for = |special: &str| -> Result<i64> {
        let n: i64 = db.query_row(
            "SELECT count(DISTINCT m.thread_key) FROM folders f
             CROSS JOIN messages m INDEXED BY idx_msg_folder_thread ON m.folder_id = f.id
             WHERE f.special_use = ?1 AND (?2 IS NULL OR f.account_id = ?2)",
            params![special, account_id],
            |r| r.get(0),
        )?;
        Ok(n)
    };
    Ok(MailboxCounts {
        inbox: count_for("\\Inbox")?,
        sent: count_for("\\Sent")?,
        spam: count_for("\\Junk")?,
    })
}

/// Override the AI category for all messages of a thread (explicit user
/// action — routed through the dedicated per-message setter).
pub fn override_thread_category(
    db: &Connection,
    thread_key: &str,
    category: Option<&str>,
) -> Result<()> {
    let ids: Vec<i64> = {
        let mut stmt = db.prepare("SELECT id FROM messages WHERE thread_key = ?1")?;
        stmt.query_map(params![thread_key], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for id in ids {
        crate::repos::settings_ai::set_user_override_category(db, id, category)?;
    }
    Ok(())
}

/// Find a message id by `(account_id, message_id header)` for thread-key
/// lookup on ingest (uses index `idx_msg_account_msgid`).
pub fn find_message_by_header_id(
    db: &Connection,
    account_id: i64,
    message_id: &str,
) -> Result<Option<i64>> {
    let row = db
        .query_row(
            "SELECT id FROM messages WHERE account_id = ?1 AND message_id = ?2 LIMIT 1",
            params![account_id, message_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row)
}
