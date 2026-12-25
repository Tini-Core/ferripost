//! Reads the text of an attached file in a process of its own.
//!
//! Attached files come from strangers. A broken or malicious one can bring the
//! library that opens it to panic, to run forever or to use up the memory. So
//! Ferripost starts itself once more for each file, with [`ARGUMENT`]. That
//! process gets the file through its standard input, shuts itself off from
//! disk and network, and answers with the text. If it dies, only this file
//! stays unread.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use ferripost_core::{AppError, FileKind};
use ferripost_search::{MAX_TEXT_CHARS, file_text};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const ARGUMENT: &str = "--read-file";
/// Larger files are not read.
pub(crate) const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// The process ends when it needs more than this.
const MAX_MEMORY: u64 = 768 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(60);
/// How often the process looks at its own memory.
const WATCH_INTERVAL: Duration = Duration::from_millis(10);
/// Deeply nested files need a deep stack.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Reads one file and ends the process, if it was started for that. The app
/// calls this before anything else.
pub fn serve_if_asked() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() != Some(ARGUMENT) {
        return;
    }
    let read = arguments
        .next()
        .and_then(|kind| FileKind::from_name(&kind))
        .and_then(serve);
    std::process::exit(if read.is_some() { 0 } else { 1 });
}

fn serve(kind: FileKind) -> Option<()> {
    // Messages of the libraries may quote the file.
    std::panic::set_hook(Box::new(|_| {}));
    ferripost_macos::process::step_back();
    let mut content = Vec::new();
    std::io::stdin()
        .take(MAX_FILE_BYTES as u64)
        .read_to_end(&mut content)
        .ok()?;
    ferripost_macos::sandbox::shut_off().ok()?;
    std::thread::spawn(end_in_time);
    let text = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || file_text(kind, &content))
        .ok()?
        .join()
        .ok()??;
    std::io::stdout().write_all(text.as_bytes()).ok()
}

/// Ends this process when it takes too long or too much memory.
fn end_in_time() {
    let started = Instant::now();
    while started.elapsed() < MAX_TIME
        && ferripost_macos::process::memory().is_some_and(|bytes| bytes < MAX_MEMORY)
    {
        std::thread::sleep(WATCH_INTERVAL);
    }
    std::process::exit(1);
}

/// Starts the processes that read files.
pub(crate) struct FileReader {
    program: Option<PathBuf>,
}

impl Default for FileReader {
    /// This app reads files itself.
    fn default() -> Self {
        Self {
            program: std::env::current_exe().ok(),
        }
    }
}

impl FileReader {
    #[cfg(test)]
    pub(crate) fn with_program(program: PathBuf) -> Self {
        Self {
            program: Some(program),
        }
    }

    /// The text of a file. `None` when it has none or cannot be read. An error
    /// means that no process could be started, which says nothing about the
    /// file.
    pub(crate) async fn read(
        &self,
        kind: FileKind,
        content: &[u8],
    ) -> Result<Option<String>, AppError> {
        self.read_within(kind, content, MAX_TIME + Duration::from_secs(5))
            .await
    }

    async fn read_within(
        &self,
        kind: FileKind,
        content: &[u8],
        time: Duration,
    ) -> Result<Option<String>, AppError> {
        if content.len() >= MAX_FILE_BYTES {
            return Ok(None);
        }
        let program = self.program.as_ref().ok_or(AppError::Unavailable)?;
        let mut process = tokio::process::Command::new(program)
            .args([ARGUMENT, kind.name()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Also ends a process that this function no longer waits for.
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| AppError::Unavailable)?;
        let mut input = process.stdin.take().ok_or(AppError::Unavailable)?;
        let output = process.stdout.take().ok_or(AppError::Unavailable)?;
        // No letter is longer than four bytes.
        let mut output = output.take(4 * MAX_TEXT_CHARS as u64);
        let mut text = Vec::new();
        let work = async {
            let give = async move {
                // Fails when the process is dead already. Its answer tells.
                let _ = input.write_all(content).await;
            };
            let (_, taken) = tokio::join!(give, output.read_to_end(&mut text));
            drop(output);
            taken.is_ok() && process.wait().await.is_ok_and(|status| status.success())
        };
        let read = tokio::time::timeout(time, work).await.unwrap_or(false);
        Ok(read.then(|| String::from_utf8(text).ok()).flatten())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    /// A stand-in for the process that reads files.
    pub(crate) fn script(folder: &Path, commands: &str) -> FileReader {
        let path = folder.join("reader");
        std::fs::write(&path, format!("#!/bin/sh\n{commands}\n")).expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("mode");
        FileReader::with_program(path)
    }

    #[tokio::test]
    async fn the_answer_of_the_process_is_the_text() {
        let dir = tempfile::tempdir().expect("dir");
        let echo = script(dir.path(), "echo \"$1 $2\"; cat");
        let text = echo.read(FileKind::Pdf, b"content").await;
        assert_eq!(text, Ok(Some("--read-file pdf\ncontent".to_owned())));
        let large = vec![b'x'; 1_000_000];
        let text = echo.read(FileKind::Text, &large).await.expect("started");
        assert!(text.is_some_and(|text| text.len() > large.len()));
    }

    #[tokio::test]
    async fn a_file_that_ends_or_blocks_the_process_only_stays_unread() {
        let dir = tempfile::tempdir().expect("dir");
        let large = vec![b'x'; 1_000_000];
        for commands in ["kill -9 $$", "echo half; exit 1", "printf '\\377'"] {
            let reader = script(dir.path(), commands);
            assert_eq!(
                reader.read(FileKind::Pdf, &large).await,
                Ok(None),
                "{commands}"
            );
        }
        let stuck = script(dir.path(), "exec sleep 600");
        let time = Duration::from_millis(200);
        assert_eq!(
            stuck.read_within(FileKind::Pdf, &large, time).await,
            Ok(None)
        );
        let gone = FileReader::with_program(dir.path().join("nothing"));
        assert_eq!(
            gone.read(FileKind::Pdf, b"").await,
            Err(AppError::Unavailable)
        );
    }
}
