//! The hybrid 3-channel search engine: words, meaning and fuzzy sender, fused
//! with RRF and deduplicated per thread.

use ferripost_core::{AppError, HybridSearchQuery, SearchHit, SearchService, ServiceFuture};
use ferripost_db::DbHandle;
use rusqlite::{Connection, InterruptHandle};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::ThreadId;

use crate::fts::word_candidates;
use crate::fuzzy_sender::{SenderIndexCache, fuzzy_sender_candidates};
use crate::operators::Request;
use crate::query::{query_terms, short_terms};
use crate::ranking::{
    ChannelList, FTS_WEIGHT, SENDER_WEIGHT, VECTOR_WEIGHT, dedupe_by_thread, reciprocal_rank_fusion,
};
use crate::vector::{EMBEDDING_DIMENSIONS, QueryEmbedder, VectorIndex};

/// Search hit limit ceiling, mirroring the search engine.
const MAX_LIMIT: usize = 100;
/// Candidate pool per channel: `limit * 8` clamped to [60, 400].
fn candidate_limit(limit: usize) -> usize {
    limit.saturating_mul(8).clamp(60, 400)
}
/// The fuzzy sender channel uses a smaller candidate pool.
const SENDER_CANDIDATE_LIMIT: usize = 24;

/// One degraded-search event: a channel failed or was skipped, so the search
/// answered with fewer channels than requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DegradationEvent {
    /// The query embedder returned an error; search degraded to the lexical
    /// channels (FTS + fuzzy sender).
    EmbedderFailed,
    /// The embedder returned a wrong-dimension or non-finite vector; the
    /// vector channel was skipped.
    InvalidEmbedding,
    /// A database failure surfaced as `AppError::Unavailable`.
    DbFailed,
    /// The background worker thread could not be spawned.
    WorkerSpawnFailed,
}

/// Listener invoked on every degraded-search event.
type DegradationListener = Arc<dyn Fn(DegradationEvent) + Send + Sync>;

/// Observability for degraded search paths: atomic counters, the thread that
/// ran the last blocking read, and an optional listener — so embedder
/// degradation and DB failures are observable instead of silently swallowed.
/// Debug builds without a listener also log each event to stderr.
#[derive(Default)]
pub struct SearchDiagnostics {
    embedder_failures: AtomicU64,
    invalid_embeddings: AtomicU64,
    db_failures: AtomicU64,
    worker_spawn_failures: AtomicU64,
    last_blocking_thread: Mutex<Option<ThreadId>>,
    listener: Mutex<Option<DegradationListener>>,
}

impl SearchDiagnostics {
    /// Record one degraded-search event.
    pub fn record(&self, event: DegradationEvent) {
        match event {
            DegradationEvent::EmbedderFailed => {
                self.embedder_failures.fetch_add(1, Ordering::Relaxed);
            }
            DegradationEvent::InvalidEmbedding => {
                self.invalid_embeddings.fetch_add(1, Ordering::Relaxed);
            }
            DegradationEvent::DbFailed => {
                self.db_failures.fetch_add(1, Ordering::Relaxed);
            }
            DegradationEvent::WorkerSpawnFailed => {
                self.worker_spawn_failures.fetch_add(1, Ordering::Relaxed);
            }
        }
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener(event);
        } else {
            #[cfg(debug_assertions)]
            eprintln!("ferripost-search: degraded search: {event:?}");
        }
    }

    /// Total embedder errors seen.
    pub fn embedder_failures(&self) -> u64 {
        self.embedder_failures.load(Ordering::Relaxed)
    }

    /// Total invalid (wrong-dimension or non-finite) embeddings seen.
    pub fn invalid_embeddings(&self) -> u64 {
        self.invalid_embeddings.load(Ordering::Relaxed)
    }

    /// Total database failures seen.
    pub fn db_failures(&self) -> u64 {
        self.db_failures.load(Ordering::Relaxed)
    }

    /// Total worker-spawn failures seen.
    pub fn worker_spawn_failures(&self) -> u64 {
        self.worker_spawn_failures.load(Ordering::Relaxed)
    }

    /// The thread that ran the most recent blocking database read.
    pub fn last_blocking_thread(&self) -> Option<ThreadId> {
        *self
            .last_blocking_thread
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Install (or clear, with `None`) a listener invoked on every event.
    pub fn set_listener(&self, listener: Option<DegradationListener>) {
        *self.listener.lock().unwrap_or_else(|p| p.into_inner()) = listener;
    }
}

/// Stops a search that nobody waits for any more, so that it does not hold up
/// the next one. Dropping it stops the search as well.
#[derive(Default)]
pub struct SearchStop(Arc<StopState>);

/// The part of a [`SearchStop`] that the search itself holds.
#[derive(Clone)]
pub struct StopSignal(Arc<StopState>);

#[derive(Default)]
struct StopState {
    inner: Mutex<StopInner>,
}

#[derive(Default)]
struct StopInner {
    stopped: bool,
    /// Set only while the search uses its connection. Later the connection
    /// belongs to someone else, whose work must not be interrupted.
    running: Option<InterruptHandle>,
}

impl SearchStop {
    pub fn signal(&self) -> StopSignal {
        StopSignal(Arc::clone(&self.0))
    }
}

impl Drop for SearchStop {
    fn drop(&mut self) {
        let mut inner = self.0.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.stopped = true;
        if let Some(running) = &inner.running {
            running.interrupt();
        }
    }
}

impl StopSignal {
    /// Runs `work`, which ends early with an error when the search is stopped.
    /// `None` means that it was stopped before it began.
    pub fn run<T>(&self, conn: &Connection, work: impl FnOnce() -> T) -> Option<T> {
        struct Running<'a>(&'a StopState);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                let mut inner = self.0.inner.lock().unwrap_or_else(PoisonError::into_inner);
                inner.running = None;
            }
        }
        let mut inner = self.0.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.stopped {
            return None;
        }
        inner.running = Some(conn.get_interrupt_handle());
        drop(inner);
        let _running = Running(&self.0);
        Some(work())
    }

    fn is_stopped(&self) -> bool {
        let inner = self.0.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.stopped
    }
}

/// What a search keeps in memory between two questions.
#[derive(Default)]
pub struct SearchCaches {
    senders: SenderIndexCache,
    vectors: VectorIndex,
}

/// Hybrid search over one shared database handle with an optional query
/// embedder. Implements the object-safe [`SearchService`] contract.
pub struct HybridSearchEngine {
    db: Arc<DbHandle>,
    embedder: Option<Arc<dyn QueryEmbedder>>,
    diagnostics: Arc<SearchDiagnostics>,
    caches: Arc<SearchCaches>,
}

impl HybridSearchEngine {
    pub fn new(db: Arc<DbHandle>, embedder: Option<Arc<dyn QueryEmbedder>>) -> Self {
        Self {
            db,
            embedder,
            diagnostics: Arc::new(SearchDiagnostics::default()),
            caches: Arc::default(),
        }
    }

    /// Diagnostics for degraded search paths (embedder failures, invalid
    /// embeddings, DB failures).
    pub fn diagnostics(&self) -> &Arc<SearchDiagnostics> {
        &self.diagnostics
    }

    /// The caches, for a search on a connection of the caller.
    pub fn caches(&self) -> &Arc<SearchCaches> {
        &self.caches
    }

    /// Reads what the search by meaning needs, in small steps between which
    /// others can use the database. Blocks, so not for the main thread.
    pub fn warm_up(&self) -> Result<(), AppError> {
        let step = |conn: &Connection| Ok(self.caches.vectors.load_some(conn)?);
        while self.db.read(step).map_err(|_| AppError::Unavailable)? {}
        Ok(())
    }

    /// Whether the meaning of this question counts, and not only its words.
    pub fn uses_meaning(&self, query: &HybridSearchQuery) -> bool {
        self.embedder.is_some() && !Request::parse(&query.text).is_precise()
    }

    /// The question as a vector. `None` without a working model: the search
    /// then answers with words and senders alone.
    pub async fn embed_query(&self, text: &str) -> Option<Vec<f32>> {
        match self.embedder.as_ref()?.embed_query(text).await {
            Ok(vector) => Some(vector),
            Err(_) => {
                self.diagnostics.record(DegradationEvent::EmbedderFailed);
                None
            }
        }
    }

    /// Synchronous search for blocking callers: validates the embedding and
    /// runs the whole hybrid search on the caller's thread. Async callers must
    /// use [`SearchService::search`], which moves this work off the polling
    /// thread.
    pub fn search_blocking(
        &self,
        query: &HybridSearchQuery,
        query_embedding: Option<&[f32]>,
    ) -> Result<Vec<SearchHit>, AppError> {
        let never = SearchStop::default();
        self.search_until(query, query_embedding, &never.signal())
    }

    /// Like [`Self::search_blocking`], but ends with [`AppError::Cancelled`]
    /// soon after the search was stopped.
    pub fn search_until(
        &self,
        query: &HybridSearchQuery,
        query_embedding: Option<&[f32]>,
        stop: &StopSignal,
    ) -> Result<Vec<SearchHit>, AppError> {
        run_blocking(
            &self.db,
            &self.diagnostics,
            &self.caches,
            query,
            query_embedding,
            stop,
        )
    }
}

/// The blocking workhorse behind [`HybridSearchEngine::search_blocking`] and
/// the background worker of [`SearchService::search`]: trim and validate the
/// query, degrade an invalid embedding to the lexical channels, then run all
/// channels on one read connection.
fn run_blocking(
    db: &DbHandle,
    diagnostics: &SearchDiagnostics,
    caches: &SearchCaches,
    query: &HybridSearchQuery,
    query_embedding: Option<&[f32]>,
    stop: &StopSignal,
) -> Result<Vec<SearchHit>, AppError> {
    *diagnostics
        .last_blocking_thread
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(std::thread::current().id());
    if query.text.trim().is_empty() {
        return Ok(Vec::new());
    }
    // An empty embedding means "no vector channel" (model not downloaded).
    // A wrong-dimension or non-finite vector is invalid input that must not
    // fail the whole search — degrade to FTS + fuzzy sender instead.
    let embedding = match query_embedding {
        Some([]) => None,
        Some(vector)
            if vector.len() == EMBEDDING_DIMENSIONS && vector.iter().all(|x| x.is_finite()) =>
        {
            Some(vector)
        }
        Some(_) => {
            diagnostics.record(DegradationEvent::InvalidEmbedding);
            None
        }
        None => None,
    };
    let found = db.read(|conn| {
        let search = || search_with_conn(conn, query, embedding, caches);
        Ok(stop.run(conn, search).unwrap_or(Err(AppError::Cancelled)))
    });
    match found {
        Ok(Ok(hits)) => Ok(hits),
        _ if stop.is_stopped() => Err(AppError::Cancelled),
        Ok(Err(error)) => {
            diagnostics.record(DegradationEvent::DbFailed);
            Err(error)
        }
        Err(_) => {
            diagnostics.record(DegradationEvent::DbFailed);
            Err(AppError::Unavailable)
        }
    }
}

/// Run a hybrid search on one connection. This is the synchronous workhorse
/// behind [`HybridSearchEngine`]; in-memory `TestDb` tests and blocking pool
/// calls use it directly so no logic is duplicated.
///
/// * `query.limit` is clamped to [`MAX_LIMIT`].
/// * `query_embedding` of `None` or an empty slice skips the vector channel
///   (model not downloaded); the other channels still answer.
/// * A question with conditions such as `from:` is answered by words alone.
pub fn search_with_conn(
    conn: &Connection,
    query: &HybridSearchQuery,
    query_embedding: Option<&[f32]>,
    caches: &SearchCaches,
) -> Result<Vec<SearchHit>, AppError> {
    let limit = query.limit.get().min(MAX_LIMIT);
    let candidates = candidate_limit(limit);
    let request = Request::parse(&query.text);

    let short = short_terms(&query.text);
    let fts = word_candidates(conn, &request, &short, query.account, candidates)
        .map_err(crate::unavailable)?;
    let (vector, sender) = if request.is_precise() {
        (Vec::new(), Vec::new())
    } else {
        let embedding = query_embedding.unwrap_or_default();
        let account = query.account;
        (
            caches
                .vectors
                .candidates(conn, embedding, account, candidates)?,
            fuzzy_sender_candidates(
                conn,
                &query_terms(&query.text),
                account,
                SENDER_CANDIDATE_LIMIT,
                Some(&caches.senders),
            )?,
        )
    };

    let by_words: HashSet<_> = fts.iter().map(|(id, _)| *id).collect();
    let by_meaning: HashSet<_> = vector.iter().map(|(id, _)| *id).collect();
    let fused = reciprocal_rank_fusion(&[
        ChannelList {
            weight: FTS_WEIGHT,
            hits: fts.into_iter().map(|(id, _)| id).collect(),
        },
        ChannelList {
            weight: VECTOR_WEIGHT,
            hits: vector.into_iter().map(|(id, _)| id).collect(),
        },
        ChannelList {
            weight: SENDER_WEIGHT,
            hits: sender.into_iter().map(|(id, _)| id).collect(),
        },
    ]);
    let mut hits = dedupe_by_thread(conn, &fused, limit)?;
    for hit in &mut hits {
        hit.by_words = by_words.contains(&hit.message);
        hit.by_meaning = by_meaning.contains(&hit.message);
    }
    Ok(hits)
}

impl SearchService for HybridSearchEngine {
    fn search(&self, query: HybridSearchQuery) -> ServiceFuture<'_, Vec<SearchHit>> {
        let db = Arc::clone(&self.db);
        let diagnostics = Arc::clone(&self.diagnostics);
        let caches = Arc::clone(&self.caches);
        Box::pin(async move {
            let mut query = query;
            query.text = query.text.trim().to_string();
            if query.text.is_empty() {
                return Ok(Vec::new());
            }
            // Embedding starts before the database work so model I/O overlaps
            // the lexical channels. A failing embedder degrades to FTS + fuzzy
            // sender instead of failing the whole search; invalid vectors are
            // caught in `run_blocking`.
            let embedding = self.embed_query(&query.text).await;
            // DbHandle::read blocks; run it on a background OS thread so
            // polling this future never blocks the executor's thread (GPUI
            // foreground). The oneshot needs no Tokio runtime, so this future
            // is safe to poll on any executor.
            let (tx, rx) = tokio::sync::oneshot::channel();
            let worker_diagnostics = Arc::clone(&diagnostics);
            let spawn = std::thread::Builder::new()
                .name("ferripost-search".to_string())
                .spawn(move || {
                    let never = SearchStop::default();
                    let result = run_blocking(
                        &db,
                        &worker_diagnostics,
                        &caches,
                        &query,
                        embedding.as_deref(),
                        &never.signal(),
                    );
                    let _ = tx.send(result);
                });
            if spawn.is_err() {
                diagnostics.record(DegradationEvent::WorkerSpawnFailed);
                return Err(AppError::Unavailable);
            }
            match rx.await {
                Ok(result) => result,
                Err(_) => Err(AppError::Unavailable),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{
        seed_account, seed_folder, seed_message, seed_unsearchable_messages, seed_vector,
        synthetic_embedding,
    };
    use crate::vector::{MockEmbedder, NoopEmbedder};
    use ferripost_core::AccountId;
    use ferripost_test_harness::TestDb;
    use std::num::NonZeroUsize;

    fn query(text: &str, account: Option<AccountId>) -> HybridSearchQuery {
        HybridSearchQuery {
            text: text.to_string(),
            account,
            limit: NonZeroUsize::new(10).expect("nonzero"),
        }
    }

    fn fixture() -> Result<(TestDb, AccountId, ferripost_core::FolderId), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(crate::unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(crate::unavailable)?;
        Ok((db, account, folder))
    }

    /// A file-backed engine fixture: `DbHandle` plus one searchable message
    /// matching both the FTS term "garten" and the sender term "muller".
    /// Returns the tempdir too, so the database file outlives the handle.
    fn file_backed_engine(
        embedder: Option<Arc<dyn QueryEmbedder>>,
    ) -> Result<
        (
            tempfile::TempDir,
            Arc<DbHandle>,
            HybridSearchEngine,
            ferripost_core::MessageId,
        ),
        AppError,
    > {
        let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
        let path = dir.path().join("search-test.db");
        let db =
            Arc::new(DbHandle::open(&path, Default::default()).map_err(|_| AppError::Unavailable)?);
        let account = db
            .write(|tx| Ok(seed_account(tx, "a")?))
            .map_err(|_| AppError::Unavailable)?;
        let folder = db
            .write(|tx| Ok(seed_folder(tx, account, "INBOX")?))
            .map_err(|_| AppError::Unavailable)?;
        let hit = db
            .write(|tx| {
                Ok(seed_message(
                    tx,
                    folder,
                    1,
                    "thread-1",
                    "garten",
                    Some("mueller@example.invalid"),
                    None,
                    100,
                    "",
                )?)
            })
            .map_err(|_| AppError::Unavailable)?;
        let engine = HybridSearchEngine::new(Arc::clone(&db), embedder);
        Ok((dir, db, engine, hit))
    }

    #[test]
    fn multi_channel_message_outranks_single_channel() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        // Message A matches all three channels; message B only fulltext.
        let both = seed_message(
            &db.conn,
            folder,
            1,
            "thread-a",
            "garten",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(crate::unavailable)?;
        let fulltext_only = seed_message(
            &db.conn,
            folder,
            2,
            "thread-b",
            "garten",
            Some("someone@example.invalid"),
            None,
            200,
            "",
        )
        .map_err(crate::unavailable)?;
        let embedding = synthetic_embedding(3);
        seed_vector(&db.conn, both, &embedding).map_err(crate::unavailable)?;

        let hits = search_with_conn(
            &db.conn,
            &query("garten muller", None),
            Some(&embedding[..]),
            &SearchCaches::default(),
        )?;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].message, both, "three channels beat one");
        assert_eq!(hits[1].message, fulltext_only);
        assert!(hits[0].score > hits[1].score);
        Ok(())
    }

    #[test]
    fn account_isolation_across_all_channels() -> Result<(), AppError> {
        let (db, a1, f1) = fixture()?;
        let a2 = seed_account(&db.conn, "a2").map_err(crate::unavailable)?;
        let f2 = seed_folder(&db.conn, a2, "INBOX").map_err(crate::unavailable)?;
        let m1 = seed_message(
            &db.conn,
            f1,
            1,
            "thread-1",
            "garten",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(crate::unavailable)?;
        let m2 = seed_message(
            &db.conn,
            f2,
            1,
            "thread-2",
            "garten",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(crate::unavailable)?;
        let embedding = synthetic_embedding(5);
        // Both messages carry the same vector and sender; only the account
        // filter may separate them.
        seed_vector(&db.conn, m1, &embedding).map_err(crate::unavailable)?;
        seed_vector(&db.conn, m2, &embedding).map_err(crate::unavailable)?;

        let hits = search_with_conn(
            &db.conn,
            &query("garten muller", Some(a1)),
            Some(&embedding[..]),
            &SearchCaches::default(),
        )?;
        assert!(!hits.is_empty());
        assert!(
            hits.iter().all(|hit| hit.message == m1),
            "account a1 must never see a2 messages"
        );
        let hits = search_with_conn(
            &db.conn,
            &query("garten muller", Some(a2)),
            Some(&embedding[..]),
            &SearchCaches::default(),
        )?;
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|hit| hit.message == m2));
        Ok(())
    }

    #[test]
    fn thread_dedupe_end_to_end() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let old = seed_message(
            &db.conn,
            folder,
            1,
            "thread-1",
            "garten alpha",
            None,
            None,
            100,
            "",
        )
        .map_err(crate::unavailable)?;
        let new = seed_message(
            &db.conn,
            folder,
            2,
            "thread-1",
            "garten bravo",
            None,
            None,
            200,
            "",
        )
        .map_err(crate::unavailable)?;
        let other = seed_message(
            &db.conn,
            folder,
            3,
            "thread-2",
            "garten delta",
            None,
            None,
            150,
            "",
        )
        .map_err(crate::unavailable)?;

        let hits = search_with_conn(
            &db.conn,
            &query("garten", None),
            None,
            &SearchCaches::default(),
        )?;
        assert_eq!(
            hits.len(),
            2,
            "two messages in thread-1 collapse to one hit"
        );
        let thread1 = hits
            .iter()
            .find(|hit| hit.message == new || hit.message == old)
            .expect("thread-1 present");
        assert_eq!(
            thread1.message, new,
            "newest matching message represents the thread"
        );
        assert!(hits.iter().any(|hit| hit.message == other));
        Ok(())
    }

    #[test]
    fn empty_embedding_skips_vector_channel() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let hit = seed_message(&db.conn, folder, 1, "thread-1", "garten", None, None, 0, "")
            .map_err(crate::unavailable)?;
        let hits = search_with_conn(
            &db.conn,
            &query("garten", None),
            Some(&[]),
            &SearchCaches::default(),
        )?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, hit);
        Ok(())
    }

    #[test]
    fn unsearchable_messages_never_reach_hybrid_results() -> Result<(), AppError> {
        let (db, account, folder) = fixture()?;
        let embedding = synthetic_embedding(11);
        let control = seed_message(
            &db.conn,
            folder,
            1,
            "thread-control",
            "garten",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(crate::unavailable)?;
        seed_vector(&db.conn, control, &embedding).map_err(crate::unavailable)?;
        let hidden = seed_unsearchable_messages(
            &db.conn,
            account,
            folder,
            10,
            "thread-hidden",
            "garten",
            "mueller@example.invalid",
            &embedding,
        )
        .map_err(crate::unavailable)?;

        let hits = search_with_conn(
            &db.conn,
            &query("garten muller", None),
            Some(&embedding[..]),
            &SearchCaches::default(),
        )?;
        assert_eq!(hits.len(), 1, "only the searchable control may be returned");
        assert_eq!(hits[0].message, control);
        for id in hidden.all() {
            assert!(
                !hits.iter().any(|hit| hit.message == id),
                "unsearchable message {id:?} leaked into hybrid results"
            );
        }
        Ok(())
    }

    /// An embedder that always fails, to prove graceful degradation.
    struct FailingEmbedder;

    impl QueryEmbedder for FailingEmbedder {
        fn embed_query(&self, _query: &str) -> ServiceFuture<'_, Vec<f32>> {
            Box::pin(async { Err(AppError::Unavailable) })
        }
    }

    #[test]
    fn engine_implements_search_service() -> Result<(), AppError> {
        let (_dir, _db, engine, hit) = file_backed_engine(Some(Arc::new(NoopEmbedder)))?;
        let hits = block_on(engine.search(query("garten", None)))?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, hit);
        Ok(())
    }

    #[test]
    fn failing_embedder_still_returns_lexical_hits() -> Result<(), AppError> {
        let (_dir, _db, engine, hit) = file_backed_engine(Some(Arc::new(FailingEmbedder)))?;
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        engine
            .diagnostics()
            .set_listener(Some(Arc::new(move |event| {
                captured
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(event);
            })));

        let hits = block_on(engine.search(query("garten muller", None)))?;
        assert_eq!(hits.len(), 1, "FTS + fuzzy sender must still answer");
        assert_eq!(hits[0].message, hit);
        assert_eq!(engine.diagnostics().embedder_failures(), 1);
        assert_eq!(
            events.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
            &[DegradationEvent::EmbedderFailed],
            "the listener must observe the degradation"
        );
        Ok(())
    }

    #[test]
    fn invalid_embeddings_degrade_to_lexical_channels() -> Result<(), AppError> {
        // Wrong dimension (384 instead of 768).
        let (_dir, _db, engine, hit) =
            file_backed_engine(Some(Arc::new(MockEmbedder::new(vec![0.0; 384]))))?;
        let hits = block_on(engine.search(query("garten muller", None)))?;
        assert_eq!(hits.len(), 1, "a 384-dim embedder must not fail the search");
        assert_eq!(hits[0].message, hit);
        assert_eq!(engine.diagnostics().invalid_embeddings(), 1);

        // Non-finite values at the right dimension.
        let (_dir, _db, engine, hit) =
            file_backed_engine(Some(Arc::new(MockEmbedder::new(vec![f32::NAN; 768]))))?;
        let hits = block_on(engine.search(query("garten muller", None)))?;
        assert_eq!(
            hits.len(),
            1,
            "a non-finite embedder must not fail the search"
        );
        assert_eq!(hits[0].message, hit);
        assert_eq!(engine.diagnostics().invalid_embeddings(), 1);
        Ok(())
    }

    #[test]
    fn empty_query_returns_no_hits_without_embedding() -> Result<(), AppError> {
        let (_dir, _db, engine, _hit) = file_backed_engine(Some(Arc::new(FailingEmbedder)))?;
        let hits = block_on(engine.search(query("   ", None)))?;
        assert!(hits.is_empty());
        assert_eq!(
            engine.diagnostics().embedder_failures(),
            0,
            "the embedder must not run for an empty query"
        );
        // The synchronous path agrees.
        let hits = engine.search_blocking(&query("  ", None), None)?;
        assert!(hits.is_empty());
        Ok(())
    }

    #[test]
    fn db_failures_surface_as_unavailable_and_are_counted() -> Result<(), AppError> {
        let (_dir, db, engine, _hit) = file_backed_engine(Some(Arc::new(NoopEmbedder)))?;
        // Break the FTS table so the next search hits a real SQL error.
        db.write(|tx| Ok(tx.execute("DROP TABLE message_words", [])?))
            .map_err(|_| AppError::Unavailable)?;
        let result = block_on(engine.search(query("garten", None)));
        assert!(matches!(result, Err(AppError::Unavailable)));
        assert_eq!(engine.diagnostics().db_failures(), 1);
        Ok(())
    }

    #[test]
    fn blocking_db_work_runs_off_the_polling_thread() -> Result<(), AppError> {
        let (_dir, _db, engine, hit) = file_backed_engine(Some(Arc::new(NoopEmbedder)))?;
        let polling_thread = std::thread::current().id();

        let hits = block_on(engine.search(query("garten", None)))?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, hit);
        let worker_thread = engine
            .diagnostics()
            .last_blocking_thread()
            .expect("the blocking read ran");
        assert_ne!(
            worker_thread, polling_thread,
            "DbHandle::read must run on a background thread, not the polling thread"
        );

        // Direct synchronous callers run on their own thread.
        let hits = engine.search_blocking(&query("garten", None), None)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(
            engine.diagnostics().last_blocking_thread(),
            Some(polling_thread),
            "search_blocking runs on the caller's thread"
        );
        Ok(())
    }

    #[test]
    fn a_stopped_search_ends_and_leaves_the_connection_usable() -> Result<(), AppError> {
        let (_dir, db, engine, _hit) = file_backed_engine(None)?;
        let stop = SearchStop::default();
        let signal = stop.signal();
        let counting = db.read(|conn| {
            let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n)
                           SELECT count(*) FROM n";
            let count = || conn.query_row(endless, [], |row| row.get::<_, i64>(0));
            Ok(std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    drop(stop);
                });
                signal.run(conn, count).transpose()
            })?)
        });
        assert!(counting.is_err(), "the endless query was interrupted");
        let words = query("garten", None);
        assert_eq!(
            engine.search_until(&words, None, &signal).err(),
            Some(AppError::Cancelled)
        );
        assert_eq!(engine.diagnostics().db_failures(), 0);
        assert_eq!(engine.search_blocking(&words, None)?.len(), 1);
        Ok(())
    }

    #[test]
    fn conditions_leave_out_similar_names_and_meanings() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let add = |uid, subject, from, date| {
            let thread = format!("t-{uid}");
            seed_message(
                &db.conn,
                folder,
                uid,
                &thread,
                subject,
                Some(from),
                None,
                date,
                "",
            )
            .map_err(crate::unavailable)
        };
        let anna = add(1, "Neue Rechnung", "anna@example.invalid", 1_000)?;
        let anne = add(2, "Neue Rechnung", "anne@example.invalid", 2_000)?;
        let old = add(3, "Rechnung vom Shop", "shop@example.invalid", 500)?;
        let embedding = synthetic_embedding(3);
        seed_vector(&db.conn, old, &embedding).map_err(crate::unavailable)?;
        let find = |text: &str| -> Result<Vec<_>, AppError> {
            let caches = SearchCaches::default();
            let hits =
                search_with_conn(&db.conn, &query(text, None), Some(&embedding[..]), &caches)?;
            Ok(hits.into_iter().map(|hit| hit.message).collect())
        };
        assert_eq!(find("rechnung from:anna")?, [anna]);
        assert_eq!(find("\"neue rechnung\"")?, [anne, anna]);
        assert_eq!(find("rechnung -neue")?, [old]);
        assert_eq!(find("von:shop")?, [old]);
        assert_eq!(find("after:1970")?.len(), 3);
        assert!(find("rechnung hat:anhang")?.is_empty());
        assert!(find("rechnung after:2001")?.is_empty());
        assert_eq!(find("rechnung")?.len(), 3);
        Ok(())
    }

    /// The engine future pends until the background worker answers, so a
    /// noop-waker poll loop with yields drives it without a runtime.
    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(output) => return output,
                std::task::Poll::Pending => std::thread::yield_now(),
            }
        }
    }
}
