//! Keeps the search by meaning ready: fetches the model once and gives every
//! new mail its place in the index. Everything runs on this computer.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use ferripost_ai::embeddings::{
    Embedder, EmbeddingIndexer, IndexCounts, ModelFiles, SearchModel, index_counts,
};
use ferripost_core::{AppError, AppEvent};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::model_download::ModelDownload;
use crate::settings_ui::{ModelState, SearchModelView};

/// Showing and fetching mail come first after the start.
const FIRST_RUN: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(60);
/// A download that failed is tried again, less and less often.
const FIRST_RETRY: Duration = Duration::from_secs(60);
const LAST_RETRY: Duration = Duration::from_secs(3_600);
/// So often the views learn how far a long run is.
const BATCHES_PER_NOTICE: usize = 12;

/// The search model and what is known about it.
pub struct SearchIndex {
    model: Arc<SearchModel>,
    download: ModelDownload,
    /// Batches that the model could not work on, one after the other.
    failures: AtomicU8,
    wake: Notify,
}

impl SearchIndex {
    pub fn new(models: &Path) -> Self {
        Self {
            model: Arc::new(SearchModel::new(ModelFiles::new(models))),
            download: ModelDownload::default(),
            failures: AtomicU8::new(0),
            wake: Notify::new(),
        }
    }

    pub fn model(&self) -> &Arc<SearchModel> {
        &self.model
    }

    pub fn is_cached(&self) -> bool {
        self.model.files().is_cached()
    }

    fn state(&self) -> ModelState {
        let broken = self.failures.load(Ordering::Relaxed) > 0;
        self.download.state(self.is_cached(), broken)
    }
}

/// What the settings and the search page show. Counts mail, so not for the
/// main thread.
pub(crate) fn status(services: &LiveAppServices) -> SearchModelView {
    let counts = services
        .db()
        .read(|conn| Ok(index_counts(conn)?))
        .unwrap_or(IndexCounts {
            eligible: 0,
            indexed: 0,
        });
    SearchModelView {
        state: services.search_index.state(),
        eligible: counts.eligible,
        indexed: counts.indexed,
        files_waiting: super::attachment_texts::waiting(services),
    }
}

/// Fetches the model. A second call while one runs changes nothing.
pub(crate) async fn fetch_model(services: &LiveAppServices) -> Result<(), AppError> {
    let index = &services.search_index;
    if index.is_cached() || !index.download.start() {
        return Ok(());
    }
    services.events().publish(AppEvent::SearchIndexChanged);
    let result = index.model.files().download().await;
    index.download.end(result.is_ok());
    services.events().publish(AppEvent::SearchIndexChanged);
    if result.is_ok() {
        index.wake.notify_one();
    }
    result
}

/// Adds everything that is missing in the index.
pub(crate) async fn fill_index<E: Embedder>(
    services: &LiveAppServices,
    embedder: E,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let indexer = EmbeddingIndexer::new(services.db().clone(), embedder);
    let mut batches = 0;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = services.index_pace.wait_for_pause() => {}
        }
        let started = Instant::now();
        let batch = ferripost_core::work("search.index");
        let indexed = indexer.run_batch().await?;
        drop(batch);
        if indexed == 0 {
            break;
        }
        batches += 1;
        if batches % BATCHES_PER_NOTICE == 0 {
            services.events().publish(AppEvent::SearchIndexChanged);
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = services.index_pace.rest(started.elapsed()) => {}
        }
    }
    if batches > 0 {
        services.events().publish(AppEvent::SearchIndexChanged);
    }
    Ok(())
}

pub(crate) async fn run_search_index_loop(
    services: Arc<LiveAppServices>,
    cancel: CancellationToken,
) {
    let index = Arc::clone(&services.search_index);
    let mut pause = FIRST_RUN;
    let mut retry = FIRST_RETRY;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(pause) => {}
            _ = index.wake.notified() => {}
        }
        pause = POLL;
        // With "Local only" the download waits for a click.
        if !index.is_cached() && !services.ai_registry().local_only() {
            let fetched = tokio::select! {
                _ = cancel.cancelled() => {
                    index.download.end(true);
                    return;
                }
                fetched = fetch_model(&services) => fetched,
            };
            if fetched.is_err() {
                pause = retry;
                retry = (retry * 2).min(LAST_RETRY);
            }
        }
        if index.is_cached() {
            let filled = fill_index(&services, Arc::clone(&index.model), &cancel).await;
            let failed = u8::from(filled.is_err());
            if index.failures.swap(failed, Ordering::Relaxed) != failed {
                services.events().publish(AppEvent::SearchIndexChanged);
            }
        }
    }
}
