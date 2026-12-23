//! Search by meaning over `message_vectors`, and the [`QueryEmbedder`] port the
//! AI crate's ONNX embedder plugs into.

use ferripost_core::{AccountId, AppError, MessageId, ServiceFuture};
use rusqlite::{Connection, params};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;
use crate::unavailable;

/// Numbers in one vector of the search model (multilingual-e5-base)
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

/// Bytes of one stored vector: one for each number.
const STORED_BYTES: usize = EMBEDDING_DIMENSIONS;
const OUTLINE_BYTES: usize = EMBEDDING_DIMENSIONS / 2;
/// Up to this many vectors are simply all compared.
const FEW: usize = 1_000;
/// The outlines pick at least so many mails, whose vectors are then compared
/// exactly, and one in `PICKED_PART` of a larger mailbox. With the real model
/// the best mails were among the best 1.6% of the outlines.
const PICKED: usize = 1_000;
const PICKED_PART: usize = 25;
/// Rows that are read in one go.
const LOAD_STEP: usize = 4_000;

/// The stored form of a vector of length 1. The largest number becomes 127.
pub fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let largest = vector
        .iter()
        .fold(0.0_f32, |most, value| most.max(value.abs()));
    let scale = if largest > 0.0 { 127.0 / largest } else { 0.0 };
    vector
        .iter()
        .map(|value| ((value * scale).round() as i8).cast_unsigned())
        .collect()
}

/// How similar a stored vector is to the question: the cosine, 1 for the same
/// direction.
fn similarity(question: &[f32], stored: &[u8]) -> f32 {
    let (mut product, mut squares) = (0.0_f32, 0.0_f32);
    // Eight sums side by side let the compiler use vector instructions.
    let mut products = [0.0_f32; 8];
    let mut lengths = [0.0_f32; 8];
    for (question, stored) in question.chunks_exact(8).zip(stored.chunks_exact(8)) {
        for lane in 0..8 {
            let value = f32::from(stored[lane].cast_signed());
            products[lane] += question[lane] * value;
            lengths[lane] += value * value;
        }
    }
    for lane in 0..8 {
        product += products[lane];
        squares += lengths[lane];
    }
    if squares > 0.0 {
        product / squares.sqrt()
    } else {
        0.0
    }
}

/// The numbers of a vector in sixteen steps each, two to a byte.
type Outline = [u8; OUTLINE_BYTES];

/// Where the steps of each number lie. The vectors of a language model all
/// point in nearly the same direction, and some numbers vary much more than
/// others, so every number has steps of its own around its average.
#[derive(Debug)]
struct Steps {
    lowest: Vec<f32>,
    size: Vec<f32>,
}

/// The steps reach so many standard deviations to both sides.
const REACH: f32 = 2.8;
const HIGHEST_STEP: f32 = 15.0;

/// The numbers of a stored vector, brought to length 1.
fn unit(stored: &[u8]) -> impl Iterator<Item = f32> + '_ {
    let values = stored.iter().map(|value| f32::from(value.cast_signed()));
    let squares: f32 = values.clone().map(|value| value * value).sum();
    let scale = if squares > 0.0 {
        1.0 / squares.sqrt()
    } else {
        0.0
    };
    values.map(move |value| value * scale)
}

impl Steps {
    fn of<'a>(vectors: impl Iterator<Item = &'a [u8]>) -> Self {
        let mut count = 0.0_f32;
        let mut sums = vec![(0.0_f32, 0.0_f32); EMBEDDING_DIMENSIONS];
        for stored in vectors {
            count += 1.0;
            for (sum, value) in sums.iter_mut().zip(unit(stored)) {
                sum.0 += value;
                sum.1 += value * value;
            }
        }
        let count = count.max(1.0);
        let (lowest, size) = sums
            .into_iter()
            .map(|(sum, squares)| {
                let average = sum / count;
                let spread = (squares / count - average * average).max(0.0).sqrt();
                let reach = (REACH * spread).max(f32::EPSILON);
                (average - reach, 2.0 * reach / HIGHEST_STEP)
            })
            .unzip();
        Self { lowest, size }
    }

    fn outline(&self, stored: &[u8]) -> Outline {
        let mut outline = [0; OUTLINE_BYTES];
        let steps = self.lowest.iter().zip(&self.size);
        for (place, (value, (lowest, size))) in unit(stored).zip(steps).enumerate() {
            // Cutting off after adding a half rounds, and is faster than `round`.
            let step = ((value - lowest) / size + 0.5).clamp(0.0, HIGHEST_STEP) as u8;
            outline[place / 2] |= step << (4 * (place % 2));
        }
        outline
    }

    /// What one step of each number adds to the similarity with the question,
    /// as whole numbers, which are faster to add up.
    fn weights(&self, question: &[f32]) -> Vec<[i16; 2]> {
        let weights: Vec<f32> = question
            .iter()
            .zip(&self.size)
            .map(|(q, s)| q * s)
            .collect();
        let largest = weights.iter().fold(0.0_f32, |most, w| most.max(w.abs()));
        // The product with the highest step still fits into 16 bits.
        let scale = if largest > 0.0 {
            2_000.0 / largest
        } else {
            0.0
        };
        weights
            .chunks_exact(2)
            .map(|pair| [pair[0], pair[1]].map(|weight| (weight * scale).round() as i16))
            .collect()
    }
}

/// How similar the outline is to the question. Only good for comparing mails.
fn closeness(outline: &Outline, weights: &[[i16; 2]]) -> i32 {
    outline
        .iter()
        .zip(weights)
        .map(|(steps, [low, high])| {
            i32::from(i16::from(steps & 15) * low) + i32::from(i16::from(steps >> 4) * high)
        })
        .sum()
}

/// Outlines of all vectors in memory, about 400 bytes for each mail.
///
/// They are close enough to the vectors to find the mails that come into
/// question; their stored vectors then decide. That spares reading and
/// decrypting every vector for every search.
#[derive(Default)]
pub struct VectorIndex {
    loaded: Mutex<Outlines>,
}

#[derive(Default)]
struct Outlines {
    /// Missing while there are only a few vectors.
    steps: Option<Steps>,
    rows: Vec<i64>,
    outlines: Vec<Outline>,
}

impl VectorIndex {
    fn lock(&self) -> MutexGuard<'_, Outlines> {
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds some of the vectors that are new. Returns whether there may be more.
    pub(crate) fn load_some(&self, conn: &Connection) -> rusqlite::Result<bool> {
        self.lock().load_some(conn)
    }

    /// Mail with a similar meaning, best first, with its similarity.
    pub(crate) fn candidates(
        &self,
        conn: &Connection,
        question: &[f32],
        account: Option<AccountId>,
        limit: usize,
    ) -> Result<Vec<(MessageId, f32)>, AppError> {
        if question.is_empty() {
            return Ok(Vec::new());
        }
        if question.len() != EMBEDDING_DIMENSIONS {
            return Err(AppError::InvalidInput);
        }
        let picked = {
            let mut outlines = self.lock();
            while outlines.load_some(conn).map_err(unavailable)? {}
            outlines.pick(question)
        };
        compare(conn, question, picked.as_deref(), account, limit).map_err(unavailable)
    }
}

impl Outlines {
    fn load_some(&mut self, conn: &Connection) -> rusqlite::Result<bool> {
        let after = self.rows.last().copied().unwrap_or(0);
        let rows: Vec<(i64, Vec<u8>)> = conn
            .prepare_cached(
                "SELECT seq, vector FROM message_vectors
                 WHERE seq > ?1 AND length(vector) = ?2 ORDER BY seq LIMIT ?3",
            )?
            .query_map(
                params![after, STORED_BYTES as i64, LOAD_STEP as i64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<rusqlite::Result<_>>()?;
        let steps = match &self.steps {
            Some(steps) => steps,
            None if rows.len() > FEW => {
                let vectors = rows.iter().map(|(_, stored)| &stored[..]);
                self.steps.insert(Steps::of(vectors))
            }
            None => return Ok(false),
        };
        for (row, stored) in &rows {
            self.rows.push(*row);
            self.outlines.push(steps.outline(stored));
        }
        Ok(rows.len() == LOAD_STEP)
    }

    /// The rows whose outline is closest to the question. `None` means all.
    fn pick(&self, question: &[f32]) -> Option<Vec<i64>> {
        let weights = self.steps.as_ref()?.weights(question);
        let mut mails: Vec<(i32, i64)> = self
            .outlines
            .iter()
            .zip(&self.rows)
            .map(|(outline, row)| (closeness(outline, &weights), *row))
            .collect();
        let picked = PICKED.max(mails.len() / PICKED_PART);
        if mails.len() > picked {
            mails.select_nth_unstable_by(picked, |a, b| b.cmp(a));
            mails.truncate(picked);
        }
        Some(mails.into_iter().map(|(_, row)| row).collect())
    }
}

/// For measurements with a real model: how many mails the outlines have to
/// pick so that the `nearest` best ones are among them.
#[cfg(any(test, feature = "test-util"))]
pub fn outline_place(stored: &[Vec<u8>], question: &[f32], nearest: usize) -> usize {
    let steps = Steps::of(stored.iter().map(|vector| &vector[..]));
    let weights = steps.weights(question);
    let mut mails: Vec<(f32, i32)> = stored
        .iter()
        .map(|vector| {
            let quick = closeness(&steps.outline(vector), &weights);
            (similarity(question, vector), quick)
        })
        .collect();
    mails.sort_by(|a, b| b.0.total_cmp(&a.0));
    let farthest = mails.iter().take(nearest).map(|mail| mail.1).min();
    mails.iter().filter(|mail| Some(mail.1) >= farthest).count()
}

/// Compares the stored vectors themselves. Only mail that may be found counts.
fn compare(
    conn: &Connection,
    question: &[f32],
    rows: Option<&[i64]>,
    account: Option<AccountId>,
    limit: usize,
) -> rusqlite::Result<Vec<(MessageId, f32)>> {
    let (source, all) = match rows {
        Some(_) => (
            "json_each(?1) picked CROSS JOIN message_vectors v ON v.seq = picked.value",
            "",
        ),
        None => ("message_vectors v", "AND ?1 IS NULL"),
    };
    let mut statement = conn.prepare_cached(&format!(
        "SELECT v.message_id, v.vector FROM {source}
         JOIN messages m ON m.id = v.message_id
         {SEARCHABLE_JOIN_AND_WHERE} (?2 IS NULL OR m.account_id = ?2) {all}"
    ))?;
    let picked = rows.map(|rows| serde_json::json!(rows).to_string());
    let mut found = statement.query(params![picked, account.map(|id| id.0.get())])?;
    let mut hits = Vec::new();
    while let Some(row) = found.next()? {
        if let Ok(id) = MessageId::try_from(row.get::<_, i64>(0)?) {
            let stored = row.get_ref(1)?.as_blob()?;
            if stored.len() == STORED_BYTES {
                hits.push((id, similarity(question, stored)));
            }
        }
    }
    hits.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    hits.truncate(limit);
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

    fn candidates(
        conn: &Connection,
        question: &[f32],
        account: Option<AccountId>,
        limit: usize,
    ) -> Result<Vec<(MessageId, f32)>, AppError> {
        VectorIndex::default().candidates(conn, question, account, limit)
    }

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

        let hits = candidates(&db.conn, &query[..], None, 10)?;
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

        let hits = candidates(&db.conn, &query[..], Some(a1), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m1);
        let hits = candidates(&db.conn, &query[..], Some(a2), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m2);
        Ok(())
    }

    #[test]
    fn empty_and_wrong_dimension_embeddings() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        assert!(candidates(&db.conn, &[], None, 10)?.is_empty());
        let wrong_dimension = candidates(&db.conn, &[0.0; 384], None, 10);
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

        let hits = candidates(&db.conn, &embedding[..], None, 10)?;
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

    /// Many vectors around a few topics that all point in nearly the same
    /// direction, like the ones of the real model.
    fn crowded(seed: u64) -> Vec<f32> {
        let common = synthetic_embedding(1);
        let topic = synthetic_embedding(2 + seed % 40);
        let own = synthetic_embedding(1_000 + seed);
        let mut vector: Vec<f32> = (0..EMBEDDING_DIMENSIONS)
            .map(|i| common[i] + 0.45 * topic[i] + 0.35 * own[i])
            .collect();
        let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        vector.iter_mut().for_each(|value| *value /= length);
        vector
    }

    #[test]
    fn outlines_find_the_same_mail_as_comparing_everything() -> Result<(), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        let add = |number: u32| -> Result<MessageId, AppError> {
            let thread = format!("t-{number}");
            let id = seed_message(&db.conn, folder, number, &thread, "", None, None, 0, "")
                .map_err(unavailable)?;
            let vector: Box<[f32; 768]> = crowded(u64::from(number))
                .into_boxed_slice()
                .try_into()
                .expect("768 numbers");
            seed_vector(&db.conn, id, &vector).map_err(unavailable)?;
            Ok(id)
        };
        for number in 0..3_000 {
            add(number)?;
        }
        let index = VectorIndex::default();
        let mut same = 0;
        for seed in 0..10 {
            let question = crowded(50_000 + seed);
            let quick = index.candidates(&db.conn, &question, None, 20)?;
            let exact = compare(&db.conn, &question, None, None, 20).map_err(unavailable)?;
            same += exact.iter().filter(|hit| quick.contains(hit)).count();
        }
        assert!(same >= 196, "{same} of 200");

        // A mail that arrives later is found too, and one that is gone is not.
        let late = add(9_999)?;
        let question = crowded(9_999);
        assert_eq!(index.candidates(&db.conn, &question, None, 1)?[0].0, late);
        db.conn
            .execute("DELETE FROM messages WHERE id = ?1", [late.0.get()])
            .map_err(unavailable)?;
        let after = index.candidates(&db.conn, &question, None, 20)?;
        assert!(after.iter().all(|(id, _)| *id != late));
        Ok(())
    }

    /// Questions of a real model lie apart from the mails, and a few numbers
    /// are far larger than the others. Both misled a simpler outline.
    #[test]
    fn outlines_are_exact_enough_for_questions_unlike_any_mail() {
        let uneven = |mut vector: Vec<f32>| {
            for place in [17, 203, 590] {
                vector[place] *= 12.0;
            }
            vector
        };
        let mails: Vec<Vec<u8>> = (0..3_000)
            .map(|seed| encode_vector(&uneven(crowded(seed))))
            .collect();
        let apart = synthetic_embedding(77);
        for seed in 0..10 {
            let question = crowded(70_000 + seed);
            let question = question.iter().zip(apart.iter()).map(|(q, a)| q + 0.6 * a);
            let place = outline_place(&mails, &uneven(question.collect()), 10);
            // One in a hundred is what the app can afford with 100,000 mails.
            assert!(place <= 30, "{place} of 3,000");
        }
    }

    #[test]
    fn stored_vectors_keep_their_direction() {
        let vector = crowded(7);
        let same = similarity(&vector, &encode_vector(&vector));
        assert!((same - 1.0).abs() < 1e-3, "{same}");
        assert_eq!(similarity(&vector, &encode_vector(&[0.0; 768])), 0.0);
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
