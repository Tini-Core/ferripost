use std::path::Path;
use std::sync::{Arc, Mutex};

use ferripost_core::AppError;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;

#[tokio::test]
async fn without_the_files_there_is_an_error_and_no_wait() {
    let model = SpeechModel::new(SpeechFiles::new(Path::new("/nonexistent")));
    model.warm_up();
    let cancel = CancellationToken::new();
    let words = model.write_down(vec![0.1; SAMPLE_RATE], &cancel).await;
    assert!(matches!(words, Err(AppError::Unavailable)));
}

/// Answers every request with `hello` and notes the paths.
async fn server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let host = format!("http://{}", listener.local_addr().expect("address"));
    let paths = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&paths);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0; 4096];
            let length = stream.read(&mut request).await.expect("request");
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let path = request.split(' ').nth(1).expect("path").to_owned();
            seen.lock().expect("paths").push(path);
            let answer = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
            stream.write_all(answer.as_bytes()).await.expect("answer");
        }
    });
    (host, paths)
}

#[tokio::test]
async fn only_the_expected_files_are_kept() {
    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    let (host, paths) = server().await;
    let dir = tempfile::tempdir().expect("folder");
    let files = SpeechFiles::new(dir.path());
    let wanted = [("tokens.txt", HELLO), ("encoder.int8.onnx", "another hash")];
    let result = files.download_from(&host, &wanted).await;
    assert!(matches!(result, Err(AppError::Unavailable)));

    let kept = std::fs::read(files.tokens()).expect("the right file");
    assert_eq!(kept, b"hello");
    assert!(!files.encoder().exists(), "a changed file is not used");
    assert!(!files.is_cached());
    let paths = paths.lock().expect("paths");
    // A fixed version, so that nobody can change the model later.
    assert!(paths.iter().all(|path| path.contains("/resolve/c220037")));
}

/// Needs the model: `FERRIPOST_SPEECH_MODELS` is the folder that has
/// `parakeet-ultra-int8`, `FERRIPOST_SPEECH_WAVS` one with recordings.
#[tokio::test]
#[ignore = "needs the speech model, about 670 MB"]
async fn the_real_model_writes_down_recordings() {
    let folder = |name: &str| std::env::var(name).expect(name);
    let model = SpeechModel::new(SpeechFiles::new(Path::new(&folder(
        "FERRIPOST_SPEECH_MODELS",
    ))));
    let mut files: Vec<_> = std::fs::read_dir(folder("FERRIPOST_SPEECH_WAVS"))
        .expect("folder")
        .map(|entry| entry.expect("entry").path())
        .collect();
    files.sort();
    for file in files {
        let wav = std::fs::read(&file).expect("recording");
        let started = std::time::Instant::now();
        let words = crate::dictation::write_down(&model, &wav, &CancellationToken::new()).await;
        println!("{} {:.0?} {words:?}", file.display(), started.elapsed());
    }
}
