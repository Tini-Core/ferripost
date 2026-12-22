//! Keeps a vector for every mail that search covers.

use std::sync::Arc;

use ferripost_core::{AppError, ProtectedMailClass, TargetLocality, is_ai_dispatch_allowed};
use ferripost_db::DbHandle;
use ferripost_db::repos::html_to_text;
use rusqlite::{Connection, OptionalExtension, params};

use super::{EMBEDDING_MODEL, Embedder, TextKind, Vector};
use crate::triage::pgp_ai_policy;

/// Small enough that a search in between does not wait for long.
const BATCH: usize = 8;
/// Passage body cap (chars) before embedding.
const MAX_PASSAGE_CHARS: usize = 1200;

static EMBED_IMAGE_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\[image:[^\]]*\]").expect("valid regex"));
static EMBED_URL_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"https?://\S+").expect("valid regex"));
static EMBED_PARENS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\([\s,]*\)").expect("valid regex"));
static EMBED_DASHES_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"[-_=*]{4,}").expect("valid regex"));
static EMBED_WS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\s+").expect("valid regex"));

/// Removes addresses and decoration that would outweigh the text of receipts.
pub(super) fn clean_for_embedding(text: &str) -> String {
    let step = EMBED_IMAGE_RE.replace_all(text, " ");
    let step = EMBED_URL_RE.replace_all(&step, " ");
    let step = EMBED_PARENS_RE.replace_all(&step, " ");
    let step = EMBED_DASHES_RE.replace_all(&step, " ");
    EMBED_WS_RE.replace_all(&step, " ").trim().to_owned()
}

/// Composes the passage text of one message: subject, sender line, cleaned body, attachment names.
pub(super) fn passage_text(
    subject: Option<&str>,
    from_name: Option<&str>,
    from_addr: Option<&str>,
    body: &str,
    attachment_names: Option<&str>,
) -> String {
    let cleaned = clean_for_embedding(body);
    let body: String = cleaned.chars().take(MAX_PASSAGE_CHARS).collect();
    let sender = from_name.or(from_addr).unwrap_or("");
    let attachments = match attachment_names {
        Some(names) if !names.is_empty() => format!("\nAnhaenge: {names}"),
        _ => String::new(),
    };
    format!(
        "{}\nVon: {}\n{}{}",
        subject.unwrap_or(""),
        sender,
        body,
        attachments
    )
}

/// How far the index is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexCounts {
    pub eligible: i64,
    pub indexed: i64,
}

pub fn index_counts(conn: &Connection) -> rusqlite::Result<IndexCounts> {
    conn.query_row(
        "SELECT count(*),
                count(*) FILTER (WHERE s.embedded_hash = s.content_hash AND s.embedding_model = ?1)
         FROM messages m
         JOIN message_bodies b ON b.message_id = m.id
         JOIN folders f ON f.id = m.folder_id
         LEFT JOIN message_embedding_state s ON s.message_id = m.id
         WHERE m.body_state = 'full'
           AND f.special_use IN ('\\Inbox', '\\Sent', '\\Archive')",
        [EMBEDDING_MODEL],
        |row| {
            Ok(IndexCounts {
                eligible: row.get(0)?,
                indexed: row.get(1)?,
            })
        },
    )
}

/// A mail without a current vector.
struct Pending {
    id: i64,
    passage: String,
    content_hash: String,
}

/// The newest mail first. Encrypted and signed mail counts only where the
/// user's AI policy allows it.
fn select_pending(conn: &Connection) -> rusqlite::Result<Vec<Pending>> {
    let policy = pgp_ai_policy(conn);
    let allowed = |class| is_ai_dispatch_allowed(policy, class, TargetLocality::Local);
    // The first condition repeats the partial index of migration 040.
    let sql = format!(
        "SELECT m.id, m.subject, m.from_name, m.from_addr, b.text_plain, b.html_raw,
                (SELECT group_concat(coalesce(a.filename, ''), ' ')
                 FROM attachments a WHERE a.message_id = m.id),
                s.content_hash
         FROM message_embedding_state s
         CROSS JOIN messages m ON m.id = s.message_id
         JOIN message_bodies b ON b.message_id = m.id
         JOIN folders f ON f.id = m.folder_id
         LEFT JOIN message_security sec ON sec.message_id = m.id
         WHERE (s.embedded_hash IS NULL
                OR s.embedded_hash != s.content_hash
                OR s.embedding_model IS NULL
                OR s.embedding_model != '{EMBEDDING_MODEL}')
           AND m.body_state = 'full'
           AND f.special_use IN ('\\Inbox', '\\Sent', '\\Archive')
           AND (?1 OR coalesce(sec.encrypted, 0) = 0)
           AND (?2 OR coalesce(sec.encrypted, 0) != 0
                OR lower(coalesce(sec.signature, '')) IN ('', 'none'))
         ORDER BY m.date DESC
         LIMIT ?3"
    );
    conn.prepare(&sql)?
        .query_map(
            params![
                allowed(ProtectedMailClass::Encrypted),
                allowed(ProtectedMailClass::SignedOnly),
                BATCH as i64
            ],
            |row| {
                let text = |index| row.get::<_, Option<String>>(index);
                let plain = text(4)?.filter(|plain| !plain.trim().is_empty());
                let body = match plain {
                    Some(plain) => plain,
                    None => html_to_text(&text(5)?.unwrap_or_default()),
                };
                Ok(Pending {
                    id: row.get(0)?,
                    passage: passage_text(
                        text(1)?.as_deref(),
                        text(2)?.as_deref(),
                        text(3)?.as_deref(),
                        &body,
                        text(6)?.as_deref(),
                    ),
                    content_hash: row.get(7)?,
                })
            },
        )?
        .collect()
}

/// Little-endian floats, the format of sqlite-vec.
fn vector_bytes(vector: &Vector) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

pub struct EmbeddingIndexer<E> {
    db: Arc<DbHandle>,
    embedder: E,
}

impl<E: Embedder> EmbeddingIndexer<E> {
    pub fn new(db: Arc<DbHandle>, embedder: E) -> Self {
        Self { db, embedder }
    }

    /// Adds the next few mails and says how many it looked at. 0 means that the
    /// index is complete.
    pub async fn run_batch(&self) -> Result<usize, AppError> {
        let batch = self
            .db
            .read(select_pending)
            .map_err(|_| AppError::Unavailable)?;
        if batch.is_empty() {
            return Ok(0);
        }
        let texts = batch.iter().map(|mail| mail.passage.clone()).collect();
        let vectors = self.embedder.embed(TextKind::Passage, texts).await?;
        if vectors.len() != batch.len() {
            return Err(AppError::Unavailable);
        }
        self.db
            .write(|tx| {
                for (mail, vector) in batch.iter().zip(&vectors) {
                    store(tx, mail, vector)?;
                }
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)?;
        Ok(batch.len())
    }
}

/// A mail that changed or went away in the meantime stays as it is.
fn store(tx: &Connection, mail: &Pending, vector: &Vector) -> rusqlite::Result<()> {
    let marked = tx
        .query_row(
            "UPDATE message_embedding_state
             SET embedded_hash = content_hash, embedding_model = ?1,
                 indexed_at = ?2, updated_at = ?2
             WHERE message_id = ?3 AND content_hash = ?4
             RETURNING message_id",
            params![
                EMBEDDING_MODEL,
                chrono::Utc::now().timestamp_millis(),
                mail.id,
                mail.content_hash
            ],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if marked.is_some() {
        tx.execute("DELETE FROM message_vecs WHERE rowid = ?1", [mail.id])?;
        tx.execute(
            "INSERT INTO message_vecs(rowid, embedding) VALUES (?1, ?2)",
            params![mail.id, vector_bytes(vector)],
        )?;
    }
    Ok(())
}
