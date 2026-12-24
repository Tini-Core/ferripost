//! How far the download of a model is.

use std::sync::{Mutex, PoisonError};

use crate::settings_ui::ModelState;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Download {
    #[default]
    Idle,
    Running,
    Failed,
}

#[derive(Default)]
pub(super) struct ModelDownload(Mutex<Download>);

impl ModelDownload {
    fn set(&self, state: Download) -> Download {
        let mut download = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *download, state)
    }

    /// Whether the caller may download. False while someone else does.
    pub fn start(&self) -> bool {
        self.set(Download::Running) != Download::Running
    }

    pub fn end(&self, worked: bool) {
        self.set(if worked {
            Download::Idle
        } else {
            Download::Failed
        });
    }

    /// What the settings show of a model that is on disk (`cached`) and did
    /// not start (`broken`).
    pub fn state(&self, cached: bool, broken: bool) -> ModelState {
        let download = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match download {
            Download::Running => ModelState::Downloading,
            _ if cached && broken => ModelState::Broken,
            _ if cached => ModelState::Ready,
            Download::Failed => ModelState::DownloadFailed,
            Download::Idle => ModelState::Missing,
        }
    }
}
