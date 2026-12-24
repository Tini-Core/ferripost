//! Writes down what the user says with the provider chosen for dictation.
//!
//! Apple's recognition on this Mac is the default and does not come through
//! here. The recording lives in memory only and goes to that one provider.

use ferripost_core::{AppError, DispatchContext, ProtectedMailClass};
use tokio_util::sync::CancellationToken;

use crate::providers::ProviderError;
use crate::providers::registry::ProfileRegistry;
use crate::resource_gate::Lane;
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

/// Does Apple write down what is said? It does unless a provider was chosen.
pub fn uses_apple(registry: &ProfileRegistry) -> Result<bool, AppError> {
    let [profile] = settings(registry, [AiTask::Dictate.profile_key()])?;
    Ok(profile.is_empty() || profile == "apple")
}

/// A WAV file with 16-bit samples in which nobody speaks.
fn is_silent(wav: &[u8]) -> bool {
    let samples = wav.get(WAV_HEADER..).unwrap_or_default();
    samples
        .chunks_exact(2)
        .all(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() < SILENCE)
}

/// The words of a recording (WAV, 16-bit samples).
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
