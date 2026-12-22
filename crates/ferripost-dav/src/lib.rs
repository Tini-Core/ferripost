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
pub mod contacts_sync;
pub mod dav;
pub mod itip;
pub mod vtodo;

pub use ferripost_core::CalendarService;
use ferripost_core::{AppError, CalendarId, EventId, ServiceFuture};

use std::sync::Arc;

use ferripost_db::DbHandle;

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
