//! Reads the files of mails for the search, one after the other and only when
//! the computer has time. Everything runs on this computer.
//!
//! The database holds the queue. Mail that has just arrived is read from
//! memory. For everything else, such as mail from before this feature, the
//! mail is fetched again on a connection of its own.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferripost_core::{AppError, AppEvent};
use ferripost_db::repos::{self, QueuedMail, ReadableFile};
use ferripost_mail::imap::ImapSession;
use ferripost_mail::mime::RichMimeParser;
use ferripost_search::MAX_TEXT_CHARS;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::super::file_reader::FileReader;
use super::super::intake;
use super::super::services::LiveAppServices;

/// Showing and fetching mail come first after the start.
const FIRST_RUN: Duration = Duration::from_secs(45);
const FIRST_PAUSE: Duration = Duration::from_secs(60);
/// Without a connection the loop tries again, less and less often.
const LAST_PAUSE: Duration = Duration::from_secs(3_600);
/// Mail that waits in memory. What does not fit is fetched again later.
const MAX_WAITING_BYTES: usize = 32 * 1024 * 1024;
/// Larger mail is not fetched a second time only to search in it.
const MAX_FETCH_BYTES: i64 = 32 * 1024 * 1024;
/// After so many mails that could not be fetched, an account rests for a while.
const MAX_FAILURES: u8 = 3;
/// So often the views learn how far a long run is.
const MAILS_PER_NOTICE: usize = 12;

/// Mail that has just arrived, and the process that reads files.
#[derive(Default)]
pub(crate) struct AttachmentTexts {
    pub(crate) reader: FileReader,
    arrived: Mutex<VecDeque<(i64, Vec<u8>)>>,
    wake: Notify,
}

impl AttachmentTexts {
    /// Hands over a mail that was just stored, already decrypted, so that it
    /// need not be fetched again for its files.
    pub(crate) fn offer(&self, services: &LiveAppServices, message_id: i64, source: Vec<u8>) {
        let queued = services
            .db()
            .read_err(|conn| repos::is_queued(conn, message_id));
        if !queued.unwrap_or(false) {
            return;
        }
        let mut arrived = self.arrived.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting: usize = arrived.iter().map(|(_, source)| source.len()).sum();
        if waiting + source.len() <= MAX_WAITING_BYTES {
            arrived.push_back((message_id, source));
        }
        self.wake.notify_one();
    }

    fn take_arrived(&self) -> Option<(i64, Vec<u8>)> {
        self.arrived
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}

/// How many mails have files that are still to be read.
pub(crate) fn waiting(services: &LiveAppServices) -> i64 {
    services
        .db()
        .read_err(repos::count_queued_mail)
        .unwrap_or_default()
}

/// The connections of one run and the accounts that do not answer.
#[derive(Default)]
struct Connections {
    open: HashMap<i64, Arc<dyn ImapSession>>,
    failures: HashMap<i64, u8>,
}

impl Connections {
    fn resting(&self) -> Vec<i64> {
        self.failures
            .iter()
            .filter(|(_, failures)| **failures >= MAX_FAILURES)
            .map(|(account, _)| *account)
            .collect()
    }

    async fn connect(
        &mut self,
        services: &LiveAppServices,
        account_id: i64,
        cancel: &CancellationToken,
    ) -> Result<Arc<dyn ImapSession>, AppError> {
        if let Some(session) = self.open.get(&account_id) {
            return Ok(Arc::clone(session));
        }
        if services.mail_sync.sign_in_needed(account_id) {
            return Err(AppError::Unavailable);
        }
        let account = services
            .db()
            .read_err::<_, ferripost_db::DbError>(|conn| repos::get_account(conn, account_id))?
            .ok_or(AppError::Unavailable)?;
        let session = services
            .mail_sessions()
            .connect(services, &account, cancel)
            .await?;
        self.open.insert(account_id, Arc::clone(&session));
        Ok(session)
    }

    /// Fetches a mail, already decrypted. `None` when that did not work now.
    async fn fetch(
        &mut self,
        services: &Arc<LiveAppServices>,
        mail: &QueuedMail,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, AppError> {
        let account = mail.account_id;
        let Ok(session) = self.connect(services, account, cancel).await else {
            // Says nothing about this mail.
            self.failures.insert(account, MAX_FAILURES);
            return Ok(None);
        };
        let id = mail.message_id;
        let fetched = async {
            let raw = intake::fetch_raw_mail_on(services, session.as_ref(), id, cancel).await?;
            let services = Arc::clone(services);
            blocking(move || intake::decrypted(&services, &raw)).await
        };
        match fetched.await {
            Ok(source) => {
                self.failures.remove(&account);
                Ok(Some(source))
            }
            Err(_) if cancel.is_cancelled() => Ok(None),
            Err(_) => {
                self.open.remove(&account);
                *self.failures.entry(account).or_default() += 1;
                services.db().write_err::<_, ferripost_db::DbError>(|tx| {
                    repos::record_attachment_attempt(tx, id)
                })?;
                Ok(None)
            }
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| AppError::Unavailable)
}

/// Reads the files of one mail and stores their text.
async fn read_files(
    services: &LiveAppServices,
    message_id: i64,
    files: Vec<ReadableFile>,
    source: Vec<u8>,
) -> Result<(), AppError> {
    let contents = blocking(move || {
        let parser = RichMimeParser::new();
        files
            .into_iter()
            .filter_map(|file| {
                let name = file.filename.as_deref();
                let content = parser.extract_attachment(&source, &file.part_id, name)?;
                Some((file, content))
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let mut texts = Vec::new();
    let mut left = MAX_TEXT_CHARS;
    for (file, content) in contents {
        if left == 0 {
            break;
        }
        let reader = &services.attachment_texts.reader;
        if let Some(text) = reader.read(file.kind, &content).await? {
            let text: String = text.chars().take(left).collect();
            left -= text.chars().count();
            texts.push((file.id, text));
        }
    }
    store(services, message_id, &texts)
}

fn store(
    services: &LiveAppServices,
    message_id: i64,
    texts: &[(i64, String)],
) -> Result<(), AppError> {
    Ok(services
        .db()
        .write_refetchable::<_, ferripost_db::DbError>(|tx| {
            repos::store_attachment_texts(tx, message_id, texts)
        })?)
}

/// Reads the files of all waiting mails, new ones first. Returns whether an
/// account did not answer, so that some of its mail still waits.
pub(crate) async fn read_waiting(
    services: &Arc<LiveAppServices>,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let mut connections = Connections::default();
    let mut before = i64::MAX;
    let mut mails = 0;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = services.index_pace.wait_for_pause() => {}
        }
        let arrived = services.attachment_texts.take_arrived();
        let next = match &arrived {
            Some(_) => None,
            None => services.db().read_err::<_, ferripost_db::DbError>(|conn| {
                repos::next_queued_mail(conn, before, &connections.resting())
            })?,
        };
        let id = match (&arrived, &next) {
            (Some((id, _)), _) => *id,
            (None, Some(mail)) => {
                before = mail.message_id;
                mail.message_id
            }
            (None, None) => break,
        };
        let started = Instant::now();
        let work = ferripost_core::work("search.files");
        let files = services
            .db()
            .read_err::<_, ferripost_db::DbError>(|conn| repos::readable_files(conn, id))?;
        let source = match (arrived, next) {
            (Some((_, source)), _) => Some(source),
            (None, Some(mail)) if !files.is_empty() && mail.size <= MAX_FETCH_BYTES => {
                match connections.fetch(services, &mail, cancel).await? {
                    Some(source) => Some(source),
                    // It keeps its place in the queue.
                    None => continue,
                }
            }
            _ => None,
        };
        match source {
            Some(source) => read_files(services, id, files, source).await?,
            None => store(services, id, &[])?,
        }
        drop(work);
        mails += 1;
        if mails % MAILS_PER_NOTICE == 0 {
            services.events().publish(AppEvent::SearchIndexChanged);
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = services.index_pace.rest(started.elapsed()) => {}
        }
    }
    if mails > 0 {
        services.events().publish(AppEvent::SearchIndexChanged);
    }
    Ok(!connections.failures.is_empty())
}

pub(crate) async fn run_attachment_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut pause = FIRST_PAUSE;
    tokio::select! {
        _ = cancel.cancelled() => return,
        _ = tokio::time::sleep(FIRST_RUN) => {}
    }
    loop {
        let result = read_waiting(&services, &cancel).await;
        if let Err(error) = &result {
            eprintln!("ferripost attachment texts: {error:?}");
        }
        pause = match result {
            Ok(false) => FIRST_PAUSE,
            _ => (pause * 2).min(LAST_PAUSE),
        };
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(pause) => {}
            _ = services.attachment_texts.wake.notified() => {}
        }
    }
}

#[cfg(test)]
#[path = "attachment_texts_tests.rs"]
mod tests;
