#![forbid(unsafe_code)]

//! Ferripost DAV: hardened WebDAV, CalDAV/Calendar/iTIP, CardDAV contacts and
//! Tasks VTODO bidirectional sync.
//!
//! Security properties:
//! - XXE-immune XML via `roxmltree` (rejects `<!DOCTYPE`/`<!ENTITY`) with
//!   parser-level node limits + depth/node guards
//! - Manual redirect loop: HTTPS→HTTP downgrade rejected, credentials bound
//!   to one configured `ApprovedOrigin`, sensitive headers stripped on every
//!   hop, private bodies never replayed cross-origin
//! - PSL-based `is_related_host` (multi-label public suffixes like
//!   `.github.io`, `.s3.amazonaws.com` never treat unrelated tenants as related)
//! - Resource hrefs stored as validated path segments — `//host/x` authority
//!   changes and scheme injections are rejected, never joined
//! - vCard `PHOTO`/`LOGO`/`SOUND`/`KEY` dropped before storing (never decoded/fetched)
//! - iTIP auto-apply requires `sender_domain_verified == true` (aligned DMARC/DKIM)
//!   or an explicit user-confirmation token at the public mutation boundary
//! - SHA-256 `fields_hash` for VTODO reconciliation (upgrading SHA-1)
//! - Stored DAV passwords zeroized, `Debug` redacts credentials, Basic auth
//!   attached as a `set_sensitive(true)` header value
//! - Sync deletions and token advances only on proven completeness (`SyncBatch`)

pub mod calendar;
pub mod contacts;
pub mod dav;
pub mod itip;
pub mod vtodo;

pub use ferripost_core::CalendarService;
use ferripost_core::{
    AccountId, AppError, CalendarId, EmailAddress, EventId, ServiceFuture, TaskId,
};

use std::sync::Arc;

use ferripost_db::DbHandle;
use rusqlite::OptionalExtension;

pub struct DavObject {
    pub href: String,
    pub etag: String,
    pub payload: Vec<u8>,
}

pub trait DavClient: Send + Sync {
    fn fetch(&self, calendar: CalendarId, href: String) -> ServiceFuture<'_, DavObject>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Attendance {
    Accepted,
    Tentative,
    Declined,
}

pub trait InvitationService: Send + Sync {
    fn reply(&self, event: EventId, attendance: Attendance) -> ServiceFuture<'_, ()>;
}

pub trait ContactsService: Send + Sync {
    fn suggest(&self, account: AccountId, prefix: String) -> ServiceFuture<'_, Vec<EmailAddress>>;
}

pub trait TaskCalDavSync: Send + Sync {
    fn sync(&self, calendar: CalendarId, task: TaskId) -> ServiceFuture<'_, ()>;
}

// ---------------------------------------------------------------------------
// Concrete DbHandle-backed service implementations (P1 #12, P2 #6).
//
// All concrete DAV services share the canonical `Arc<ferripost_db::DbHandle>`
// async-to-sync bridge (`read_with` / `write_with`) rather than wrapping a
// separate connection mutex. Every public trait surface below is exercised
// against the real 56-migration schema in `tests/services.rs`.
// ---------------------------------------------------------------------------

struct ServiceErr(AppError);

impl From<ferripost_db::DbError> for ServiceErr {
    fn from(_: ferripost_db::DbError) -> Self {
        Self(AppError::Unavailable)
    }
}

impl From<rusqlite::Error> for ServiceErr {
    fn from(_: rusqlite::Error) -> Self {
        Self(AppError::Unavailable)
    }
}

impl From<AppError> for ServiceErr {
    fn from(e: AppError) -> Self {
        Self(e)
    }
}

/// Concrete [`CalendarService`] backed by the real `cal_instances` schema.
pub struct DbCalendarService {
    db: Arc<DbHandle>,
}

impl DbCalendarService {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }
}

impl CalendarService for DbCalendarService {
    fn events(&self, calendar: CalendarId) -> ServiceFuture<'_, Vec<EventId>> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            db.read_with::<_, ServiceErr, _>(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT DISTINCT object_id FROM cal_instances WHERE calendar_id = ?1 ORDER BY object_id",
                )?;
                let ids: Vec<i64> = stmt
                    .query_map([calendar.0.get()], |r| r.get(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                ids.into_iter()
                    .map(|id| EventId::try_from(id).map_err(|_| ServiceErr(AppError::Unavailable)))
                    .collect()
            })
            .await
            .map_err(|e| e.0)
        })
    }
}

/// Concrete [`ContactsService`] backed by the real CardDAV schema. Suggestions
/// come only from enabled address books of enabled accounts.
pub struct DbContactsService {
    db: Arc<DbHandle>,
}

impl DbContactsService {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }
}

impl ContactsService for DbContactsService {
    fn suggest(&self, account: AccountId, prefix: String) -> ServiceFuture<'_, Vec<EmailAddress>> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            db.read_with::<_, ServiceErr, _>(move |conn| {
                let emails = contacts::suggest_contacts(conn, account.0.get(), &prefix, 20)
                    .map_err(|_| ServiceErr(AppError::Unavailable))?;
                Ok(emails
                    .iter()
                    .filter_map(|e| EmailAddress::parse(e).ok())
                    .collect::<Vec<_>>())
            })
            .await
            .map_err(|e| e.0)
        })
    }
}

/// Concrete [`InvitationService`] backed by the real schema. Records the
/// user's attendance as a pending answer on the matching invitation row.
pub struct DbInvitationService {
    db: Arc<DbHandle>,
}

impl DbInvitationService {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }
}

impl InvitationService for DbInvitationService {
    fn reply(&self, event: EventId, attendance: Attendance) -> ServiceFuture<'_, ()> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            db.write_with::<_, ServiceErr, _>(move |tx| {
                let partstat = match attendance {
                    Attendance::Accepted => itip::Partstat::Accepted,
                    Attendance::Tentative => itip::Partstat::Tentative,
                    Attendance::Declined => itip::Partstat::Declined,
                };
                // Find the invitation linked to this calendar object.
                let invitation_id: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM invitations WHERE cal_object_id = ?1 ORDER BY id DESC LIMIT 1",
                        [event.0.get()],
                        |r| r.get(0),
                    )
                    .optional()?;
                let Some(invitation_id) = invitation_id else {
                    return Err(ServiceErr(AppError::InvalidInput));
                };
                let now = calendar::repo::now_ms();
                itip::answers::record_pending_answer(tx, invitation_id, partstat, None, now)
                    .map_err(|_| ServiceErr(AppError::Unavailable))?;
                Ok(())
            })
            .await
            .map_err(|e| e.0)
        })
    }
}

/// Concrete [`TaskCalDavSync`] backed by the real schema. Runs the VTODO
/// reconciler for the calendar.
pub struct DbTaskCalDavSync {
    db: Arc<DbHandle>,
}

impl DbTaskCalDavSync {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }
}

impl TaskCalDavSync for DbTaskCalDavSync {
    fn sync(&self, calendar: CalendarId, _task: TaskId) -> ServiceFuture<'_, ()> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            db.write_with::<_, ServiceErr, _>(move |tx| {
                let cal = calendar::repo::get_calendar(tx, calendar.0.get())
                    .map_err(|_| ServiceErr(AppError::Unavailable))?
                    .ok_or(ServiceErr(AppError::InvalidInput))?;
                let now = calendar::repo::now_ms();
                vtodo::reconcile_tasks(tx, &cal, now)
                    .map_err(|_| ServiceErr(AppError::Unavailable))?;
                Ok(())
            })
            .await
            .map_err(|e| e.0)
        })
    }
}

/// Concrete [`DavClient`] backed by the real schema plus a hardened HTTP
/// transport. Fetches a single DAV object by href from its calendar.
pub struct DbDavClient {
    db: Arc<DbHandle>,
    http: Arc<dav::DavHttpClient>,
}

impl DbDavClient {
    pub fn new(db: Arc<DbHandle>, http: Arc<dav::DavHttpClient>) -> Self {
        Self { db, http }
    }
}

impl DavClient for DbDavClient {
    fn fetch(&self, calendar: CalendarId, href: String) -> ServiceFuture<'_, DavObject> {
        let db = Arc::clone(&self.db);
        let http = Arc::clone(&self.http);
        Box::pin(async move {
            let cal_url = db
                .read_with::<_, ServiceErr, _>(move |conn| {
                    Ok(conn.query_row(
                        "SELECT url FROM calendars WHERE id = ?1",
                        [calendar.0.get()],
                        |r| r.get::<_, String>(0),
                    )?)
                })
                .await
                .map_err(|e| e.0)?;
            let base = url::Url::parse(&cal_url).map_err(|_| AppError::InvalidInput)?;
            let obj_url = dav::url::href_to_url(&href, &base).ok_or(AppError::InvalidInput)?;
            let (text, etag, _status) = http
                .get(&obj_url)
                .await
                .map_err(|_| AppError::Unavailable)?;
            Ok(DavObject {
                href,
                etag: etag.unwrap_or_default(),
                payload: text.into_bytes(),
            })
        })
    }
}
