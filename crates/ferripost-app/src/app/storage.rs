//! Opens the database, keeps the daily safety copy and tells the user when
//! the storage was damaged.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{
    AppError, AppEvent, ErrorRecordInput, ErrorSource, Language, UserFacingError,
};
use ferripost_db::{DbError, DbHandle, DbKey, Restored};
use gpui::Context;
use tokio_util::sync::CancellationToken;

use super::services::LiveAppServices;
use crate::chrome::{Toast, ToastKind};
use crate::shell::Shell;

/// Starting the app comes first.
const FIRST_COPY_DELAY: Duration = Duration::from_secs(120);
const COPY_CHECK_INTERVAL: Duration = Duration::from_secs(3_600);
const COPY_AGE: Duration = Duration::from_secs(20 * 3_600);
const STORAGE_TOAST: u64 = 4;

/// What the user has to know about the storage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StorageNotice {
    /// A check found damage. The next start repairs it.
    Damaged,
    /// This start put a safety copy in place.
    Restored(SystemTime),
}

/// Both languages, because the chosen one is in the storage that can't be read.
fn start_error(reason: StringKey, database: &Path) -> AppError {
    let text = |language| {
        let kept = t(language, StringKey::StartFailedKept)
            .replace("{path}", &database.display().to_string());
        format!("{}\n{kept}", t(language, reason))
    };
    AppError::User(UserFacingError {
        de: text(Language::De),
        en: text(Language::En),
    })
}

pub(super) fn key_error(database: &Path) -> AppError {
    start_error(StringKey::StartFailedKey, database)
}

pub(super) fn open(
    database: &Path,
    key: DbKey,
) -> Result<(DbHandle, Option<StorageNotice>), AppError> {
    match DbHandle::open_or_restore(database, key) {
        Ok((db, restored)) => {
            let notice = restored.map(|Restored { copied_at, damaged }| {
                eprintln!(
                    "ferripost: database restored from a copy, damaged file kept: {}",
                    damaged.is_some()
                );
                StorageNotice::Restored(copied_at)
            });
            Ok((db, notice))
        }
        Err(error) => {
            eprintln!("ferripost: could not open the database: {error}");
            let reason = match error {
                DbError::DatabaseTooNew { .. } => StringKey::StartFailedNewer,
                error if error.is_damage() => StringKey::StartFailedDamaged,
                _ => StringKey::StartFailedOther,
            };
            Err(start_error(reason, database))
        }
    }
}

/// Makes one copy, away from the UI and the async threads.
async fn copy(services: &Arc<LiveAppServices>, renew: bool) {
    let db = Arc::clone(services.db());
    let saved = tokio::task::spawn_blocking(move || {
        if renew {
            db.renew_safety_copies()
        } else {
            db.save_safety_copy()
        }
    })
    .await
    .unwrap_or(Err(DbError::TaskJoin));
    let Err(error) = saved else { return };
    services.record_error(ErrorRecordInput {
        source: ErrorSource::Process,
        r#where: "safety copy",
        name: "SafetyCopy",
        message: &error.to_string(),
        stack: None,
        component_stack: None,
    });
    if error.is_damage() {
        services.set_storage_notice(StorageNotice::Damaged);
        services.events().publish(AppEvent::StorageDamaged);
    }
}

/// Makes a copy whenever the last one is a day old.
pub(super) async fn run_safety_copies(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    keep_copies(services, cancel, FIRST_COPY_DELAY).await;
}

async fn keep_copies(
    services: Arc<LiveAppServices>,
    cancel: CancellationToken,
    mut wait: Duration,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        wait = COPY_CHECK_INTERVAL;
        // A copy from the future means that the clock was wrong.
        let recent = services
            .db()
            .safety_copy_time()
            .is_some_and(|time| time.elapsed().is_ok_and(|age| age < COPY_AGE));
        if !recent {
            copy(&services, false).await;
        }
    }
}

/// Takes a removed account out of the copies too.
pub(super) fn renew_copies(services: &Arc<LiveAppServices>) {
    if let Some(tokio) = services.tokio() {
        let services = Arc::clone(services);
        tokio.spawn(async move { copy(&services, true).await });
    }
}

impl Shell {
    /// Stays until the user closes it.
    pub(crate) fn show_storage_notice(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = self.services.take_storage_notice() else {
            return;
        };
        let language = self.state.read(cx).language;
        let text = match notice {
            StorageNotice::Damaged => t(language, StringKey::StorageDamaged).to_owned(),
            StorageNotice::Restored(time) => {
                let time = chrono::DateTime::<chrono::Local>::from(time);
                let format = language.pick("%d.%m.%Y, %H:%M", "%Y-%m-%d %H:%M");
                t(language, StringKey::StorageRestored)
                    .replace("{date}", &time.format(format).to_string())
            }
        };
        let now = chrono::Local::now().timestamp_millis();
        let mut toast = Toast::info(STORAGE_TOAST, text, now);
        toast.kind = ToastKind::Error;
        toast.dismiss = true;
        self.toasts.push(toast, now);
        cx.notify();
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
