//! Bounded attachment picking.
//!
//! [`read_bounded_attachments`] is the shared, platform-independent loader:
//! it enforces the composer caps (20 files / 18 MiB total, matching
//! `ferripost-app`'s outgoing-attachment limits). Each path is opened exactly
//! once; the size check and the bounded read happen on the same open file
//! handle, so a path swapped between a metadata call and a read (TOCTOU)
//! cannot hang the thread on a FIFO or pull an unbounded file into RAM.
//!
//! [`MacOsFilePicker`] runs a native `NSOpenPanel` and feeds the selected
//! URLs through the same bounded loader; [`StubFilePicker`] does the same
//! with preconfigured paths for tests.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use ferripost_core::AppError;

/// Most files one outgoing mail may carry (matches the composer cap).
pub const MAX_ATTACHMENTS: usize = 20;
/// Total size cap for one outgoing mail, in raw bytes (matches the composer).
pub const MAX_TOTAL_BYTES: usize = 18 * 1024 * 1024;

/// One picked attachment, content included.
///
/// The manual `Debug` implementation prints only the filename, MIME type and
/// byte length — never the raw bytes, which may hold private mail content.
#[derive(Clone, PartialEq, Eq)]
pub struct PickedAttachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for PickedAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PickedAttachment")
            .field("filename", &self.filename)
            .field("mime_type", &self.mime_type)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

/// A source of user-picked attachments.
pub trait FilePicker: Send + Sync {
    /// Picks additional attachments given what the composer already holds.
    ///
    /// `existing_count`/`existing_bytes` are the current attachment count and
    /// total size; the caps apply to the sum. Returns `Err(AppError::Cancelled)`
    /// when the user cancels the panel.
    fn pick_attachments(
        &self,
        existing_count: usize,
        existing_bytes: usize,
    ) -> Result<Vec<PickedAttachment>, AppError>;
}

/// Guesses a safe MIME type from the lowercase file extension. The result
/// comes from a fixed table — never from raw user input — and defaults to
/// `application/octet-stream`.
fn mime_for_path(path: &Path) -> String {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    let mime = match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("pdf") => "application/pdf",
        Some("txt" | "md") => "text/plain",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("eml") => "message/rfc822",
        _ => "application/octet-stream",
    };
    mime.to_string()
}

/// Opens `path` exactly once, without blocking on FIFOs.
///
/// On Unix, `O_NONBLOCK` is passed so opening a FIFO returns immediately
/// instead of hanging until a writer appears; the caller then rejects
/// non-regular files from the handle's metadata. The constant is a stable
/// ABI value per platform.
#[cfg(unix)]
fn open_once(path: &Path) -> Result<std::fs::File, AppError> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    const O_NONBLOCK: i32 = 0x0004;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const O_NONBLOCK: i32 = 0x0800;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "linux",
        target_os = "android"
    )))]
    const O_NONBLOCK: i32 = 0;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(|_| AppError::InvalidInput)
}

/// Non-Unix fallback: plain open (no FIFO semantics on these platforms).
#[cfg(not(unix))]
fn open_once(path: &Path) -> Result<std::fs::File, AppError> {
    std::fs::File::open(path).map_err(|_| AppError::InvalidInput)
}

/// Loads `paths` as attachments, enforcing the composer caps.
///
/// Every path is opened exactly once; the metadata check and the bounded
/// read happen on that same handle, eliminating the check-then-read TOCTOU
/// window. Non-regular files (directories, FIFOs, sockets, devices) are
/// rejected from the open handle's metadata. The read is capped at
/// `remaining_budget + 1` bytes via `Read::take`; reading more than the
/// budget means the file grew after the metadata check and is rejected
/// fail-closed.
///
/// Errors: `InvalidInput` for cap violations, non-regular files, missing
/// files and non-UTF-8 filenames; `Unavailable` for read failures.
pub fn read_bounded_attachments(
    paths: &[PathBuf],
    existing_count: usize,
    existing_bytes: usize,
) -> Result<Vec<PickedAttachment>, AppError> {
    let combined_count = existing_count
        .checked_add(paths.len())
        .ok_or(AppError::InvalidInput)?;
    if combined_count > MAX_ATTACHMENTS {
        return Err(AppError::InvalidInput);
    }

    let mut remaining_budget = MAX_TOTAL_BYTES
        .checked_sub(existing_bytes)
        .ok_or(AppError::InvalidInput)?;

    let mut attachments = Vec::with_capacity(paths.len());
    for path in paths {
        // Open once: metadata and read share this handle, so the path cannot
        // be swapped between the size check and the read.
        let file = open_once(path)?;
        let meta = file.metadata().map_err(|_| AppError::InvalidInput)?;

        // Reject anything that is not a regular file (directories, FIFOs,
        // sockets, devices) — reading those could hang or pull in unbounded
        // data.
        if !meta.is_file() {
            return Err(AppError::InvalidInput);
        }

        // Reject before reading a single byte when the file alone exceeds
        // the remaining budget.
        if meta.len() > remaining_budget as u64 {
            return Err(AppError::InvalidInput);
        }

        // Read at most `remaining_budget + 1` bytes. If the file grew between
        // the metadata check and the read, we read one byte too many and
        // fail closed.
        let mut buf = Vec::new();
        file.take(remaining_budget as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| AppError::Unavailable)?;
        if buf.len() > remaining_budget {
            return Err(AppError::InvalidInput);
        }
        remaining_budget -= buf.len();

        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(AppError::InvalidInput)?
            .to_string();
        attachments.push(PickedAttachment {
            filename,
            mime_type: mime_for_path(path),
            bytes: buf,
        });
    }

    Ok(attachments)
}

/// Native `NSOpenPanel` attachment picker (macOS, main thread only).
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsFilePicker;

impl MacOsFilePicker {
    pub fn new() -> Self {
        Self
    }
}

impl FilePicker for MacOsFilePicker {
    fn pick_attachments(
        &self,
        existing_count: usize,
        existing_bytes: usize,
    ) -> Result<Vec<PickedAttachment>, AppError> {
        pick_impl(existing_count, existing_bytes)
    }
}

/// Test double: loads preconfigured paths through the real bounded loader.
#[derive(Debug, Default, Clone)]
pub struct StubFilePicker {
    paths: Vec<PathBuf>,
}

impl StubFilePicker {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self { paths }
    }
}

impl FilePicker for StubFilePicker {
    fn pick_attachments(
        &self,
        existing_count: usize,
        existing_bytes: usize,
    ) -> Result<Vec<PickedAttachment>, AppError> {
        read_bounded_attachments(&self.paths, existing_count, existing_bytes)
    }
}

#[cfg(target_os = "macos")]
fn pick_impl(
    existing_count: usize,
    existing_bytes: usize,
) -> Result<Vec<PickedAttachment>, AppError> {
    macos::pick(existing_count, existing_bytes)
}

#[cfg(not(target_os = "macos"))]
fn pick_impl(
    existing_count: usize,
    existing_bytes: usize,
) -> Result<Vec<PickedAttachment>, AppError> {
    let _ = (existing_count, existing_bytes);
    Err(AppError::Unavailable)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    use ferripost_core::AppError;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::NSURL;

    use super::{PickedAttachment, read_bounded_attachments};

    /// Runs the open panel on the main thread and loads the selection.
    pub(super) fn pick(
        existing_count: usize,
        existing_bytes: usize,
    ) -> Result<Vec<PickedAttachment>, AppError> {
        // `NSOpenPanel` is main-thread only; off the main thread (e.g. in
        // tests) fail closed instead of showing a panel from a worker thread.
        let mtm = MainThreadMarker::new().ok_or(AppError::Unavailable)?;

        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(true);

        if panel.runModal() != NSModalResponseOK {
            return Err(AppError::Cancelled);
        }

        let mut paths = Vec::new();
        for url in panel.URLs().iter() {
            paths.push(file_url_path(&url)?);
        }

        read_bounded_attachments(&paths, existing_count, existing_bytes)
    }

    /// Extracts the filesystem path from a file URL without a lossy UTF-8
    /// round trip: `fileSystemRepresentation` yields the raw OS bytes, which
    /// are converted straight into an `OsStr` — non-UTF-8 paths survive.
    #[allow(unsafe_code)]
    fn file_url_path(url: &NSURL) -> Result<PathBuf, AppError> {
        if !url.isFileURL() {
            return Err(AppError::InvalidInput);
        }
        // `fileSystemRepresentation` returns a pointer to a null-terminated
        // C string owned by the URL, valid for the URL's lifetime.
        let ptr = url.fileSystemRepresentation();
        // SAFETY: `fileSystemRepresentation` guarantees a valid
        // null-terminated C string for file URLs (checked above).
        let c_str = unsafe { CStr::from_ptr(ptr.as_ptr()) };
        Ok(PathBuf::from(OsStr::from_bytes(c_str.to_bytes())))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn write_file(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path).unwrap_or_else(|err| {
            panic!("create {}: {err}", path.display());
        });
        file.write_all(contents)
            .unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
        path
    }

    #[test]
    fn loads_valid_files_with_mime_guess() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let text = write_file(dir.path(), "note.txt", b"hello");
        let image = write_file(dir.path(), "photo.PNG", b"\x89PNG\r\n");

        let picked = read_bounded_attachments(&[text, image], 0, 0)
            .unwrap_or_else(|err| panic!("load: {err}"));
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].filename, "note.txt");
        assert_eq!(picked[0].mime_type, "text/plain");
        assert_eq!(picked[0].bytes, b"hello");
        assert_eq!(picked[1].filename, "photo.PNG");
        assert_eq!(picked[1].mime_type, "image/png", "extension is lowercased");
    }

    #[test]
    fn unknown_extension_defaults_to_octet_stream() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let path = write_file(dir.path(), "data.xyz", b"x");
        let picked =
            read_bounded_attachments(&[path], 0, 0).unwrap_or_else(|err| panic!("load: {err}"));
        assert_eq!(picked[0].mime_type, "application/octet-stream");
    }

    #[test]
    fn rejects_more_than_max_attachments() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let paths: Vec<PathBuf> = (0..MAX_ATTACHMENTS + 1)
            .map(|index| write_file(dir.path(), &format!("f{index}.txt"), b"x"))
            .collect();
        assert!(matches!(
            read_bounded_attachments(&paths, 0, 0),
            Err(AppError::InvalidInput)
        ));

        let one = write_file(dir.path(), "one.txt", b"x");
        assert!(
            matches!(
                read_bounded_attachments(&[one], MAX_ATTACHMENTS, 0),
                Err(AppError::InvalidInput)
            ),
            "existing count counts toward the cap"
        );
    }

    #[test]
    fn rejects_over_budget_before_reading() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));

        // Existing bytes alone push any further file over the cap.
        let small = write_file(dir.path(), "small.txt", b"x");
        assert!(matches!(
            read_bounded_attachments(&[small], 0, MAX_TOTAL_BYTES),
            Err(AppError::InvalidInput)
        ));

        // A file that is over budget on its own, followed by a directory:
        // the budget check must fire on the first file's open handle, before
        // the directory is examined and before any byte is read.
        let big_contents = vec![0_u8; MAX_TOTAL_BYTES + 1];
        let big = write_file(dir.path(), "big.bin", &big_contents);
        let subdir = dir.path().join("subdir");
        std::fs::create_dir(&subdir).unwrap_or_else(|err| panic!("mkdir: {err}"));
        assert!(matches!(
            read_bounded_attachments(&[big, subdir], 0, 0),
            Err(AppError::InvalidInput)
        ));
    }

    #[test]
    fn rejects_non_regular_and_missing_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        assert!(
            matches!(
                read_bounded_attachments(&[dir.path().to_path_buf()], 0, 0),
                Err(AppError::InvalidInput)
            ),
            "directories are not attachments"
        );
        let missing = dir.path().join("missing.txt");
        assert!(matches!(
            read_bounded_attachments(&[missing], 0, 0),
            Err(AppError::InvalidInput)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_hanging() {
        // A FIFO swapped in for a regular file must be rejected from the open
        // handle's metadata — never read (which would hang).
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let fifo = dir.path().join("pipe.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap_or_else(|err| panic!("mkfifo spawn: {err}"));
        assert!(status.success(), "mkfifo must succeed");
        assert!(
            matches!(
                read_bounded_attachments(&[fifo], 0, 0),
                Err(AppError::InvalidInput)
            ),
            "FIFOs are not regular files and must be rejected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn follows_symlinks_to_regular_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let target = write_file(dir.path(), "target.txt", b"content");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap_or_else(|err| panic!("symlink: {err}"));
        let picked =
            read_bounded_attachments(&[link], 0, 0).unwrap_or_else(|err| panic!("load: {err}"));
        assert_eq!(picked[0].bytes, b"content");
    }

    #[test]
    fn bounded_take_rejects_file_exceeding_budget() {
        // A file whose metadata size fits the budget is read with
        // `take(budget + 1)`. Write a file that is exactly at the budget
        // boundary, then confirm a file one byte over is rejected by the
        // metadata check before any read.
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));

        // Exactly at the budget: accepted.
        let exact = write_file(dir.path(), "exact.bin", &vec![0_u8; MAX_TOTAL_BYTES]);
        let picked =
            read_bounded_attachments(&[exact], 0, 0).unwrap_or_else(|err| panic!("load: {err}"));
        assert_eq!(picked[0].bytes.len(), MAX_TOTAL_BYTES);

        // One byte over: rejected by the metadata check on the open handle.
        let over = write_file(dir.path(), "over.bin", &vec![0_u8; MAX_TOTAL_BYTES + 1]);
        assert!(matches!(
            read_bounded_attachments(&[over], 0, 0),
            Err(AppError::InvalidInput)
        ));
    }

    #[test]
    fn cumulative_budget_across_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let half = MAX_TOTAL_BYTES / 2;
        let a = write_file(dir.path(), "a.bin", &vec![0_u8; half]);
        let b = write_file(dir.path(), "b.bin", &vec![0_u8; half]);
        let c = write_file(dir.path(), "c.bin", b"x");

        // a + b exactly fill the budget; c pushes over.
        assert!(matches!(
            read_bounded_attachments(&[a, b, c], 0, 0),
            Err(AppError::InvalidInput)
        ));

        // a + b alone fit.
        let a = write_file(dir.path(), "a2.bin", &vec![0_u8; half]);
        let b = write_file(dir.path(), "b2.bin", &vec![0_u8; half]);
        let picked =
            read_bounded_attachments(&[a, b], 0, 0).unwrap_or_else(|err| panic!("load: {err}"));
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn debug_never_prints_raw_bytes() {
        let attachment = PickedAttachment {
            filename: "secret.txt".to_string(),
            mime_type: "text/plain".to_string(),
            bytes: b"TOP-SECRET-CONTENT".to_vec(),
        };
        let debug = format!("{attachment:?}");
        assert!(debug.contains("secret.txt"));
        assert!(debug.contains("text/plain"));
        assert!(debug.contains("18"), "byte length is printed: {debug}");
        assert!(
            !debug.contains("TOP-SECRET-CONTENT"),
            "raw bytes must never appear in Debug: {debug}"
        );
    }

    #[test]
    fn stub_picker_uses_the_bounded_loader() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("tempdir: {err}"));
        let path = write_file(dir.path(), "a.txt", b"a");
        let stub = StubFilePicker::new(vec![path]);
        let picked = stub
            .pick_attachments(0, 0)
            .unwrap_or_else(|err| panic!("pick: {err}"));
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].filename, "a.txt");

        assert!(matches!(
            stub.pick_attachments(MAX_ATTACHMENTS, 0),
            Err(AppError::InvalidInput)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_picker_fails_closed_off_main_thread() {
        if objc2::MainThreadMarker::new().is_some() {
            // Would show a real modal panel; verified manually in the app.
            return;
        }
        let picker = MacOsFilePicker::new();
        let result = picker.pick_attachments(0, 0);
        assert!(
            matches!(result, Err(AppError::Unavailable)),
            "off the main thread the picker must fail closed, got {result:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn macos_picker_fails_closed_off_macos() {
        let picker = MacOsFilePicker::new();
        assert!(matches!(
            picker.pick_attachments(0, 0),
            Err(AppError::Unavailable)
        ));
    }
}
