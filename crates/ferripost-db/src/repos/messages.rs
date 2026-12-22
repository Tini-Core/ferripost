//! Message repository.
//!
//! Covers envelope upsert (with Gmail `gm_msgid` cross-folder dedupe), body
//! storage with FTS5 + embedding-state refresh gated on a SHA-256 content
//! hash, flag updates, transactional deletes, and body backfill listing.
//! Header details and sender verification live in [`super::headers`].

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Result;

/// One recipient as stored in the `to_json` / `cc_json` columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    pub name: Option<String>,
    pub address: String,
}

/// Envelope-phase input for [`upsert_envelope`]

#[derive(Debug, Clone, Default)]
pub struct EnvelopeInput {
    pub uid: i64,
    pub gm_msgid: Option<String>,
    pub gm_thrid: Option<String>,
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub thread_key: String,
    pub subject: Option<String>,
    pub from_addr: Option<String>,
    pub from_name: Option<String>,
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
    pub reply_to: Vec<Recipient>,
    pub date: Option<i64>,
    pub internal_date: Option<i64>,
    pub size: Option<i64>,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
    pub has_attachments: bool,
    pub list_unsubscribe: bool,
    pub list_unsubscribe_url: Option<String>,
    pub list_unsubscribe_post: bool,
}

/// Attachment metadata stored with the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMeta {
    pub part_id: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<i64>,
    pub content_id: Option<String>,
}

/// Body-phase input for [`store_body`].
#[derive(Debug, Clone, Default)]
pub struct BodyInput {
    pub text_plain: Option<String>,
    pub html_raw: Option<String>,
    pub snippet: Option<String>,
    pub attachments: Vec<AttachmentMeta>,
    pub has_visible_attachments: bool,
}

/// A row of the `messages` table (subset used by the repos).
#[derive(Debug, Clone, PartialEq)]
pub struct MessageRecord {
    pub id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub uid: i64,
    pub gm_msgid: Option<String>,
    pub gm_thrid: Option<String>,
    pub message_id: Option<String>,
    pub thread_key: String,
    pub subject: Option<String>,
    pub from_addr: Option<String>,
    pub from_name: Option<String>,
    pub date: Option<i64>,
    pub internal_date: Option<i64>,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    pub body_state: String,
    pub snippet: Option<String>,
}

/// A row of `message_bodies` joined with its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageBodyRecord {
    pub message_id: i64,
    pub text_plain: Option<String>,
    pub html_raw: Option<String>,
}

/// Outcome of [`upsert_envelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeOutcome {
    /// Inserted a new message row.
    Inserted { message_id: i64, thread_key: String },
    /// Updated an existing `(folder_id, uid)` row.
    Updated { message_id: i64, thread_key: String },
    /// Skipped: Gmail `gm_msgid` already present in another folder.
    DuplicateGmailMessage,
}

fn flag_int(flag: bool) -> i64 {
    if flag { 1 } else { 0 }
}

/// Recipients as stored in the `*_json` columns.
pub fn recipients_json(list: &[Recipient]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".to_string())
}

/// Fold `ß` to `ss` for the trigram FTS index (migration 021).
fn fold_sharp_s(value: &str) -> String {
    value.replace('ß', "ss")
}

/// Compute the SHA-256 hash of the fields that affect the message search index.
fn content_hash(
    subject: &str,
    sender: &str,
    recipients: &str,
    body_state: &str,
    body_text: &str,
    attachments: &[String],
) -> String {
    let payload = serde_json::to_string(&(
        subject,
        sender,
        recipients,
        body_state,
        body_text,
        attachments,
    ))
    .unwrap_or_default();
    let digest = Sha256::digest(payload.as_bytes());
    hex_encode(&digest)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 15)] as char);
    }
    out
}

/// Everything the search looks through: whole words, and parts of words.
pub(crate) const FULL_TEXT_TABLES: [&str; 2] = ["message_words", "messages_fts"];

/// Rebuild the full-text rows and the `message_embedding_state` content hash from
/// the current local snapshot. When the hash is unchanged the existing FTS
/// row and vector are kept; otherwise the vector is invalidated.
pub fn refresh_message_search_index(db: &Connection, message_id: i64) -> Result<()> {
    let row = db
        .query_row(
            "SELECT m.subject, m.from_addr, m.from_name, m.to_json, m.cc_json,
                    m.snippet, m.body_state, b.text_plain, b.html_raw
             FROM messages m
             LEFT JOIN message_bodies b ON b.message_id = m.id
             WHERE m.id = ?1",
            params![message_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                ))
            },
        )
        .optional()?;
    let Some((
        subject,
        from_addr,
        from_name,
        to_json,
        cc_json,
        snippet,
        body_state,
        text_plain,
        html_raw,
    )) = row
    else {
        return Ok(());
    };

    let attachments: Vec<String> = {
        let mut stmt = db.prepare(
            "SELECT filename FROM attachments
             WHERE message_id = ?1 AND filename IS NOT NULL ORDER BY id",
        )?;
        stmt.query_map(params![message_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let recipients = recipients_for_search(to_json.as_deref(), cc_json.as_deref());
    let body_text = text_plain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| html_raw.as_deref().map(html_to_text))
        .filter(|s| !s.is_empty())
        .or(snippet)
        .unwrap_or_default();
    let searchable_body = std::iter::once(body_text.as_str())
        .chain(attachments.iter().map(String::as_str))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(100_000)
        .collect::<String>();
    let sender = format!(
        "{} {}",
        from_name.as_deref().unwrap_or(""),
        from_addr.as_deref().unwrap_or("")
    )
    .trim()
    .to_string();

    let hash = content_hash(
        subject.as_deref().unwrap_or(""),
        &sender,
        &recipients,
        &body_state,
        &body_text,
        &attachments,
    );

    let previous: Option<String> = db
        .query_row(
            "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
            params![message_id],
            |r| r.get(0),
        )
        .optional()?;

    let fts_exists: bool = db
        .query_row(
            "SELECT 1 FROM messages_fts_docsize WHERE id = ?1",
            params![message_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    let unchanged = previous.as_deref() == Some(hash.as_str()) && fts_exists;
    if !unchanged {
        let columns = [
            subject.as_deref().unwrap_or(""),
            &sender,
            &recipients,
            &searchable_body,
        ]
        .map(fold_sharp_s);
        let [subject, sender, recipients, body] = &columns;
        for table in FULL_TEXT_TABLES {
            db.prepare_cached(&format!("DELETE FROM {table} WHERE rowid = ?1"))?
                .execute([message_id])?;
            db.prepare_cached(&format!(
                "INSERT INTO {table} (rowid, subject, sender, recipients, body)
                 VALUES (?1, ?2, ?3, ?4, ?5)"
            ))?
            .execute(params![message_id, subject, sender, recipients, body])?;
        }
    }

    if previous.as_deref() != Some(hash.as_str()) {
        // An old vector must not produce wrong hits during the rebuild.
        db.execute(
            "DELETE FROM message_vectors WHERE message_id = ?1",
            params![message_id],
        )?;
    }

    let now = now_ms();
    db.execute(
        "INSERT INTO message_embedding_state
           (message_id, content_hash, embedded_hash, embedding_model, indexed_at, updated_at)
         VALUES (?1, ?2, NULL, NULL, NULL, ?3)
         ON CONFLICT(message_id) DO UPDATE SET
           embedded_hash = CASE
             WHEN message_embedding_state.content_hash = excluded.content_hash
               THEN message_embedding_state.embedded_hash ELSE NULL END,
           embedding_model = CASE
             WHEN message_embedding_state.content_hash = excluded.content_hash
               THEN message_embedding_state.embedding_model ELSE NULL END,
           indexed_at = CASE
             WHEN message_embedding_state.content_hash = excluded.content_hash
               THEN message_embedding_state.indexed_at ELSE NULL END,
           content_hash = excluded.content_hash,
           updated_at = excluded.updated_at",
        params![message_id, hash, now],
    )?;
    Ok(())
}

/// Extract `"name address"` pairs from recipient JSON columns for search.
fn recipients_for_search(to_json: Option<&str>, cc_json: Option<&str>) -> String {
    [to_json, cc_json]
        .into_iter()
        .flatten()
        .flat_map(|json| {
            serde_json::from_str::<Vec<Recipient>>(json)
                .unwrap_or_default()
                .into_iter()
                .map(|r| {
                    format!("{} {}", r.name.as_deref().unwrap_or(""), r.address)
                        .trim()
                        .to_string()
                })
                .collect::<Vec<_>>()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// HTML beyond this many bytes adds nothing to search or prompts.
const MAX_HTML_TO_TEXT: usize = 2 * 1024 * 1024;

/// Minimal HTML-to-text for search indexing and prompts: drops tags, comments
/// and the contents of `head`, `style` and `script`, decodes the common
/// entities and collapses whitespace. Not a sanitizer: rendering sanitizes
/// separately.
pub fn html_to_text(html: &str) -> String {
    let mut rest = ferripost_core::truncate_utf8(html, MAX_HTML_TO_TEXT);
    let mut out = String::with_capacity(rest.len() / 2);
    while let Some(start) = rest.find('<') {
        push_decoded(&mut out, &rest[..start]);
        let tag = &rest[start + 1..];
        let is_tag =
            tag.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'));
        if !is_tag {
            out.push('<');
            rest = tag;
            continue;
        }
        out.push(' ');
        let end_marker = if tag.starts_with("!--") { "-->" } else { ">" };
        let Some(end) = tag.find(end_marker) else {
            return collapse_whitespace(&out);
        };
        rest = &tag[end + end_marker.len()..];
        let name = tag
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        if let Some(hidden) = ["head", "style", "script"]
            .into_iter()
            .find(|hidden| name.eq_ignore_ascii_case(hidden))
        {
            // Without a closing tag nothing after it is visible text either.
            rest = find_closing_tag(rest, hidden).map_or("", |at| &rest[at..]);
        }
    }
    push_decoded(&mut out, rest);
    collapse_whitespace(&out)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_closing_tag(html: &str, name: &str) -> Option<usize> {
    html.match_indices("</").map(|(at, _)| at).find(|at| {
        html.as_bytes()
            .get(at + 2..at + 2 + name.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes()))
    })
}

/// Appends `text` with its entities decoded. Unknown entities become a space.
fn push_decoded(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let entity = &rest[start + 1..];
        let length = entity
            .bytes()
            .take(12)
            .position(|b| !b.is_ascii_alphanumeric() && b != b'#');
        let Some(length) = length.filter(|&at| at > 0 && entity.as_bytes()[at] == b';') else {
            out.push('&');
            rest = entity;
            continue;
        };
        out.push(decode_entity(&entity[..length]).unwrap_or(' '));
        rest = &entity[length + 1..];
    }
    out.push_str(rest);
}

fn decode_entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control());
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "Auml" => 'Ä',
        "Ouml" => 'Ö',
        "Uuml" => 'Ü',
        "szlig" => 'ß',
        "euro" => '€',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "bdquo" => '„',
        "ldquo" => '“',
        "rdquo" => '”',
        "rsquo" => '’',
        _ => return None,
    })
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Envelope phase: insert the message, or update flags/metadata when the
/// `(folder_id, uid)` row already exists. Gmail `gm_msgid` dedupe skips
/// cross-folder duplicates. Returns the outcome.
pub fn upsert_envelope(
    db: &Connection,
    account_id: i64,
    folder_id: i64,
    env: &EnvelopeInput,
) -> Result<EnvelopeOutcome> {
    let existing: Option<(i64, String)> = db
        .query_row(
            "SELECT id, thread_key FROM messages WHERE folder_id = ?1 AND uid = ?2",
            params![folder_id, env.uid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let refs = if env.references.is_empty() {
        None
    } else {
        Some(env.references.join(" "))
    };
    let to_json = recipients_json(&env.to);
    let cc_json = recipients_json(&env.cc);
    let reply_to_json = if env.reply_to.is_empty() {
        None
    } else {
        Some(recipients_json(&env.reply_to))
    };
    let lu_url = env
        .list_unsubscribe_url
        .as_deref()
        .map(|u| u.chars().take(2000).collect::<String>());

    if let Some((id, thread_key)) = existing {
        db.execute(
            "UPDATE messages SET
               gm_msgid = ?1, gm_thrid = ?2, message_id = ?3, in_reply_to = ?4, refs = ?5,
               subject = ?6, from_addr = ?7, from_name = ?8, to_json = ?9, cc_json = ?10,
               reply_to = ?11, date = ?12, internal_date = ?13, size = ?14,
               seen = ?15, flagged = ?16, answered = ?17, draft = ?18,
               has_attachments = ?19, list_unsubscribe = ?20,
               list_unsubscribe_url = ?21, list_unsubscribe_post = ?22
             WHERE id = ?23",
            params![
                env.gm_msgid,
                env.gm_thrid,
                env.message_id,
                env.in_reply_to,
                refs,
                env.subject,
                env.from_addr,
                env.from_name,
                to_json,
                cc_json,
                reply_to_json,
                env.date,
                env.internal_date,
                env.size,
                flag_int(env.seen),
                flag_int(env.flagged),
                flag_int(env.answered),
                flag_int(env.draft),
                flag_int(env.has_attachments),
                flag_int(env.list_unsubscribe),
                lu_url,
                flag_int(env.list_unsubscribe_post),
                id,
            ],
        )?;
        refresh_message_search_index(db, id)?;
        return Ok(EnvelopeOutcome::Updated {
            message_id: id,
            thread_key,
        });
    }

    // Gmail dedupe: the same mail can arrive via several synced folders.
    if let Some(gm) = &env.gm_msgid {
        let dupe: Option<i64> = db
            .query_row(
                "SELECT id FROM messages
                 WHERE account_id = ?1 AND gm_msgid = ?2 AND folder_id != ?3
                 LIMIT 1",
                params![account_id, gm, folder_id],
                |r| r.get(0),
            )
            .optional()?;
        if dupe.is_some() {
            return Ok(EnvelopeOutcome::DuplicateGmailMessage);
        }
    }

    db.execute(
        "INSERT INTO messages (
           account_id, folder_id, uid, gm_msgid, gm_thrid, message_id, in_reply_to, refs,
           thread_key, subject, from_addr, from_name, to_json, cc_json, reply_to,
           date, internal_date, size, seen, flagged, answered, draft, has_attachments,
           list_unsubscribe, list_unsubscribe_url, list_unsubscribe_post
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26)",
        params![
            account_id,
            folder_id,
            env.uid,
            env.gm_msgid,
            env.gm_thrid,
            env.message_id,
            env.in_reply_to,
            refs,
            env.thread_key,
            env.subject,
            env.from_addr,
            env.from_name,
            to_json,
            cc_json,
            reply_to_json,
            env.date,
            env.internal_date,
            env.size,
            flag_int(env.seen),
            flag_int(env.flagged),
            flag_int(env.answered),
            flag_int(env.draft),
            flag_int(env.has_attachments),
            flag_int(env.list_unsubscribe),
            lu_url,
            flag_int(env.list_unsubscribe_post),
        ],
    )?;
    let message_id = db.last_insert_rowid();
    refresh_message_search_index(db, message_id)?;
    Ok(EnvelopeOutcome::Inserted {
        message_id,
        thread_key: env.thread_key.clone(),
    })
}

/// Body phase: store text/HTML, replace attachment metadata, mark
/// `body_state = 'full'`, and refresh FTS5 + embedding state. Runs in the
/// caller's transaction when supplied via [`store_body_in_tx`].
pub fn store_body(db: &Connection, message_id: i64, body: &BodyInput) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    store_body_in_tx(&tx, message_id, body)?;
    tx.commit()?;
    Ok(())
}

/// [`store_body`] inside an existing transaction.
pub fn store_body_in_tx(tx: &Transaction<'_>, message_id: i64, body: &BodyInput) -> Result<()> {
    let exists: Option<String> = tx
        .query_row(
            "SELECT body_state FROM messages WHERE id = ?1",
            params![message_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(());
    }

    tx.execute(
        "INSERT INTO message_bodies (message_id, text_plain, html_raw) VALUES (?1, ?2, ?3)
         ON CONFLICT(message_id) DO UPDATE SET
           text_plain = excluded.text_plain, html_raw = excluded.html_raw",
        params![message_id, body.text_plain, body.html_raw],
    )?;

    tx.execute(
        "DELETE FROM attachments WHERE message_id = ?1",
        params![message_id],
    )?;
    for att in &body.attachments {
        tx.execute(
            "INSERT INTO attachments (message_id, part_id, filename, mime_type, size, content_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                message_id,
                att.part_id,
                att.filename,
                att.mime_type,
                att.size,
                att.content_id
            ],
        )?;
    }

    tx.execute(
        "UPDATE messages SET body_state = 'full', snippet = ?1, has_attachments = ?2
         WHERE id = ?3",
        params![
            body.snippet,
            flag_int(body.has_visible_attachments),
            message_id
        ],
    )?;

    refresh_message_search_index(tx, message_id)?;
    Ok(())
}

/// One flag update entry for [`apply_flag_updates`].
#[derive(Debug, Clone)]
pub struct FlagUpdate {
    pub uid: i64,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
}

/// Apply server flags for a batch of UIDs in one transaction. Returns the
/// thread keys whose messages actually changed.
pub fn apply_flag_updates(
    tx: &Transaction<'_>,
    folder_id: i64,
    updates: &[FlagUpdate],
) -> Result<Vec<String>> {
    let mut changed = std::collections::HashSet::new();
    for u in updates {
        let row: Option<(i64, String, i64, i64, i64)> = tx
            .query_row(
                "SELECT id, thread_key, seen, flagged, answered FROM messages
                 WHERE folder_id = ?1 AND uid = ?2",
                params![folder_id, u.uid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((id, thread_key, seen, flagged, answered)) = row else {
            continue;
        };
        let (ns, nf, na) = (flag_int(u.seen), flag_int(u.flagged), flag_int(u.answered));
        if seen == ns && flagged == nf && answered == na {
            continue;
        }
        tx.execute(
            "UPDATE messages SET seen = ?1, flagged = ?2, answered = ?3 WHERE id = ?4",
            params![ns, nf, na, id],
        )?;
        changed.insert(thread_key);
    }
    Ok(changed.into_iter().collect())
}

/// Atomically delete messages along with their full-text and embedding-state
/// entries. Vectors go with the message. Uses `json_each` so large batches never hit the parameter limit.
pub fn delete_messages_by_ids(tx: &Transaction<'_>, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let ids_json = serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string());
    for table in FULL_TEXT_TABLES {
        tx.execute(
            &format!("DELETE FROM {table} WHERE rowid IN (SELECT value FROM json_each(?1))"),
            params![ids_json],
        )?;
    }
    tx.execute(
        "DELETE FROM message_embedding_state WHERE message_id IN (SELECT value FROM json_each(?1))",
        params![ids_json],
    )?;
    tx.execute(
        "DELETE FROM messages WHERE id IN (SELECT value FROM json_each(?1))",
        params![ids_json],
    )?;
    Ok(())
}

/// A message waiting for body backfill (ref: partial index
/// `idx_msg_body_pending`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBodyBackfill {
    pub id: i64,
    pub uid: i64,
    pub size: i64,
}

/// After this many failures a body is only fetched when the mail is opened.
const MAX_BODY_ATTEMPTS: i64 = 3;
const MAX_BACKFILL_BYTES: i64 = 64 * 1024 * 1024;

/// Queues mail for another download that could not be decrypted so far, for
/// after the user added a key.
pub fn retry_undecrypted_mail(tx: &Transaction<'_>) -> Result<usize> {
    Ok(tx.execute(
        "UPDATE messages SET body_state = 'none', body_attempts = 0
         WHERE id IN (SELECT message_id FROM message_security WHERE decryption = 'failed')",
        [],
    )?)
}

/// List messages of a folder that still need their body fetched, newest
/// first. Uses the partial index `idx_msg_body_pending` (`body_state='none'`).
/// Messages older than `since_ms` or larger than 64 MiB wait until opened.
pub fn list_pending_body_backfill(
    db: &Connection,
    folder_id: i64,
    since_ms: i64,
    limit: usize,
) -> Result<Vec<PendingBodyBackfill>> {
    let mut stmt = db.prepare(
        "SELECT id, uid, coalesce(size, 0)
         FROM messages
         WHERE folder_id = ?1 AND body_state = 'none' AND body_attempts < ?2
           AND coalesce(date, internal_date, ?3) >= ?3
           AND coalesce(size, 0) <= ?4
         ORDER BY coalesce(date, internal_date, 0) DESC
         LIMIT ?5",
    )?;
    let rows = stmt
        .query_map(
            params![
                folder_id,
                MAX_BODY_ATTEMPTS,
                since_ms,
                MAX_BACKFILL_BYTES,
                limit as i64
            ],
            |r| {
                Ok(PendingBodyBackfill {
                    id: r.get(0)?,
                    uid: r.get(1)?,
                    size: r.get(2)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Increment the body fetch attempt counter (failed fetches survive
/// restarts so broken messages are not retried forever).
pub fn record_body_attempt(db: &Connection, message_id: i64) -> Result<()> {
    db.execute(
        "UPDATE messages SET body_attempts = body_attempts + 1 WHERE id = ?1",
        params![message_id],
    )?;
    Ok(())
}
