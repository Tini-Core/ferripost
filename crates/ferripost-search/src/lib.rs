#![forbid(unsafe_code)]

mod engine;
mod found;
mod fts;
mod fuzzy_sender;
mod operators;
mod query;
mod ranking;
mod searchable;
mod vector;

#[cfg(test)]
mod probe;
#[cfg(test)]
mod test_util;

// The app and indexer share a single object-safe contract.
pub use engine::{
    DegradationEvent, HybridSearchEngine, SearchCaches, SearchDiagnostics, SearchStop, StopSignal,
    search_with_conn,
};
pub use ferripost_core::{HybridSearchQuery, SearchHit, SearchService};
pub use found::{FoundMail, describe_hits};
pub use query::{
    build_fts_match, fold_for_search, fts_terms, query_terms, quote_fts5, short_terms,
};
pub use vector::{EMBEDDING_DIMENSIONS, NoopEmbedder, QueryEmbedder, encode_vector};
#[cfg(any(test, feature = "test-util"))]
pub use vector::{MockEmbedder, outline_place};

use ferripost_core::AppError;

/// Map a database failure to the service-level error. Details stay out of
/// the user-facing error by contract; the search service degrades to
/// "unavailable" rather than leaking SQL internals.
pub(crate) fn unavailable(_error: rusqlite::Error) -> AppError {
    AppError::Unavailable
}
