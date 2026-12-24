//! The files of the search model on disk and where they come from.

use std::path::{Path, PathBuf};

use ferripost_core::AppError;

use super::EMBEDDING_MODEL;
use crate::model_files::{HOST, client, fetch};

const TOKENIZER: &str = "tokenizer.json";
const NETWORK: &str = "onnx/model_quantized.onnx";

/// Where the model is kept.
#[derive(Clone, Debug)]
pub struct ModelFiles {
    pub(super) dir: PathBuf,
}

impl ModelFiles {
    pub fn new(models: &Path) -> Self {
        Self {
            dir: models.join(EMBEDDING_MODEL),
        }
    }

    pub fn tokenizer(&self) -> PathBuf {
        self.dir.join(TOKENIZER)
    }

    pub fn network(&self) -> PathBuf {
        self.dir.join(NETWORK)
    }

    /// Whether the model works without network.
    pub fn is_cached(&self) -> bool {
        self.tokenizer().is_file() && self.network().is_file()
    }

    /// Fetches the model from Hugging Face. No mail is part of the request.
    pub async fn download(&self) -> Result<(), AppError> {
        self.download_from(HOST).await
    }

    pub(super) async fn download_from(&self, host: &str) -> Result<(), AppError> {
        let client = client(host)?;
        for name in [TOKENIZER, NETWORK] {
            let url = format!("{host}/{EMBEDDING_MODEL}/resolve/main/{name}");
            fetch(&client, &url, &self.dir.join(name), None).await?;
        }
        Ok(())
    }
}
