//! Search by meaning: the local model turns texts into vectors, and mail with a
//! similar vector is found without sharing a word.
//!
//! [`SearchModel`] runs multilingual-e5-base on this device, [`ModelFiles`]
//! fetches it once, and [`EmbeddingIndexer`] keeps `message_vectors` up to date.

mod files;
mod indexer;
mod model;

pub use files::ModelFiles;
pub use indexer::{EmbeddingIndexer, IndexCounts, index_counts};
pub use model::SearchModel;

use ferripost_core::ServiceFuture;

/// The embedding model (must match the `idx_embed_pending` partial index
/// literal in migration 040).
pub const EMBEDDING_MODEL: &str = "Xenova/multilingual-e5-base";
pub use ferripost_search::EMBEDDING_DIMENSIONS;

pub type Vector = Box<[f32; EMBEDDING_DIMENSIONS]>;

/// The model treats questions and the texts to be found differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Passage,
    Query,
}

impl TextKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Passage => "passage: ",
            Self::Query => "query: ",
        }
    }
}

/// Turns texts into vectors of length 1, in order.
pub trait Embedder: Send + Sync {
    fn embed(&self, kind: TextKind, texts: Vec<String>) -> ServiceFuture<'_, Vec<Vector>>;
}

impl<T: Embedder + ?Sized> Embedder for std::sync::Arc<T> {
    fn embed(&self, kind: TextKind, texts: Vec<String>) -> ServiceFuture<'_, Vec<Vector>> {
        (**self).embed(kind, texts)
    }
}

#[cfg(test)]
mod tests;
