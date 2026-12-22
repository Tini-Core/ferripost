//! Hands scheduling mails (RFC 6047) to the outbox. The outbox belongs to the
//! mail crate, so the app plugs it in through [`ItipOutbox`].

use ferripost_core::{AppError, Language, UserFacingError};
use rusqlite::{Connection, OptionalExtension};

use super::ItipMethod;
use super::delivery::record_queued_mail;
use super::invite_mail::RenderedMail;
use crate::calendar::ics::IcsError;
use crate::calendar::repo::RepoError;

/// A scheduling mail, ready to send.
#[derive(Debug, Clone)]
pub struct ItipMail {
    pub mail_account_id: i64,
    /// UID of the event the message is about.
    pub uid: String,
    pub to: Vec<String>,
    pub method: ItipMethod,
    pub ics: String,
    pub content: RenderedMail,
}

/// Queues a mail in the open transaction and returns its outbox id, by which
/// the result is reported later.
pub trait ItipOutbox {
    fn queue(&self, tx: &Connection, mail: &ItipMail) -> Result<i64, AppError>;
}

#[derive(Debug, thiserror::Error)]
pub enum SchedulingError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Database(#[from] ferripost_db::DbError),
    #[error(transparent)]
    App(#[from] AppError),
    #[error("{0}")]
    Event(String),
}

impl From<rusqlite::Error> for SchedulingError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Repo(error.into())
    }
}

impl From<IcsError> for SchedulingError {
    fn from(error: IcsError) -> Self {
        Self::Event(error.to_string())
    }
}

impl From<SchedulingError> for AppError {
    fn from(error: SchedulingError) -> Self {
        match error {
            SchedulingError::App(error) => error,
            _ => Self::Unavailable,
        }
    }
}

pub(super) fn refuse<T>(de: &str, en: &str) -> Result<T, SchedulingError> {
    Err(SchedulingError::App(AppError::User(UserFacingError {
        de: de.to_owned(),
        en: en.to_owned(),
    })))
}

/// The language guests are written to: the one of the app.
pub(super) fn mail_language(db: &Connection) -> rusqlite::Result<Language> {
    let language = setting(db, "ui.language")?;
    Ok(match language.as_deref() {
        Some("de") => Language::De,
        _ => Language::En,
    })
}

pub(super) fn setting(db: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

/// Hands the mail to the outbox and notes it as queued for each recipient.
///
/// Delivery is followed per guest for what guests and organizers answer to. A
/// proposal, its refusal and an event sent for information are single mails.
pub fn send_itip_mail(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    mail: &ItipMail,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let outbox_id = outbox.queue(db, mail)?;
    if matches!(
        mail.method,
        ItipMethod::Request | ItipMethod::Cancel | ItipMethod::Reply
    ) {
        record_queued_mail(
            db,
            &mail.uid,
            &mail.to,
            mail.method.as_str(),
            outbox_id,
            now_ms,
        )?;
    }
    Ok(())
}
