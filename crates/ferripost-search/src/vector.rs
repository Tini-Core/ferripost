//! Vector KNN retrieval over `message_vecs` (sqlite-vec) and the
//! [`QueryEmbedder`] port the AI crate's ONNX embedder plugs into.

use ferripost_core::{AccountId, AppError, MessageId, ServiceFuture};
use rusqlite::Connection;

use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;
use crate::unavailable;

/// Dimension of the `message_vecs` index (migration 022, multilingual-e5-base)
/// and of `ferripost_ai::EmbeddingService`.
pub const EMBEDDING_DIMENSIONS: usize = 768;

/// Query-side embedding port. `ferripost-ai`'s ONNX embedder implements this
/// trait so the search engine stays independent of the model runtime.
pub trait QueryEmbedder: Send + Sync {
    /// Embed one query text. An empty vector means "no vector channel"
    /// (model not downloaded yet) and degrades search to the other channels
    /// without an error.
    fn embed_query(&self, query: &str) -> ServiceFuture<'_, Vec<f32>>;
}

/// Embedder used when no model is available: always returns an empty vector,
/// so the vector channel is skipped cleanly.
#[derive(Default)]
pub struct NoopEmbedder;

impl QueryEmbedder for NoopEmbedder {
    fn embed_query(&self, _query: &str) -> ServiceFuture<'_, Vec<f32>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Test mock returning one fixed embedding for every query. Gated to tests
/// and the `test-util` feature so release builds never compile test mocks.
#[cfg(any(test, feature = "test-util"))]
pub struct MockEmbedder {
    embedding: Vec<f32>,
}

#[cfg(any(test, feature = "test-util"))]
impl MockEmbedder {
    pub fn new(embedding: Vec<f32>) -> Self {
        Self { embedding }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl QueryEmbedder for MockEmbedder {
    fn embed_query(&self, _query: &str) -> ServiceFuture<'_, Vec<f32>> {
        let embedding = self.embedding.clone();
        Box::pin(async move { Ok(embedding) })
    }
}

/// Ranked vector candidates: `(message, score)` sorted descending by score,
/// where the score is the negated KNN distance (nearest first). Hits are
/// verified against `messages` and filtered by `account` and the shared
/// searchable filter inside SQL. An empty embedding yields no candidates; a
/// wrong dimension is invalid input.
pub fn vector_candidates(
    conn: &Connection,
    query_embedding: &[f32],
    account: Option<AccountId>,
    limit: usize,
) -> Result<Vec<(MessageId, f32)>, AppError> {
    if query_embedding.is_empty() {
        return Ok(Vec::new());
    }
    if query_embedding.len() != EMBEDDING_DIMENSIONS {
        return Err(AppError::InvalidInput);
    }
    // Fetch more neighbors than needed: the account filter only applies after
    // the vec0 KNN step. Same bounding as the search engine.
    let k = (limit.saturating_mul(6)).clamp(64, 500) as i64;
    // Safe little-endian serialization; no unsafe transmute.
    let mut bytes = Vec::with_capacity(query_embedding.len() * 4);
    for value in query_embedding {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    let account_raw = account.map(|id| id.0.get());
    let mut stmt = conn
        .prepare(&format!(
            "SELECT knn.rowid, knn.distance FROM ( \
               SELECT rowid, distance FROM message_vecs \
               WHERE embedding MATCH ?1 AND k = ?2 \
             ) knn \
             JOIN messages m ON m.id = knn.rowid \
             {SEARCHABLE_JOIN_AND_WHERE} (?3 IS NULL OR m.account_id = ?3) \
             ORDER BY knn.distance ASC LIMIT ?4"
        ))
        .map_err(unavailable)?;
    let rows = stmt
        .query_map(
            [
                &bytes as &dyn rusqlite::ToSql,
                &k as &dyn rusqlite::ToSql,
                &account_raw as &dyn rusqlite::ToSql,
                &(limit as i64) as &dyn rusqlite::ToSql,
            ],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?)),
        )
        .map_err(unavailable)?;
    let mut hits = Vec::new();
    for row in rows {
        let (rowid, distance) = row.map_err(unavailable)?;
        let Ok(id) = MessageId::try_from(rowid) else {
            continue;
        };
        hits.push((id, -(distance as f32)));
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{
        seed_account, seed_folder, seed_message, seed_unsearchable_messages, seed_vector,
        synthetic_embedding,
    };
    use ferripost_test_harness::TestDb;
    use std::future::Future;

    #[test]
    fn knn_ranks_nearest_vector_first() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        let near = seed_message(&db.conn, folder, 1, "t-near", "near", None, None, 0, "")
            .map_err(unavailable)?;
        let far = seed_message(&db.conn, folder, 2, "t-far", "far", None, None, 0, "")
            .map_err(unavailable)?;

        let query = synthetic_embedding(1);
        let mut near_vec = query.clone();
        // Nearly identical to the query vector.
        near_vec[0] += 0.001;
        let far_vec = synthetic_embedding(999);
        seed_vector(&db.conn, near, &near_vec).map_err(unavailable)?;
        seed_vector(&db.conn, far, &far_vec).map_err(unavailable)?;

        let hits = vector_candidates(&db.conn, &query[..], None, 10)?;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, near, "nearest vector must rank first");
        assert_eq!(hits[1].0, far);
        assert!(hits[0].1 > hits[1].1, "scores sort descending");
        Ok(())
    }

    #[test]
    fn account_filter_applies_after_knn() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let a1 = seed_account(&db.conn, "a1").map_err(unavailable)?;
        let a2 = seed_account(&db.conn, "a2").map_err(unavailable)?;
        let f1 = seed_folder(&db.conn, a1, "INBOX").map_err(unavailable)?;
        let f2 = seed_folder(&db.conn, a2, "INBOX").map_err(unavailable)?;
        let m1 =
            seed_message(&db.conn, f1, 1, "t-1", "one", None, None, 0, "").map_err(unavailable)?;
        let m2 =
            seed_message(&db.conn, f2, 1, "t-2", "two", None, None, 0, "").map_err(unavailable)?;
        let query = synthetic_embedding(7);
        seed_vector(&db.conn, m1, &query).map_err(unavailable)?;
        seed_vector(&db.conn, m2, &query).map_err(unavailable)?;

        let hits = vector_candidates(&db.conn, &query[..], Some(a1), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m1);
        let hits = vector_candidates(&db.conn, &query[..], Some(a2), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m2);
        Ok(())
    }

    #[test]
    fn empty_and_wrong_dimension_embeddings() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        assert!(vector_candidates(&db.conn, &[], None, 10)?.is_empty());
        let wrong_dimension = vector_candidates(&db.conn, &[0.0; 384], None, 10);
        assert!(matches!(wrong_dimension, Err(AppError::InvalidInput)));
        Ok(())
    }

    #[test]
    fn unsearchable_messages_never_match() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        let embedding = synthetic_embedding(7);
        let control = seed_message(&db.conn, folder, 1, "t-control", "near", None, None, 0, "")
            .map_err(unavailable)?;
        seed_vector(&db.conn, control, &embedding).map_err(unavailable)?;
        let hidden = seed_unsearchable_messages(
            &db.conn,
            account,
            folder,
            10,
            "t-hidden",
            "near",
            "mueller@example.invalid",
            &embedding,
        )
        .map_err(unavailable)?;

        let hits = vector_candidates(&db.conn, &embedding[..], None, 10)?;
        assert_eq!(hits.len(), 1, "only the searchable control may be returned");
        assert_eq!(hits[0].0, control);
        for id in hidden.all() {
            assert!(
                !hits.iter().any(|(hit, _)| *hit == id),
                "unsearchable message {id:?} leaked into vector results"
            );
        }
        Ok(())
    }

    #[test]
    fn noop_embedder_returns_empty() {
        let future = NoopEmbedder.embed_query("garten");
        // The future is immediately ready; poll it once with a noop waker.
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut future = std::pin::pin!(future);
        match future.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(result) => {
                assert!(result.expect("noop embedder never fails").is_empty());
            }
            std::task::Poll::Pending => panic!("noop embedder must not pend"),
        }
    }
}
