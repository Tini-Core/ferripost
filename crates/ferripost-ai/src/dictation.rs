//! Who writes down what the user says.
//!
//! The speech model on this device is the default. Apple's recognition and any
//! provider can be chosen instead. The recording lives in memory only and goes
//! to the one that was chosen.

use ferripost_core::{AppError, DispatchContext, ProtectedMailClass};
use tokio_util::sync::CancellationToken;

use crate::providers::ProviderError;
use crate::providers::registry::ProfileRegistry;
use crate::resource_gate::Lane;
use crate::speech::SpeechModel;
use crate::tasks::{
    AiTask, BlockReason, assignment, is_on_device, local_gate, log_local_usage, settings,
};

/// Quieter than this, a microphone was muted. A model would make words up.
const SILENCE: u16 = (i16::MAX as f32 * 0.01) as u16;
/// The header of a WAV file without extra chunks.
const WAV_HEADER: usize = 44;

/// Why a recording did not become text.
#[derive(Debug)]
pub enum DictationProblem {
    /// Nobody spoke, or nothing could be understood.
    NothingHeard,
    Blocked(BlockReason),
    /// The request failed. The text says why.
    Failed(String),
}

impl From<AppError> for DictationProblem {
    fn from(error: AppError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<ProviderError> for DictationProblem {
    fn from(error: ProviderError) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The value of `ai.sttProfile` for the speech model on this device.
pub const LOCAL: &str = "local";
/// The value of `ai.sttProfile` for Apple's recognition.
pub const APPLE: &str = "apple";

/// Who writes down what is said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writer {
    /// The speech model on this device.
    Model,
    /// Apple's recognition on this Mac.
    Apple,
    /// The provider that was chosen, see [`transcribe`].
    Provider,
}

/// The speech model does it unless something else was chosen.
pub fn writer(registry: &ProfileRegistry) -> Result<Writer, AppError> {
    let [profile] = settings(registry, [AiTask::Dictate.profile_key()])?;
    Ok(match profile.as_str() {
        "" | LOCAL => Writer::Model,
        APPLE => Writer::Apple,
        _ => Writer::Provider,
    })
}

/// The 16-bit samples of a WAV file.
fn samples(wav: &[u8]) -> impl Iterator<Item = i16> {
    let samples = wav.get(WAV_HEADER..).unwrap_or_default();
    samples
        .chunks_exact(2)
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
}

/// A WAV file with 16-bit samples in which nobody speaks.
fn is_silent(wav: &[u8]) -> bool {
    samples(wav).all(|sample| sample.unsigned_abs() < SILENCE)
}

/// The words of a recording (WAV, 16 kHz, mono, 16-bit samples), written down
/// by the speech model on this device.
pub async fn write_down(
    model: &SpeechModel,
    wav: &[u8],
    cancel: &CancellationToken,
) -> Result<String, DictationProblem> {
    if is_silent(wav) {
        return Err(DictationProblem::NothingHeard);
    }
    let samples = samples(wav).map(|sample| f32::from(sample) / 32_768.0);
    let text = model.write_down(samples.collect(), cancel).await?;
    if text.is_empty() {
        return Err(DictationProblem::NothingHeard);
    }
    Ok(text)
}

/// The words of a recording (WAV, 16-bit samples), written down by the
/// provider that was chosen.
pub async fn transcribe(
    registry: &ProfileRegistry,
    wav: &[u8],
    cancel: &CancellationToken,
) -> Result<String, DictationProblem> {
    let (profile, model) =
        assignment(registry, AiTask::Dictate)?.map_err(DictationProblem::Blocked)?;
    if is_silent(wav) {
        return Err(DictationProblem::NothingHeard);
    }
    let ctx = DispatchContext::from_is_local(ProtectedMailClass::Plain, is_on_device(&profile));
    let gate = local_gate(&profile);
    let _permit = match &gate {
        Some(gate) => Some(gate.acquire_lane(Lane::Foreground, cancel).await?),
        None => None,
    };
    // Speech has one common endpoint, whatever the provider speaks for text.
    let client = registry.chat_client(&profile.id, &model)?;
    let result = client.transcribe(wav, &model, ctx, cancel).await?;
    if !crate::budget::is_priced_external(&profile) {
        log_local_usage(registry.db(), &model, 0, 0)?;
    }
    let text = result.text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("[EMPTY]") {
        return Err(DictationProblem::NothingHeard);
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_muted_recording_is_silent() {
        let wav = |sample: i16| {
            let mut wav = vec![0; WAV_HEADER];
            wav.extend(sample.to_le_bytes().repeat(100));
            wav
        };
        assert!(is_silent(&[]));
        assert!(is_silent(&wav(0)));
        assert!(is_silent(&wav(-100)));
        assert!(!is_silent(&wav(-4000)));
        assert!(!is_silent(&wav(i16::MIN)));
    }
}
