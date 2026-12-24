//! Dictation on this device: a local model writes down a recording.
//!
//! [`SpeechModel`] runs Parakeet Ultra (Moondream's further training of
//! NVIDIA's Parakeet TDT 0.6B v3, CC BY 4.0). It knows 25 European languages
//! and hears by itself which one is spoken. [`SpeechFiles`] fetches it once.

mod decode;
mod features;
mod files;
mod model;
mod pauses;

pub use files::SpeechFiles;
pub use model::SpeechModel;

/// The model hears this many samples a second.
pub const SAMPLE_RATE: usize = 16_000;

#[cfg(test)]
mod tests;
