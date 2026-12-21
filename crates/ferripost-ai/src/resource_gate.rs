//! Two-lane scheduling of requests to LOCAL AI resources.
//!
//! Backed by the single canonical drop-safe [`ferripost_core::TwoLanePriorityGate`]
//! shared across `ferripost-ai` and `ferripost-mail` (P1-2, P2 #4).

use std::time::Duration;

use ferripost_core::ServiceFuture;
pub use ferripost_core::{
    GatePermit, GatePolicy, GateSnapshot, Lane, TwoLanePriorityGate as TwoLaneResourceGate,
};

use crate::ResourcePermit;

/// Text models on a local server: two slots, background work never in front
/// of the user (ref: `LOCAL_LLM_POLICY`).
pub const LOCAL_LLM_POLICY: GatePolicy = GatePolicy {
    max_in_flight: 2,
    max_background_in_flight: 1,
    background_max_wait: Duration::from_millis(5_000),
    max_waiters: None,
};

/// Apple Foundation Models: one serial helper process.
pub const APPLE_FM_POLICY: GatePolicy = GatePolicy {
    max_in_flight: 1,
    max_background_in_flight: 1,
    background_max_wait: Duration::from_millis(5_000),
    max_waiters: None,
};

/// Embeddings: query embeddings never wait for a running batch; only one
/// passage batch at a time, with a guaranteed start within 2 s.
pub const EMBED_POLICY: GatePolicy = GatePolicy {
    max_in_flight: usize::MAX,
    max_background_in_flight: 1,
    background_max_wait: Duration::from_millis(2_000),
    max_waiters: None,
};

impl ResourcePermit for GatePermit {}

impl crate::LocalResourceGate for TwoLaneResourceGate {
    fn acquire(&self) -> ServiceFuture<'_, Box<dyn ResourcePermit>> {
        Box::pin(async move {
            let permit = self.acquire_foreground().await?;
            Ok(Box::new(permit) as Box<dyn ResourcePermit>)
        })
    }
}

#[cfg(test)]
mod tests;
