//! What SQLite said about the last operation that failed. The closures of
//! [`DbHandle`](crate::DbHandle) return the error types of their callers, and
//! most of those no longer know the cause.

use std::ffi::CStr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::{Connection, ffi};

/// Whoever asks later than this asks about another error.
const RECENT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    code: i32,
    message: String,
}

impl Failure {
    /// The error of the last call on `db`. `None` when SQLite had no part in it.
    fn of(db: &Connection) -> Option<Self> {
        // SAFETY: the connection is alive and exclusively held by the caller.
        let code = unsafe { ffi::sqlite3_extended_errcode(db.handle()) };
        if matches!(code, ffi::SQLITE_OK | ffi::SQLITE_ROW | ffi::SQLITE_DONE) {
            return None;
        }
        // SAFETY: as above. SQLite returns a terminated text that stays valid
        // until the next call on this connection, and it is copied at once.
        let message = unsafe { CStr::from_ptr(ffi::sqlite3_errmsg(db.handle())) };
        Some(Self {
            code,
            message: message.to_string_lossy().into_owned(),
        })
    }

    fn is_disk_full(&self) -> bool {
        self.code & 0xff == ffi::SQLITE_FULL
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SQLite {}: {}", self.code, self.message)
    }
}

#[derive(Default)]
struct Seen {
    last: Option<(Instant, Failure)>,
    disk_full: bool,
}

#[derive(Default)]
pub(crate) struct Failures(Mutex<Seen>);

impl Failures {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call right after the operation, before anything else uses `db`.
    pub(crate) fn note(&self, db: &Connection) {
        let failure = Failure::of(db);
        let mut seen = self.seen();
        seen.disk_full |= failure.as_ref().is_some_and(Failure::is_disk_full);
        seen.last = failure.map(|failure| (Instant::now(), failure));
    }

    /// Something was stored, so there is room again.
    pub(crate) fn stored(&self) {
        self.seen().disk_full = false;
    }

    pub(crate) fn last(&self) -> Option<Failure> {
        let seen = self.seen();
        let (at, failure) = seen.last.as_ref()?;
        (at.elapsed() < RECENT).then(|| failure.clone())
    }

    pub(crate) fn disk_full(&self) -> bool {
        self.seen().disk_full
    }
}
