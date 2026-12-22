//! File-backed outgoing attachments.
//!
//! An outgoing attachment is a [`PathBuf`] plus byte-size/MIME metadata (or a
//! forward reference to an attachment of the original message). Content is
//! read from disk at send time by the mail crate — never held as a base64
//! JSON string in the composer. The limits are
//! 20 files / 18 MiB total per outgoing mail.

use std::collections::HashMap;
use std::path::PathBuf;

use ferripost_macos::file_picker::read_bounded_attachments;

/// Most files one outgoing mail may carry.
pub const MAX_OUTGOING_ATTACHMENTS: usize = 20;
/// Total size cap for one outgoing mail (raw bytes, before any encoding).
pub const MAX_OUTGOING_ATTACHMENT_BYTES: u64 = 18 * 1024 * 1024;

/// Session slot for the new-message composer ("new"); replies use their
/// thread key (`reply:<threadKey>`).
pub const NEW_MESSAGE_SLOT: &str = "new";

/// Where the content of an outgoing attachment comes from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AttachmentSource {
    /// A file the user added; content is read from `path` at send time.
    File { path: PathBuf },
    /// An attachment of the original message a forward carries over; the
    /// mail crate loads it from the original by ID.
    Forward { attachment_id: i64 },
    /// Picked bytes held in memory (P2 #16 — no world-readable temp-dir
    /// spooling); base64-encoded into the outbox payload at send time.
    InMemory { bytes: Vec<u8> },
}

/// One outgoing attachment: metadata only, no content in memory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutgoingAttachment {
    /// Local key for lists and removal.
    pub key: String,
    pub filename: String,
    pub mime_type: String,
    /// Raw byte size (before any transfer encoding).
    pub size_bytes: u64,
    pub source: AttachmentSource,
}

impl OutgoingAttachment {
    /// A user-picked file. `size_bytes` is the on-disk size; the content is
    /// not read here.
    pub fn file(
        key: String,
        filename: String,
        mime_type: String,
        size_bytes: u64,
        path: PathBuf,
    ) -> Self {
        Self {
            key,
            filename,
            mime_type,
            size_bytes,
            source: AttachmentSource::File { path },
        }
    }

    /// A forward reference to an attachment of the original message.
    pub fn forward(
        key: String,
        filename: String,
        mime_type: String,
        size_bytes: u64,
        attachment_id: i64,
    ) -> Self {
        Self {
            key,
            filename,
            mime_type,
            size_bytes,
            source: AttachmentSource::Forward { attachment_id },
        }
    }

    /// A picked attachment held in memory (P2 #16 — no temp-dir spool).
    pub fn in_memory(key: String, filename: String, mime_type: String, bytes: Vec<u8>) -> Self {
        let size_bytes = bytes.len() as u64;
        Self {
            key,
            filename,
            mime_type,
            size_bytes,
            source: AttachmentSource::InMemory { bytes },
        }
    }
}

/// Why offered files were rejected (port of `AddRejection`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddRejection {
    TooMany,
    TooLarge,
}

/// The result of fitting offered files into the caps (port of
/// `fitAttachments`): files are taken in order until a limit is hit; the rest
/// is reported, never silently dropped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FitResult {
    pub accepted: Vec<OutgoingAttachment>,
    pub rejected: Option<AddRejection>,
}

/// Files that were dropped on a mail or pasted into it.
#[derive(Clone, Debug, PartialEq)]
pub enum OfferedFiles {
    Paths(Vec<PathBuf>),
    /// A copied picture, such as a screenshot.
    Picture {
        mime_type: String,
        bytes: Vec<u8>,
    },
}

/// Why a file was not attached.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttachProblem {
    Limit(AddRejection),
    Unreadable,
}

/// Reads offered files until one doesn't fit or can't be read.
pub fn read_offered(
    existing: &[OutgoingAttachment],
    files: OfferedFiles,
    key: &str,
) -> (Vec<OutgoingAttachment>, Option<AttachProblem>) {
    let paths = match files {
        OfferedFiles::Paths(paths) => paths,
        OfferedFiles::Picture { mime_type, bytes } => {
            let ending = mime_type.split(['/', '+']).nth(1).unwrap_or("png");
            let name = format!("image.{ending}");
            let picture = OutgoingAttachment::in_memory(key.to_owned(), name, mime_type, bytes);
            let fit = fit_attachments(existing, vec![picture]);
            return (fit.accepted, fit.rejected.map(AttachProblem::Limit));
        }
    };
    let mut accepted: Vec<OutgoingAttachment> = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let count = existing.len() + accepted.len();
        let bytes = total_bytes(existing) + total_bytes(&accepted);
        if count >= MAX_OUTGOING_ATTACHMENTS {
            return (accepted, Some(AttachProblem::Limit(AddRejection::TooMany)));
        }
        let size = std::fs::metadata(path).ok().filter(|file| file.is_file());
        if size.is_some_and(|file| bytes + file.len() > MAX_OUTGOING_ATTACHMENT_BYTES) {
            return (accepted, Some(AttachProblem::Limit(AddRejection::TooLarge)));
        }
        let read = usize::try_from(bytes).ok().and_then(|bytes| {
            read_bounded_attachments(std::slice::from_ref(path), count, bytes).ok()
        });
        let Some(file) = read.and_then(|mut files| files.pop()) else {
            return (accepted, Some(AttachProblem::Unreadable));
        };
        accepted.push(OutgoingAttachment::in_memory(
            format!("{key}-{index}"),
            file.filename,
            file.mime_type,
            file.bytes,
        ));
    }
    (accepted, None)
}

/// Total raw bytes of a list.
pub fn total_bytes(list: &[OutgoingAttachment]) -> u64 {
    list.iter().map(|a| a.size_bytes).sum()
}

/// Which of the offered files fit (count and total size)?
pub fn fit_attachments(
    existing: &[OutgoingAttachment],
    offered: Vec<OutgoingAttachment>,
) -> FitResult {
    let mut count = existing.len();
    let mut bytes = total_bytes(existing);
    let mut accepted = Vec::new();
    for file in offered {
        if count + 1 > MAX_OUTGOING_ATTACHMENTS {
            return FitResult {
                accepted,
                rejected: Some(AddRejection::TooMany),
            };
        }
        if bytes + file.size_bytes > MAX_OUTGOING_ATTACHMENT_BYTES {
            return FitResult {
                accepted,
                rejected: Some(AddRejection::TooLarge),
            };
        }
        bytes += file.size_bytes;
        count += 1;
        accepted.push(file);
    }
    FitResult {
        accepted,
        rejected: None,
    }
}

/// Session store: attachments survive switching threads/views, not a
/// restart. One slot per composer (`new`, `reply:<threadKey>`, …).
#[derive(Default)]
pub struct AttachmentSlots {
    by_slot: HashMap<String, Vec<OutgoingAttachment>>,
}

impl AttachmentSlots {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, slot: &str) -> &[OutgoingAttachment] {
        self.by_slot.get(slot).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn set(&mut self, slot: &str, list: Vec<OutgoingAttachment>) {
        self.by_slot.insert(slot.to_owned(), list);
    }

    /// Adds offered files under the caps; returns the rejection reason when
    /// some did not fit.
    pub fn add(&mut self, slot: &str, offered: Vec<OutgoingAttachment>) -> Option<AddRejection> {
        let existing = self.get(slot).to_vec();
        let result = fit_attachments(&existing, offered);
        let mut list = existing;
        list.extend(result.accepted);
        self.set(slot, list);
        result.rejected
    }

    pub fn remove(&mut self, slot: &str, key: &str) {
        if let Some(list) = self.by_slot.get_mut(slot) {
            list.retain(|a| a.key != key);
        }
    }

    pub fn clear(&mut self, slot: &str) {
        self.by_slot.remove(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_are_read_until_one_does_not_fit() {
        let dir = tempfile::tempdir().expect("folder");
        let small = dir.path().join("plan.pdf");
        let large = dir.path().join("film.mov");
        std::fs::write(&small, b"plan").expect("small file");
        std::fs::File::create(&large)
            .and_then(|file| file.set_len(MAX_OUTGOING_ATTACHMENT_BYTES))
            .expect("large file");
        let offer = |existing: &[OutgoingAttachment], paths: &[&PathBuf]| {
            let paths = paths.iter().map(|path| (*path).clone()).collect();
            read_offered(existing, OfferedFiles::Paths(paths), "drop")
        };
        let (files, problem) = offer(&[], &[&small, &large, &small]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].filename, "plan.pdf");
        assert_eq!(problem, Some(AttachProblem::Limit(AddRejection::TooLarge)));
        let full = vec![files[0].clone(); MAX_OUTGOING_ATTACHMENTS];
        assert_eq!(
            offer(&full, &[&small]).1,
            Some(AttachProblem::Limit(AddRejection::TooMany))
        );
        let folder = dir.path().to_path_buf();
        assert_eq!(offer(&[], &[&folder]).1, Some(AttachProblem::Unreadable));
        let picture = OfferedFiles::Picture {
            mime_type: "image/png".into(),
            bytes: vec![1, 2],
        };
        let (files, problem) = read_offered(&[], picture, "paste");
        assert_eq!((files[0].filename.as_str(), problem), ("image.png", None));
    }

    fn file(key: &str, size: u64) -> OutgoingAttachment {
        OutgoingAttachment::file(
            key.to_owned(),
            format!("{key}.pdf"),
            "application/pdf".to_owned(),
            size,
            PathBuf::from(format!("/tmp/{key}.pdf")),
        )
    }

    #[test]
    fn enforces_attachment_limits() {
        assert_eq!(MAX_OUTGOING_ATTACHMENTS, 20);
        assert_eq!(MAX_OUTGOING_ATTACHMENT_BYTES, 18 * 1024 * 1024);
    }

    #[test]
    fn rejects_more_than_twenty_files() {
        let offered: Vec<OutgoingAttachment> =
            (0..25).map(|i| file(&format!("f{i}"), 1024)).collect();
        let result = fit_attachments(&[], offered);
        assert_eq!(result.accepted.len(), MAX_OUTGOING_ATTACHMENTS);
        assert_eq!(result.rejected, Some(AddRejection::TooMany));
    }

    #[test]
    fn rejects_over_eighteen_mib_total() {
        let half = MAX_OUTGOING_ATTACHMENT_BYTES / 2;
        let offered = vec![
            file("a", half),
            file("b", half),
            file("c", 1), // would exceed the cap
        ];
        let result = fit_attachments(&[], offered);
        assert_eq!(result.accepted.len(), 2);
        assert_eq!(result.rejected, Some(AddRejection::TooLarge));
        assert_eq!(total_bytes(&result.accepted), 2 * half);
        // Exactly at the cap is accepted.
        let exact = fit_attachments(&[], vec![file("a", MAX_OUTGOING_ATTACHMENT_BYTES)]);
        assert_eq!(exact.rejected, None);
        assert_eq!(exact.accepted.len(), 1);
    }

    #[test]
    fn existing_attachments_count_toward_the_caps() {
        let existing = vec![file("old", MAX_OUTGOING_ATTACHMENT_BYTES - 1)];
        let result = fit_attachments(&existing, vec![file("new", 2)]);
        assert!(result.accepted.is_empty());
        assert_eq!(result.rejected, Some(AddRejection::TooLarge));
    }

    #[test]
    fn attachments_store_metadata_not_content() {
        // Zero base64 amplification: an 18 MiB file costs a path and a
        // number, not ~24 MiB of base64 JSON in memory.
        assert!(std::mem::size_of::<OutgoingAttachment>() < 256);
        let big = file("big", MAX_OUTGOING_ATTACHMENT_BYTES);
        assert_eq!(big.size_bytes, MAX_OUTGOING_ATTACHMENT_BYTES);
        match &big.source {
            AttachmentSource::File { path } => {
                assert_eq!(path.to_str().unwrap_or(""), "/tmp/big.pdf")
            }
            AttachmentSource::Forward { .. } | AttachmentSource::InMemory { .. } => {
                panic!("expected a file source")
            }
        }
        let mut slots = AttachmentSlots::new();
        let rejected = slots.add(NEW_MESSAGE_SLOT, vec![big]);
        assert_eq!(rejected, None);
        assert_eq!(slots.get(NEW_MESSAGE_SLOT).len(), 1);
        assert_eq!(
            total_bytes(slots.get(NEW_MESSAGE_SLOT)),
            MAX_OUTGOING_ATTACHMENT_BYTES
        );
        slots.remove(NEW_MESSAGE_SLOT, "big");
        assert!(slots.get(NEW_MESSAGE_SLOT).is_empty());
    }

    #[test]
    fn forward_references_carry_no_content() {
        let forward = OutgoingAttachment::forward(
            "fwd-1".to_owned(),
            "bericht.pdf".to_owned(),
            "application/pdf".to_owned(),
            42,
            7,
        );
        assert_eq!(
            forward.source,
            AttachmentSource::Forward { attachment_id: 7 }
        );
    }
}
