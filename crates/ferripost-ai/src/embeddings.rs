//! 768-dim embeddings & the `EmbeddingIndexer`.
//!
//! - [`EmbeddingBackend`] is the pluggable model port: `embed_passages` /
//!   `embed_query` with the E5 `passage:`/`query:` prefixes, L2-normalized
//!   768-dim vectors. The real ONNX runtime (ort) plugs in behind the `ort`
//!   feature; until then [`UnavailableBackend`] degrades cleanly and tests
//!   use mocks — `cargo test` never needs the ~270 MB model binary.
//! - [`E5EmbeddingService`] implements both [`crate::EmbeddingService`] and
//!   [`ferripost_search::QueryEmbedder`] (empty vector = no vector channel).
//! - [`EmbeddingIndexer`] embeds pending messages in batches of
//!   [`EMBED_BATCH_SIZE`] with an optimistic `content_hash` staleness check,
//!   writing `message_vecs` + `message_embedding_state` in one transaction.
//! - [`OnnxModelStore`] manages the local model path/cache and respects
//!   `local_only` before any download.

use ferripost_core::{
    AiPolicyGate, AppError, ProtectedMailClass, ServiceFuture, TargetLocality,
    is_ai_dispatch_allowed,
};
use ferripost_db::DbHandle;
use rusqlite::{OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::providers::message_protection_class;
use crate::triage::pgp_ai_policy;

/// The embedding model (must match the `idx_embed_pending` partial index
/// literal in migration 040).
pub const EMBEDDING_MODEL: &str = "Xenova/multilingual-e5-base";
/// Vector dimension of `message_vecs` (migration 022) and this crate.
pub const EMBEDDING_DIMENSIONS: usize = 768;
/// Messages per embedding batch.
pub const EMBED_BATCH_SIZE: usize = 8;
/// Passage body cap (chars) before embedding.
pub const MAX_PASSAGE_CHARS: usize = 1200;
/// Query cap (chars) before embedding.
pub const MAX_QUERY_CHARS: usize = 1500;

/// E5 prefix for passage (document) embeddings.
pub fn passage_prefixed(text: &str) -> String {
    format!("passage: {text}")
}

/// E5 prefix for query embeddings.
pub fn query_prefixed(text: &str) -> String {
    format!("query: {text}")
}

/// L2-normalizes a vector in place (E5 models are used with normalized
/// embeddings; sqlite-vec KNN then ranks by inner product).
pub fn l2_normalize(vector: &mut [f32; EMBEDDING_DIMENSIONS]) {
    let norm: f32 = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vector.iter_mut() {
            *v /= norm;
        }
    }
}

/// The pluggable embedding model port. Implementations apply the E5
/// `passage:`/`query:` prefixes and return L2-normalized vectors.
pub trait EmbeddingBackend: Send + Sync {
    /// Embeds document texts (prefix `passage:` applied by the backend).
    fn embed_passages<'a>(
        &'a self,
        texts: &'a [String],
    ) -> ServiceFuture<'a, Vec<Box<[f32; EMBEDDING_DIMENSIONS]>>>;
    /// Embeds one query text (prefix `query:` applied by the backend).
    fn embed_query<'a>(
        &'a self,
        text: &'a str,
    ) -> ServiceFuture<'a, Box<[f32; EMBEDDING_DIMENSIONS]>>;
}

/// Backend used when no model runtime is linked: every call fails with
/// [`AppError::Unavailable`], and the [`ferripost_search::QueryEmbedder`] impl
/// degrades to "no vector channel" (empty vector) instead of erroring.
#[derive(Default)]
pub struct UnavailableBackend;

impl EmbeddingBackend for UnavailableBackend {
    fn embed_passages<'a>(
        &'a self,
        _texts: &'a [String],
    ) -> ServiceFuture<'a, Vec<Box<[f32; EMBEDDING_DIMENSIONS]>>> {
        Box::pin(async { Err(AppError::Unavailable) })
    }

    fn embed_query<'a>(
        &'a self,
        _text: &'a str,
    ) -> ServiceFuture<'a, Box<[f32; EMBEDDING_DIMENSIONS]>> {
        Box::pin(async { Err(AppError::Unavailable) })
    }
}

/// The platform backend. The ort-backed ONNX implementation plugs in here
/// behind the `ort` feature flag; without it, embeddings are unavailable and
/// search degrades to the other channels.
pub fn platform_backend() -> Arc<dyn EmbeddingBackend> {
    #[cfg(feature = "ort")]
    {
        Arc::new(ort_backend::OrtBackend::new())
    }
    #[cfg(not(feature = "ort"))]
    {
        Arc::new(UnavailableBackend)
    }
}

/// Placeholder for the ort-backed ONNX runtime (feature `ort`). The model
/// session wiring lands with the runtime dependency; until then it reports
/// unavailable like [`UnavailableBackend`].
#[cfg(feature = "ort")]
pub mod ort_backend {
    use super::*;

    /// ONNX-runtime-backed embedder (stub until the ort dependency lands).
    pub struct OrtBackend;

    impl OrtBackend {
        pub fn new() -> Self {
            Self
        }
    }

    impl Default for OrtBackend {
        fn default() -> Self {
            Self::new()
        }
    }

    impl EmbeddingBackend for OrtBackend {
        fn embed_passages<'a>(
            &'a self,
            _texts: &'a [String],
        ) -> ServiceFuture<'a, Vec<Box<[f32; EMBEDDING_DIMENSIONS]>>> {
            Box::pin(async { Err(AppError::Unavailable) })
        }

        fn embed_query<'a>(
            &'a self,
            _text: &'a str,
        ) -> ServiceFuture<'a, Box<[f32; EMBEDDING_DIMENSIONS]>> {
            Box::pin(async { Err(AppError::Unavailable) })
        }
    }
}

/// Local ONNX model path/cache management (ref: `isEmbeddingModelCached`,
/// `loadExtractor(cacheDir, allowDownload)`).
pub struct OnnxModelStore {
    cache_dir: PathBuf,
}

impl OnnxModelStore {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    /// Directory of the quantized multilingual-e5-base model.
    pub fn model_dir(&self) -> PathBuf {
        self.cache_dir.join("Xenova--multilingual-e5-base")
    }

    /// Candidate model file names (q8 quantized preferred).
    const MODEL_FILES: [&'static str; 3] =
        ["onnx/model_q8.onnx", "model_q8.onnx", "onnx/model.onnx"];

    /// Path of the downloaded model file, if present.
    pub fn model_path(&self) -> Option<PathBuf> {
        Self::MODEL_FILES
            .iter()
            .map(|f| self.model_dir().join(f))
            .find(|p| p.is_file())
    }

    pub fn is_downloaded(&self) -> bool {
        self.model_path().is_some()
    }

    /// Ensures the model is available locally. `local_only` forbids any
    /// download: a missing model is a policy denial, not a network fetch.
    pub fn ensure_available(&self, local_only: bool) -> Result<PathBuf, AppError> {
        if let Some(path) = self.model_path() {
            return Ok(path);
        }
        if local_only {
            return Err(AppError::PolicyDenied);
        }
        // Downloading from the Hub is deliberately not wired into this
        // crate; the desktop shell performs it and re-checks here.
        Err(AppError::Unavailable)
    }
}

/// Removes URL/boilerplate noise that dominates embeddings (receipts!)
/// (ref: `cleanForEmbedding`). Regexes are compiled once (LazyLock).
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

pub fn clean_for_embedding(text: &str) -> String {
    let step = EMBED_IMAGE_RE.replace_all(text, " ");
    let step = EMBED_URL_RE.replace_all(&step, " ");
    let step = EMBED_PARENS_RE.replace_all(&step, " ");
    let step = EMBED_DASHES_RE.replace_all(&step, " ");
    EMBED_WS_RE.replace_all(&step, " ").trim().to_owned()
}

/// Composes the passage text of one message: subject, sender line, cleaned body, attachment names.
pub fn passage_text(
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

/// Truncates a query to [`MAX_QUERY_CHARS`] chars (ref: `embedQuery`).
pub fn query_text(text: &str) -> String {
    text.chars().take(MAX_QUERY_CHARS).collect()
}

/// Embedding service wrapping a backend; implements both
/// [`crate::EmbeddingService`] and [`ferripost_search::QueryEmbedder`].
pub struct E5EmbeddingService<B> {
    backend: B,
}

impl<B> E5EmbeddingService<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }
}

impl<B: EmbeddingBackend> crate::EmbeddingService for E5EmbeddingService<B> {
    fn embed(&self, text: String) -> ServiceFuture<'_, Box<[f32; EMBEDDING_DIMENSIONS]>> {
        Box::pin(async move {
            let query = query_text(&text);
            self.backend.embed_query(&query).await
        })
    }
}

impl<B: EmbeddingBackend> ferripost_search::QueryEmbedder for E5EmbeddingService<B> {
    /// Empty vector means "no vector channel" (model not available yet) and
    /// degrades search to the other channels without an error.
    fn embed_query(&self, query: &str) -> ServiceFuture<'_, Vec<f32>> {
        let query = query_text(query);
        Box::pin(async move {
            match self.backend.embed_query(&query).await {
                Ok(vector) => Ok(vector.to_vec()),
                Err(AppError::Unavailable) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        })
    }
}

/// One pending message row for the indexer.
struct PendingRow {
    id: i64,
    subject: Option<String>,
    from_name: Option<String>,
    from_addr: Option<String>,
    body: String,
    attachment_names: Option<String>,
    content_hash: String,
    protection: ProtectedMailClass,
}

/// Selects pending messages (the `idx_embed_pending` partial index condition),
/// joining `message_security` so protected PGP/S/MIME messages are filtered by
/// the live AI privacy policy BEFORE batching (P0-1).
fn select_pending(conn: &rusqlite::Connection, limit: usize) -> rusqlite::Result<Vec<PendingRow>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.subject, m.from_name, m.from_addr,
                coalesce(b.text_plain, '') AS body,
                (SELECT group_concat(coalesce(a.filename, ''), ', ')
                   FROM attachments a WHERE a.message_id = m.id) AS attachment_names,
                s.content_hash,
                coalesce(sec.encrypted, 0) AS encrypted,
                sec.signature AS signature
           FROM message_embedding_state s
           JOIN messages m ON m.id = s.message_id
           LEFT JOIN message_bodies b ON b.message_id = m.id
           LEFT JOIN message_security sec ON sec.message_id = m.id
          WHERE s.embedded_hash IS NULL
             OR s.embedded_hash != s.content_hash
             OR s.embedding_model IS NULL
             OR s.embedding_model != ?1
          ORDER BY s.message_id
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![EMBEDDING_MODEL, limit as i64], |r| {
        let encrypted = r.get::<_, i64>("encrypted")? != 0;
        let signature: Option<String> = r.get("signature")?;
        Ok(PendingRow {
            id: r.get("id")?,
            subject: r.get("subject")?,
            from_name: r.get("from_name")?,
            from_addr: r.get("from_addr")?,
            body: r.get("body")?,
            attachment_names: r.get("attachment_names")?,
            content_hash: r.get("content_hash")?,
            protection: message_protection_class(encrypted, signature.as_deref()),
        })
    })?;
    rows.collect()
}

/// Serializes a vector as little-endian f32 bytes for sqlite-vec (same
/// encoding as `ferripost_search::vector_candidates`).
fn vector_bytes(vector: &[f32; EMBEDDING_DIMENSIONS]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(EMBEDDING_DIMENSIONS * 4);
    for value in vector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Batch embedding indexer over `message_vecs`.
pub struct EmbeddingIndexer<B> {
    db: Arc<DbHandle>,
    backend: B,
    batch_size: usize,
    ai_policy: Option<AiPolicyGate>,
    target_locality: TargetLocality,
}

impl<B: EmbeddingBackend> EmbeddingIndexer<B> {
    pub fn new(db: Arc<DbHandle>, backend: B) -> Self {
        Self {
            db,
            backend,
            batch_size: EMBED_BATCH_SIZE,
            ai_policy: None,
            target_locality: TargetLocality::Local,
        }
    }

    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.max(1);
        self
    }

    pub fn with_ai_policy(mut self, gate: AiPolicyGate) -> Self {
        self.ai_policy = Some(gate);
        self
    }

    pub fn with_target_locality(mut self, locality: TargetLocality) -> Self {
        self.target_locality = locality;
        self
    }

    /// Embeds up to `limit` pending messages and writes their vectors.
    /// Protected messages disallowed by the live AI policy are excluded BEFORE
    /// batching so they never reach the embedding backend (P0-1).
    pub async fn run_pending(
        &self,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, AppError> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let policy = match &self.ai_policy {
            Some(gate) => gate.current(),
            None => self
                .db
                .read(|conn| Ok(pgp_ai_policy(conn)))
                .map_err(|_| AppError::Unavailable)?,
        };
        let rows: Vec<PendingRow> = self
            .db
            .read(|conn| select_pending(conn, limit))
            .map_err(|_| AppError::Unavailable)?
            .into_iter()
            .filter(|row| is_ai_dispatch_allowed(policy, row.protection, self.target_locality))
            .collect();
        let mut written = 0usize;
        for batch in rows.chunks(self.batch_size) {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            let texts: Vec<String> = batch
                .iter()
                .map(|row| {
                    passage_text(
                        row.subject.as_deref(),
                        row.from_name.as_deref(),
                        row.from_addr.as_deref(),
                        &row.body,
                        row.attachment_names.as_deref(),
                    )
                })
                .collect();
            let vectors = self.backend.embed_passages(&texts).await?;
            if vectors.len() != batch.len() {
                return Err(AppError::Unavailable);
            }
            written += self.write_batch(batch, &vectors)?;
        }
        Ok(written)
    }

    /// Writes one embedded batch in a single transaction with the optimistic
    /// `content_hash` staleness check: a body that changed during model
    /// inference is skipped, never written with a mismatched hash.
    fn write_batch(
        &self,
        batch: &[PendingRow],
        vectors: &[Box<[f32; EMBEDDING_DIMENSIONS]>],
    ) -> Result<usize, AppError> {
        self.db
            .write(|tx| {
                let mut written = 0usize;
                for (row, vector) in batch.iter().zip(vectors.iter()) {
                    // Re-read: the body might have changed during inference.
                    let current: Option<String> = tx
                        .query_row(
                            "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
                            params![row.id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if current.as_deref() != Some(row.content_hash.as_str()) {
                        continue; // stale: skip
                    }
                    tx.execute("DELETE FROM message_vecs WHERE rowid = ?1", params![row.id])?;
                    tx.execute(
                        "INSERT INTO message_vecs (rowid, embedding) VALUES (?1, ?2)",
                        params![row.id, vector_bytes(vector)],
                    )?;
                    let now = now_millis();
                    // Optimistic guard: only mark when the hash still matches.
                    tx.execute(
                        "UPDATE message_embedding_state
                            SET embedded_hash = ?1, embedding_model = ?2,
                                indexed_at = ?3, updated_at = ?3
                          WHERE message_id = ?4 AND content_hash = ?1",
                        params![row.content_hash, EMBEDDING_MODEL, now, row.id],
                    )?;
                    written += 1;
                }
                Ok(written)
            })
            .map_err(|_| AppError::Unavailable)
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Default cache directory for the ONNX model store.
pub fn default_cache_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .map(|p| p.join("ferripost").join("embeddings"))
}

/// Helper for callers that want to check a path without constructing a store.
pub fn model_file_exists(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests;
