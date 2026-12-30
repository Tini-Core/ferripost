//! Shows attached files without saving them first.
//!
//! The preview of the system needs a file on the disk. Mail is stored
//! encrypted, so such a file only lies in a private temporary folder while it
//! is needed: until shortly after the preview is closed, and never longer than
//! until the app locks, loses its window or quits. What a crash leaves behind
//! is removed at the next start.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{AppError, PreviewFormat};
use ferripost_macos::quick_look::{PreviewPanel, QuickLook};
use ferripost_mail::mime::sanitize_filename;
use gpui::Context;

use super::intake;
use crate::shell::{Shell, ShellView};

/// A closed preview is removed after one to two of these. "Open with" closes
/// it as well, and the other program needs a moment to read the file.
const CHECK_INTERVAL: Duration = Duration::from_secs(30);

fn base_folder() -> PathBuf {
    std::env::temp_dir().join("ferripost-previews")
}

/// Removes what a crash left behind. Call this before the first preview.
pub fn remove_leftovers() {
    let folders = std::fs::read_dir(base_folder()).into_iter().flatten();
    for folder in folders.flatten() {
        remove_folder(&folder.path());
    }
}

/// A folder that is still there is removed at the next start.
fn remove_folder(folder: &Path) {
    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::remove_dir_all(folder);
}

/// Writes the file into a folder of its own, so that it keeps its name.
///
/// Both are read-only. Another program that opens the file then asks where to
/// save changes, instead of losing them when the file is removed.
fn write_file(folder: &Path, name: &str, content: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let path = folder.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&path)?
        .write_all(content)?;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500))?;
    Ok(path)
}

/// The preview and its files. Dropping it, as the lock does, removes both.
pub(crate) struct Previews {
    panel: Rc<dyn PreviewPanel>,
    /// One for each file that is still on the disk.
    folders: Vec<PathBuf>,
    /// Fetches the file that the user clicked last.
    loading: Option<gpui::Task<()>>,
}

impl Default for Previews {
    fn default() -> Self {
        Self::with_panel(Rc::new(QuickLook))
    }
}

impl Previews {
    pub(crate) fn with_panel(panel: Rc<dyn PreviewPanel>) -> Self {
        Self {
            panel,
            folders: Vec::new(),
            loading: None,
        }
    }

    fn show(&mut self, name: &str, content: &[u8]) -> Result<PathBuf, AppError> {
        let folder = base_folder().join(uuid::Uuid::new_v4().to_string());
        self.folders.push(folder.clone());
        let shown = write_file(&folder, name, content)
            .map_err(|_| AppError::Unavailable)
            .and_then(|file| self.panel.show(&file).map(|()| file));
        if shown.is_err() {
            self.remove(&folder);
        }
        shown
    }

    fn remove(&mut self, folder: &Path) {
        remove_folder(folder);
        self.folders.retain(|known| known != folder);
    }

    pub(crate) fn close(&mut self) {
        self.loading = None;
        self.panel.close();
        for folder in self.folders.drain(..) {
            remove_folder(&folder);
        }
    }
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.close();
    }
}

impl Shell {
    /// Shows an attachment, or asks where to save it if there is no safe
    /// preview for such a file.
    pub(crate) fn preview_attachment(&mut self, message: usize, id: i64, cx: &mut Context<Self>) {
        type Stored = (i64, Option<String>, Option<String>);
        let stored = self.services.db().read(|conn| {
            Ok(conn.query_row(
                "SELECT message_id, filename, mime_type FROM attachments WHERE id = ?1",
                [id],
                |row| -> rusqlite::Result<Stored> { Ok((row.get(0)?, row.get(1)?, row.get(2)?)) },
            )?)
        });
        let Ok((message_id, name, mime_type)) = stored else {
            self.read_failed(cx);
            return;
        };
        let name = sanitize_filename(name.as_deref(), "attachment");
        let Some(format) = PreviewFormat::of(mime_type.as_deref(), Some(&name)) else {
            self.save_attachment(message, id, cx);
            return;
        };
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let services = Arc::clone(&self.services);
        let content = runtime.spawn(async move { intake::load_attachment(&services, id).await });
        self.show_opening(Some(id), cx);
        self.previews.loading = Some(cx.spawn(async move |shell, cx| {
            let content = content.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.show_opening(None, cx);
                // The user went on to something else in the meantime.
                let open = shell.view(cx) == ShellView::Inbox
                    && shell
                        .email_sheet
                        .read(cx)
                        .message_ids(cx)
                        .contains(&message_id);
                if !open {
                    return;
                }
                let shown = match content {
                    Ok(Ok((_, content))) if !format.fits(&content) => {
                        shell.save_attachment(message, id, cx);
                        return;
                    }
                    Ok(Ok((_, content))) => shell.previews.show(&format.name(&name), &content),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(AppError::Unavailable),
                };
                match shown {
                    Ok(file) => shell.remove_when_closed(file, cx),
                    Err(error) => {
                        shell.services.report("attachment preview", &error);
                        let lang = shell.state.read(cx).language;
                        let text = fmt(
                            lang,
                            StringKey::MailAttachmentOpenFailed,
                            &[("filename", &name)],
                        );
                        let now = chrono::Local::now().timestamp_millis();
                        shell.push_info_toast(text, now, cx);
                    }
                }
            });
        }));
    }

    fn show_opening(&self, id: Option<i64>, cx: &mut Context<Self>) {
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_opening_attachment(id, cx));
    }

    /// Removes the file once the user has not seen it for a while.
    fn remove_when_closed(&self, file: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            let mut closed = false;
            loop {
                cx.background_executor().timer(CHECK_INTERVAL).await;
                let done = shell.update(cx, |shell, _| {
                    let was_closed = closed;
                    closed = !shell.previews.panel.shows(&file);
                    let done = closed && was_closed;
                    if let Some(folder) = file.parent().filter(|_| done) {
                        shell.previews.remove(folder);
                    }
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
#[path = "previews_tests.rs"]
mod tests;
