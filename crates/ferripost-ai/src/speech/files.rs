//! The files of the speech model on disk and where they come from.

use std::path::{Path, PathBuf};

use ferripost_core::AppError;

use crate::model_files::{HOST, client, fetch};

/// Parakeet Ultra with 8-bit numbers, as the sherpa-onnx project exported it.
const REPOSITORY: &str = "csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8";
/// A later change in the repository changes nothing here.
const REVISION: &str = "c220037af473ab14363e57a4f5ef21f8a3d68990";

const ENCODER: &str = "encoder.int8.onnx";
const DECODER: &str = "decoder.int8.onnx";
const JOINER: &str = "joiner.int8.onnx";
const TOKENS: &str = "tokens.txt";
/// Every file with its SHA-256, the small ones first.
const FILES: [(&str, &str); 4] = [
    (
        TOKENS,
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
    (
        JOINER,
        "8a71aaccfdba3d451775507a889afd2257d2e754463fd81095a8c8f290f924c2",
    ),
    (
        DECODER,
        "1fab98fe6c12aded87d2da66272cc9e148d0a0044ce3850a12fe56302ec4a922",
    ),
    (
        ENCODER,
        "b43072e1b721f18a3df03fcfeb763ff7c4debdf29843598a3aba2f703e2780a3",
    ),
];

/// Where the model is kept.
#[derive(Clone, Debug)]
pub struct SpeechFiles {
    dir: PathBuf,
}

impl SpeechFiles {
    pub fn new(models: &Path) -> Self {
        Self {
            dir: models.join("parakeet-ultra-int8"),
        }
    }

    pub(super) fn encoder(&self) -> PathBuf {
        self.dir.join(ENCODER)
    }

    pub(super) fn decoder(&self) -> PathBuf {
        self.dir.join(DECODER)
    }

    pub(super) fn joiner(&self) -> PathBuf {
        self.dir.join(JOINER)
    }

    pub(super) fn tokens(&self) -> PathBuf {
        self.dir.join(TOKENS)
    }

    /// Whether the model works without network.
    pub fn is_cached(&self) -> bool {
        FILES.iter().all(|(name, _)| self.dir.join(name).is_file())
    }

    /// Fetches the model from Hugging Face, about 670 MB. Files that are there
    /// are fetched again, so this also mends a damaged model.
    pub async fn download(&self) -> Result<(), AppError> {
        self.download_from(HOST, &FILES).await
    }

    pub(super) async fn download_from(
        &self,
        host: &str,
        files: &[(&str, &str)],
    ) -> Result<(), AppError> {
        let client = client(host)?;
        for (name, sha256) in files {
            let url = format!("{host}/{REPOSITORY}/resolve/{REVISION}/{name}");
            fetch(&client, &url, &self.dir.join(name), Some(sha256)).await?;
        }
        Ok(())
    }
}
