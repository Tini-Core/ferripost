//! The files of the search model on disk and where they come from.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ferripost_core::AppError;
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

use super::EMBEDDING_MODEL;

const HOST: &str = "https://huggingface.co";
const TOKENIZER: &str = "tokenizer.json";
const NETWORK: &str = "onnx/model_quantized.onnx";
/// Several times the real size of about 280 MB.
const MAX_FILE_BYTES: u64 = 1 << 30;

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
        ferripost_core::ensure_hybrid_tls_provider()?;
        let secure_only = host.starts_with("https:");
        let client = reqwest::Client::builder()
            .https_only(secure_only)
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(unavailable)?;
        for name in [TOKENIZER, NETWORK] {
            let url = format!("{host}/{EMBEDDING_MODEL}/resolve/main/{name}");
            fetch(&client, &url, &self.dir.join(name)).await?;
        }
        Ok(())
    }
}

/// The file appears under its name only once it is complete.
async fn fetch(client: &reqwest::Client, url: &str, target: &Path) -> Result<(), AppError> {
    let answer = client.get(url).send().await.map_err(unavailable)?;
    let answer = answer.error_for_status().map_err(unavailable)?;
    let expected = answer.content_length();
    let folder = target.parent().ok_or(AppError::InvalidInput)?;
    tokio::fs::create_dir_all(folder)
        .await
        .map_err(unavailable)?;
    let partial = target.with_extension("part");
    let mut file = tokio::fs::File::create(&partial)
        .await
        .map_err(unavailable)?;
    let mut received = 0_u64;
    let mut chunks = answer.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(unavailable)?;
        received += chunk.len() as u64;
        if received > MAX_FILE_BYTES {
            return Err(AppError::Unavailable);
        }
        file.write_all(&chunk).await.map_err(unavailable)?;
    }
    if expected.is_some_and(|expected| expected != received) {
        return Err(AppError::Unavailable);
    }
    file.sync_all().await.map_err(unavailable)?;
    drop(file);
    tokio::fs::rename(&partial, target)
        .await
        .map_err(unavailable)
}

fn unavailable(error: impl std::fmt::Display) -> AppError {
    eprintln!("ferripost: the search model could not be fetched: {error}");
    AppError::Unavailable
}
