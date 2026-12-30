//! Fetches the files of a model from Hugging Face. Nothing about the user is
//! part of a request.

use std::path::Path;
use std::time::Duration;

use ferripost_core::AppError;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub(crate) const HOST: &str = "https://huggingface.co";
/// More than any file of a model has.
const MAX_FILE_BYTES: u64 = 1 << 30;

pub(crate) fn client(host: &str) -> Result<reqwest::Client, AppError> {
    ferripost_core::ensure_hybrid_tls_provider()?;
    reqwest::Client::builder()
        .https_only(host.starts_with("https:"))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(unavailable)
}

/// The file appears under its name only once it is complete and, where its
/// SHA-256 is known, the right one.
pub(crate) async fn fetch(
    client: &reqwest::Client,
    url: &str,
    target: &Path,
    sha256: Option<&str>,
) -> Result<(), AppError> {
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
    let mut hash = Sha256::new();
    let mut chunks = answer.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(unavailable)?;
        received += chunk.len() as u64;
        if received > MAX_FILE_BYTES {
            return Err(unavailable("a file is too large"));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(unavailable)?;
    }
    if expected.is_some_and(|expected| expected != received) {
        return Err(unavailable("a file is incomplete"));
    }
    let digest: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if sha256.is_some_and(|sha256| digest != sha256) {
        return Err(unavailable("a file is not the expected one"));
    }
    file.sync_all().await.map_err(unavailable)?;
    drop(file);
    tokio::fs::rename(&partial, target)
        .await
        .map_err(unavailable)
}

fn unavailable(error: impl std::fmt::Display) -> AppError {
    eprintln!("ferripost: a model could not be fetched: {error}");
    AppError::Unavailable
}
