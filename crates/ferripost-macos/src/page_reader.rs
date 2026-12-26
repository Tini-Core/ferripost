//! Recognises the text on scanned pages of a PDF file, with the text
//! recognition that is part of macOS. Nothing leaves this computer.
//!
//! The file may come from a stranger, so call this only in a process of its
//! own: [`PageReader::new`] first, then [`crate::sandbox::shut_off`], and only
//! then [`PageReader::open`].

use ferripost_core::AppError;

#[cfg(not(target_os = "macos"))]
mod system {
    pub(super) enum Pages {}

    pub(super) fn load_models() -> bool {
        false
    }

    pub(super) fn open(_content: &[u8]) -> Option<Pages> {
        None
    }

    pub(super) fn read(pages: &Pages, _page: usize) -> Option<String> {
        match *pages {}
    }
}

#[cfg(target_os = "macos")]
#[path = "page_reader/vision.rs"]
mod system;

/// The text recognition with its models in memory.
pub struct PageReader(());

/// An open PDF file.
pub struct Pages(system::Pages);

impl PageReader {
    /// Loads the models, which takes a moment. Fails anywhere but on macOS.
    pub fn new() -> Result<Self, AppError> {
        system::load_models()
            .then_some(Self(()))
            .ok_or(AppError::Unavailable)
    }

    /// `None` when the file is broken or needs a password.
    pub fn open(&self, content: &[u8]) -> Option<Pages> {
        system::open(content).map(Pages)
    }
}

impl Pages {
    /// The text on one page, counted from 0, line by line. `None` when there
    /// is no such page or no text on it.
    pub fn read(&self, page: usize) -> Option<String> {
        system::read(&self.0, page).filter(|text| !text.is_empty())
    }
}
