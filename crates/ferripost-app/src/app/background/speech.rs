//! The speech model for dictation: fetches it once and says whether it works.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ferripost_ai::dictation::{self, DictationProblem};
use ferripost_ai::speech::{SpeechFiles, SpeechModel};
use ferripost_core::AppError;
use tokio_util::sync::CancellationToken;

use super::model_download::ModelDownload;
use crate::settings_ui::ModelState;

pub struct Speech {
    model: Arc<SpeechModel>,
    download: ModelDownload,
    /// The files are there, but the model did not run.
    broken: AtomicBool,
}

impl Speech {
    pub fn new(models: &Path) -> Self {
        Self {
            model: Arc::new(SpeechModel::new(SpeechFiles::new(models))),
            download: ModelDownload::default(),
            broken: AtomicBool::new(false),
        }
    }

    pub fn state(&self) -> ModelState {
        let cached = self.model.files().is_cached();
        self.download
            .state(cached, self.broken.load(Ordering::Relaxed))
    }

    /// Loads the model while the user still speaks.
    pub fn warm_up(&self) {
        self.model.warm_up();
    }

    /// Fetches the model. A second call while one runs changes nothing and
    /// returns `None`.
    pub async fn fetch(&self) -> Option<Result<(), AppError>> {
        if self.state() == ModelState::Ready || !self.download.start() {
            return None;
        }
        let result = self.model.files().download().await;
        if result.is_ok() {
            self.broken.store(false, Ordering::Relaxed);
        }
        self.download.end(result.is_ok());
        Some(result)
    }

    pub async fn write_down(
        &self,
        wav: &[u8],
        cancel: &CancellationToken,
    ) -> Result<String, DictationProblem> {
        let words = {
            let _span = ferripost_core::span("dictation.write");
            dictation::write_down(&self.model, wav, cancel).await
        };
        let failed = matches!(words, Err(DictationProblem::Failed(_)));
        if !cancel.is_cancelled() {
            self.broken.store(failed, Ordering::Relaxed);
        }
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_model_that_does_not_run_is_shown_as_broken() {
        let dir = tempfile::tempdir().expect("folder");
        let speech = Speech::new(dir.path());
        assert_eq!(speech.state(), ModelState::Missing);
        let model = dir.path().join("parakeet-ultra-int8");
        std::fs::create_dir(&model).expect("folder");
        for name in ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx"] {
            std::fs::write(model.join(name), "not a network").expect("file");
        }
        std::fs::write(model.join("tokens.txt"), "<blk> 0\n").expect("file");
        assert_eq!(speech.state(), ModelState::Ready);

        let cancel = CancellationToken::new();
        let mut wav = vec![0; 44];
        let muted = speech.write_down(&wav, &cancel).await;
        assert!(matches!(muted, Err(DictationProblem::NothingHeard)));
        assert_eq!(speech.state(), ModelState::Ready, "silence breaks nothing");
        wav.extend(9000_i16.to_le_bytes().repeat(16_000));
        let words = speech.write_down(&wav, &cancel).await;
        assert!(matches!(words, Err(DictationProblem::Failed(_))));
        assert_eq!(speech.state(), ModelState::Broken);
    }
}
