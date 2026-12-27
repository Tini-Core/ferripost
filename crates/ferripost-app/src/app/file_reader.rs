//! Reads the text of an attached file in a process of its own.
//!
//! Attached files come from strangers. A broken or malicious one can bring the
//! library that opens it to panic, to run forever or to use up the memory. So
//! Ferripost starts itself once more for each file, with [`ARGUMENT`]. That
//! process gets the file through its standard input, shuts itself off from
//! disk and network, and answers with the text. If it dies, only this file
//! stays unread.
//!
//! Scanned pages need the text recognition of macOS, which takes much longer
//! and has to load its models before the process shuts itself off. So the first
//! process only reports them, and a second one, started with [`SCAN_ARGUMENT`],
//! reads the file again and recognises them.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use ferripost_core::{AppError, FileKind};
use ferripost_macos::page_reader::PageReader;
use ferripost_search::{MAX_TEXT_CHARS, file_text, scan_text};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const ARGUMENT: &str = "--read-file";
const SCAN_ARGUMENT: &str = "--read-scan";
/// Larger files are not read.
pub(crate) const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// How often the process looks at its own memory.
const WATCH_INTERVAL: Duration = Duration::from_millis(10);
/// Deeply nested files need a deep stack.
const STACK_BYTES: usize = 64 * 1024 * 1024;
/// The process answers with this code when the file may have scanned pages. The
/// text of the other pages comes as usual.
const MAY_BE_SCANNED: i32 = 3;
/// The process ends when it needs more than this.
const MAX_MEMORY: u64 = 768 * 1024 * 1024;
/// Limits of processor time. While the computer is busy, a process in the
/// background hardly gets any. That must not count against the file.
const MAX_WORK: Duration = Duration::from_secs(60);
const MAX_SCAN_WORK: Duration = Duration::from_secs(300);
/// After so much work no further page is recognised, so that the text of the
/// pages before is not lost.
const RECOGNITION_WORK: Duration = Duration::from_secs(200);
/// Then the app gives up on a process, however busy the computer is.
const MAX_WAIT: Duration = Duration::from_secs(30 * 60);

/// Reads one file and ends the process, if it was started for that. The app
/// calls this before anything else.
pub fn serve_if_asked() {
    let mut arguments = std::env::args().skip(1);
    let code = match arguments.next().as_deref() {
        Some(ARGUMENT) => arguments
            .next()
            .and_then(|kind| FileKind::from_name(&kind))
            .and_then(serve_file),
        Some(SCAN_ARGUMENT) => serve_scan(),
        _ => return,
    };
    std::process::exit(code.unwrap_or(1));
}

fn serve_file(kind: FileKind) -> Option<i32> {
    ferripost_macos::process::step_back();
    let content = take_content()?;
    let file = read_locked(MAX_WORK, move || file_text(kind, &content))?;
    let code = match (file.may_be_scanned, file.text.is_empty()) {
        (true, _) => MAY_BE_SCANNED,
        (false, true) => return None,
        (false, false) => 0,
    };
    std::io::stdout().write_all(file.text.as_bytes()).ok()?;
    Some(code)
}

fn serve_scan() -> Option<i32> {
    let content = take_content()?;
    // Loads its models, which is not possible later. In the background it would
    // take up to ten times as long, because the disk serves others first.
    let reader = PageReader::new().ok()?;
    ferripost_macos::process::step_back();
    let text = read_locked(MAX_SCAN_WORK, move || {
        let pages = reader.open(&content)?;
        scan_text(&content, |page| {
            worked_less_than(RECOGNITION_WORK)
                .then(|| pages.read(page))
                .flatten()
        })
    })?;
    std::io::stdout().write_all(text.as_bytes()).ok()?;
    Some(0)
}

/// Takes the file from the standard input.
fn take_content() -> Option<Vec<u8>> {
    // Messages of the libraries may quote the file.
    std::panic::set_hook(Box::new(|_| {}));
    let mut content = Vec::new();
    std::io::stdin()
        .take(MAX_FILE_BYTES as u64)
        .read_to_end(&mut content)
        .ok()?;
    Some(content)
}

/// Opens the file only after this process is shut off from everything else.
fn read_locked<T: Send + 'static>(
    work: Duration,
    read: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    ferripost_macos::sandbox::shut_off().ok()?;
    std::thread::spawn(move || end_in_time(work));
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(read)
        .ok()?
        .join()
        .ok()?
}

/// Ends this process when it takes too much work or memory.
fn end_in_time(work: Duration) {
    while worked_less_than(work)
        && ferripost_macos::process::memory().is_some_and(|bytes| bytes < MAX_MEMORY)
    {
        std::thread::sleep(WATCH_INTERVAL);
    }
    std::process::exit(1);
}

fn worked_less_than(limit: Duration) -> bool {
    ferripost_macos::process::cpu_time().is_some_and(|work| work < limit)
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
        if content.len() >= MAX_FILE_BYTES {
            return Ok(None);
        }
        let answer = self
            .ask(&[ARGUMENT, kind.name()], content, MAX_WAIT)
            .await?;
        let Some((code, text)) = answer else {
            return Ok(None);
        };
        let text = Some(text).filter(|text| !text.is_empty());
        if code != Some(MAY_BE_SCANNED) {
            return Ok(text.filter(|_| code == Some(0)));
        }
        let scan = self.ask(&[SCAN_ARGUMENT], content, MAX_WAIT).await?;
        Ok(match scan {
            Some((Some(0), all)) if !all.is_empty() => Some(all),
            // The pages that are not scanned can still be found.
            _ => text,
        })
    }

    /// Gives the file to a process and waits for its answer: the code it ended
    /// with and what it wrote. `None` when it took too long or wrote no text.
    async fn ask(
        &self,
        arguments: &[&str],
        content: &[u8],
        time: Duration,
    ) -> Result<Option<(Option<i32>, String)>, AppError> {
        let program = self.program.as_ref().ok_or(AppError::Unavailable)?;
        let mut process = tokio::process::Command::new(program)
            .args(arguments)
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
            taken.ok()?;
            Some(process.wait().await.ok()?.code())
        };
        let code = tokio::time::timeout(time, work).await.ok().flatten();
        Ok(code.and_then(|code| Some((code, String::from_utf8(text).ok()?))))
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
    async fn a_scan_is_read_by_a_second_process() {
        let dir = tempfile::tempdir().expect("dir");
        let first = "if [ $1 = --read-file ]; then echo cover; exit 3; fi";
        for (second, expected) in [
            ("echo cover and scan; cat", "cover and scan\ncontent"),
            // Without a result the first answer counts.
            ("echo half; exit 1", "cover\n"),
            ("exit 0", "cover\n"),
            ("kill -9 $$", "cover\n"),
        ] {
            let reader = script(dir.path(), &format!("{first}\n{second}"));
            assert_eq!(
                reader.read(FileKind::Pdf, b"content").await,
                Ok(Some(expected.to_owned())),
                "{second}"
            );
        }
        let nothing = script(dir.path(), "[ $1 = --read-file ] && exit 3; exit 1");
        assert_eq!(nothing.read(FileKind::Pdf, b"").await, Ok(None));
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
        assert_eq!(stuck.ask(&[ARGUMENT, "pdf"], &large, time).await, Ok(None));
        let gone = FileReader::with_program(dir.path().join("nothing"));
        assert_eq!(
            gone.read(FileKind::Pdf, b"").await,
            Err(AppError::Unavailable)
        );
    }
}
