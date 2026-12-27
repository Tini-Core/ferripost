#![forbid(unsafe_code)]

mod engine;
mod file_text;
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

pub use engine::{
    DegradationEvent, HybridSearchEngine, SearchCaches, SearchDiagnostics, SearchStop, StopSignal,
    search_with_conn,
};
pub use ferripost_core::{HybridSearchQuery, SearchHit};
pub use file_text::{FileText, MAX_TEXT_CHARS, decode_text, file_text, scan_text};
pub use found::{FoundMail, describe_hits};
pub use query::{fold_for_search, query_terms, quote_fts5, short_terms};
pub use vector::{EMBEDDING_DIMENSIONS, QueryEmbedder, encode_vector};
#[cfg(any(test, feature = "test-util"))]
pub use vector::{MockEmbedder, outline_place};

use ferripost_core::AppError;

/// Map a database failure to the service-level error. Details stay out of
/// the user-facing error by contract; the search service degrades to
/// "unavailable" rather than leaking SQL internals.
pub(crate) fn unavailable(_error: rusqlite::Error) -> AppError {
    AppError::Unavailable
}
