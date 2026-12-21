#![forbid(unsafe_code)]

//! Ferris: Ferripost's AI subsystem.
//!
//! All untrusted mail data, including sender names and writing samples, passes
//! through [`untrusted::wrap_untrusted`]. AI clients reject redirects and non-
//! loopback HTTP, respect local-only mode and set explicit timeouts. Keep API
//! keys in [`zeroize::Zeroizing`] and out of Debug output.

use ferripost_core::{AccountId, DraftId, MessageId, ServiceFuture, ThreadKey};

pub mod apple_fm;
pub mod budget;
pub mod chat;
pub mod drafts;
pub mod embeddings;
pub mod events;
pub mod followups;
pub mod providers;
pub mod resource_gate;
pub mod rules;
pub mod triage;
pub mod untrusted;

pub trait AiProvider: Send + Sync {
    fn complete(&self, prompt: String) -> ServiceFuture<'_, String>;
}
pub trait LocalResourceGate: Send + Sync {
    /// Dropping the returned permit releases capacity, including on cancellation.
    fn acquire(&self) -> ServiceFuture<'_, Box<dyn ResourcePermit>>;
}
pub trait ResourcePermit: Send {}
pub trait EmbeddingService: Send + Sync {
    fn embed(&self, text: String) -> ServiceFuture<'_, Box<[f32; 768]>>;
}
pub trait AppleFmClient: AiProvider {
    fn available(&self) -> ServiceFuture<'_, bool>;
}
pub trait TriageService: Send + Sync {
    fn classify(&self, message: MessageId) -> ServiceFuture<'_, ()>;
}
pub trait DraftService: Send + Sync {
    fn draft(&self, thread: ThreadKey, instructions: String) -> ServiceFuture<'_, DraftId>;
}
pub trait ChatService: Send + Sync {
    fn ask(&self, account: AccountId, prompt: String) -> ServiceFuture<'_, String>;
}
pub trait RulesService: Send + Sync {
    fn apply(&self, message: MessageId) -> ServiceFuture<'_, ()>;
}
