//! File-backed outgoing attachments.
//!
//! An outgoing attachment is a [`PathBuf`] plus byte-size/MIME metadata (or a
//! forward reference to an attachment of the original message). Content is
//! read from disk at send time by the mail crate — never held as a base64
//! JSON string in the composer. The limits are
//! 20 files / 18 MiB total per outgoing mail.

use std::collections::HashMap;
use std::path::PathBuf;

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
