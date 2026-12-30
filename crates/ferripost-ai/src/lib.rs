#![forbid(unsafe_code)]

//! Ferris: Ferripost's AI subsystem.
//!
//! All untrusted mail data, including sender names and writing samples, passes
//! through [`untrusted::wrap_untrusted`]. AI clients reject redirects and non-
//! loopback HTTP, respect local-only mode and set explicit timeouts. Keep API
//! keys in [`zeroize::Zeroizing`] and out of Debug output.

pub mod apple_fm;
pub mod budget;
pub mod chat;
pub mod conversation;
pub mod dictation;
pub mod drafts;
pub mod embeddings;
pub mod events;
pub mod followups;
mod model_files;
pub mod model_test;
mod onnx;
pub mod providers;
pub mod queue;
pub mod resource_gate;
pub mod rules;
pub mod speech;
pub mod task_scan;
pub mod tasks;
pub mod triage;
pub mod untrusted;
