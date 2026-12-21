#![deny(unsafe_code)]
pub mod aux_tables;
// The only native operations are SQLite extension registration and SQLCipher keying.
#[allow(unsafe_code)]
mod cipher;
mod migrate;
pub mod repos;
pub mod vault;

use rusqlite::{Connection, OpenFlags, Transaction};
use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use thiserror::Error;
use zeroize::Zeroizing;

pub type DbKey = Zeroizing<[u8; 32]>;
pub type Result<T> = std::result::Result<T, DbError>;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("database schema {found} is newer than supported schema {supported}")]
    DatabaseTooNew { found: u32, supported: u32 },
    #[error("migration {0} violated a foreign key")]
    ForeignKey(u32),
    #[error("encrypted backup verification failed")]
    Backup,
    #[error("could not initialize SQLCipher or sqlite-vec (SQLite code {0})")]
    Initialization(i32),
    #[error("WAL mode unavailable")]
    WalUnavailable,
    #[error("database lock poisoned")]
    Poisoned,
    #[error("blocking database task cancelled or panicked")]
    TaskJoin,
    #[error("invalid input: {0}")]
    InvalidInput(&'static str),
    #[error("database file error")]
    Io(#[from] std::io::Error),
    #[error("SQLite operation failed")]
    Sql(#[from] rusqlite::Error),
    #[error("JSON (de)serialization failed")]
    Json(#[from] serde_json::Error),
}

impl From<DbError> for ferripost_core::AppError {
    fn from(_: DbError) -> Self {
        ferripost_core::AppError::Unavailable
    }
}

impl DbError {
    /// Maps a repository error into the `rusqlite::Error` channel `DbHandle`
    /// closures use, so one `map_err` at the boundary produces the service's
    /// error. This is the single canonical conversion — the five copied
    /// `sq`/`dav_sq` helpers in `ferripost-app` are replaced by this (P2 #2).
    pub fn into_rusqlite(self) -> rusqlite::Error {
        match self {
            DbError::Sql(inner) => inner,
            _ => rusqlite::Error::InvalidQuery,
        }
    }
}

impl From<DbError> for rusqlite::Error {
    fn from(error: DbError) -> Self {
        error.into_rusqlite()
    }
}

fn configure(db: &Connection) -> Result<()> {
    db.execute_batch(
        "PRAGMA temp_store=MEMORY;
        PRAGMA synchronous=NORMAL;
        PRAGMA foreign_keys=ON;
        PRAGMA cache_size=-32000;",
    )?;
    Ok(())
}

/// Synthetic fixtures only. Uses the same SQLCipher library and schema as disk.
pub fn open_in_memory() -> Result<Connection> {
    cipher::register_vec()?;
    let mut db = Connection::open_in_memory()?;
    configure(&db)?;
    migrate::run(&mut db, None)?;
    Ok(db)
}

enum DbPool {
    Wal {
        writer: Mutex<Connection>,
        readers: Box<[Mutex<Connection>; 2]>,
        next_reader: AtomicUsize,
        /// Path and key retained so background async stages can open their
        /// own dedicated connection (ferripost-mail's `sync_folder_list` /
        /// `process_op_queue` / `backfill_body` take `&Connection` across
        /// await points, which the pooled `read`/`write` closures cannot
        /// provide).
        path: std::path::PathBuf,
        key: DbKey,
    },
    InMemory(Mutex<Connection>),
}

/// Share one handle per database via `Arc`. Synchronous calls (`read`/`write`)
/// block and belong off the UI/async reactor thread; async callers should use
/// [`Self::read_async`], [`Self::write_async`], [`Self::read_with`], or
/// [`Self::write_with`].
pub struct DbHandle {
    pool: DbPool,
}

impl DbHandle {
    pub fn open(path: &Path, key: DbKey) -> Result<Self> {
        cipher::register_vec()?;
        // Resolve macOS parent aliases such as /var, but never a database symlink.
        let absolute = std::path::absolute(path)?;
        let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput).into());
        };
        let canonical = parent.canonicalize()?.join(name);
        let path = canonical.as_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        drop(file);
        let mut writer = cipher::open(path, &key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        migrate::check_version(&writer)?;
        let mode: String =
            writer.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
        if mode != "wal" {
            return Err(DbError::WalUnavailable);
        }
        configure(&writer)?;
        migrate::run(&mut writer, Some((path, &key)))?;
        let reader = || -> Result<_> {
            let db = cipher::open(path, &key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure(&db)?;
            Ok(Mutex::new(db))
        };
        Ok(Self {
            pool: DbPool::Wal {
                writer: Mutex::new(writer),
                readers: Box::new([reader()?, reader()?]),
                next_reader: AtomicUsize::new(0),
                path: path.to_path_buf(),
                key: Zeroizing::new(*key),
            },
        })
    }

    /// Synthetic fixtures only: an in-memory migrated [`DbHandle`] sharing the
    /// exact same transactional `read`/`write` API as on-disk WAL databases.
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self {
            pool: DbPool::InMemory(Mutex::new(open_in_memory()?)),
        })
    }

    /// Wraps an already-opened in-memory [`Connection`] in a [`DbHandle`]
    /// (for tests and fixtures that seed through `TestDb`).
    pub fn from_connection(conn: Connection) -> Self {
        Self {
            pool: DbPool::InMemory(Mutex::new(conn)),
        }
    }

    /// Opens a dedicated read-write connection to the same database for
    /// background async stages whose work (ferripost-mail's `sync_folder_list`,
    /// `process_op_queue`, `backfill_body`) holds `&Connection` across
    /// network await points — something the pooled `read`/`write` closures
    /// cannot express. The caller owns the connection and must use it from a
    /// single task (it is `Send` but not `Sync`). Fails on in-memory
    /// handles (tests open their own raw connection instead).
    pub fn dedicated_connection(&self) -> Result<Connection> {
        match &self.pool {
            DbPool::Wal { path, key, .. } => {
                let db = cipher::open(path, key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                configure(&db)?;
                Ok(db)
            }
            DbPool::InMemory(_) => Err(DbError::InvalidInput(
                "no dedicated connection for in-memory handle",
            )),
        }
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        match &self.pool {
            DbPool::Wal {
                readers,
                next_reader,
                ..
            } => {
                let i = next_reader.fetch_add(1, Ordering::Relaxed) % readers.len();
                let db = readers[i].lock().map_err(|_| DbError::Poisoned)?;
                Ok(f(&db)?)
            }
            DbPool::InMemory(conn) => {
                let db = conn.lock().map_err(|_| DbError::Poisoned)?;
                Ok(f(&db)?)
            }
        }
    }

    pub fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>) -> Result<T> {
        let mut db = match &self.pool {
            DbPool::Wal { writer, .. } => writer.lock().map_err(|_| DbError::Poisoned)?,
            DbPool::InMemory(conn) => conn.lock().map_err(|_| DbError::Poisoned)?,
        };
        let tx = db.transaction()?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    /// Synchronous read closure returning a custom domain error type (no error
    /// erasure through `rusqlite::Error`).
    pub fn read_err<T, E>(
        &self,
        f: impl FnOnce(&Connection) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E>
    where
        E: From<DbError>,
    {
        match &self.pool {
            DbPool::Wal {
                readers,
                next_reader,
                ..
            } => {
                let i = next_reader.fetch_add(1, Ordering::Relaxed) % readers.len();
                let db = readers[i].lock().map_err(|_| DbError::Poisoned)?;
                f(&db)
            }
            DbPool::InMemory(conn) => {
                let db = conn.lock().map_err(|_| DbError::Poisoned)?;
                f(&db)
            }
        }
    }

    /// Synchronous transactional write closure returning a custom domain error
    /// type (commits on `Ok`, rolls back on `Err`).
    pub fn write_err<T, E>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E>
    where
        E: From<DbError>,
    {
        let mut db = match &self.pool {
            DbPool::Wal { writer, .. } => writer.lock().map_err(|_| DbError::Poisoned)?,
            DbPool::InMemory(conn) => conn.lock().map_err(|_| DbError::Poisoned)?,
        };
        let tx = db.transaction().map_err(DbError::from)?;
        let result = f(&tx)?;
        tx.commit().map_err(DbError::from)?;
        Ok(result)
    }

    /// Canonical async-to-sync SQLite read bridge: runs `f` on Tokio's
    /// blocking pool so async tasks never block reactor threads or spawn
    /// nested runtimes.
    pub async fn read_async<T, F>(self: &Arc<Self>, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let db = Arc::clone(self);
        tokio::task::spawn_blocking(move || db.read(f))
            .await
            .map_err(|_| DbError::TaskJoin)?
    }

    /// Canonical async-to-sync SQLite transactional write bridge.
    pub async fn write_async<T, F>(self: &Arc<Self>, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> rusqlite::Result<T> + Send + 'static,
    {
        let db = Arc::clone(self);
        tokio::task::spawn_blocking(move || db.write(f))
            .await
            .map_err(|_| DbError::TaskJoin)?
    }

    /// Async read bridge preserving a domain error type `E`.
    pub async fn read_with<T, E, F>(self: &Arc<Self>, f: F) -> std::result::Result<T, E>
    where
        T: Send + 'static,
        E: From<DbError> + Send + 'static,
        F: FnOnce(&Connection) -> std::result::Result<T, E> + Send + 'static,
    {
        let db = Arc::clone(self);
        tokio::task::spawn_blocking(move || db.read_err(f))
            .await
            .map_err(|_| DbError::TaskJoin)?
    }

    /// Async transactional write bridge preserving a domain error type `E`.
    pub async fn write_with<T, E, F>(self: &Arc<Self>, f: F) -> std::result::Result<T, E>
    where
        T: Send + 'static,
        E: From<DbError> + Send + 'static,
        F: FnOnce(&Transaction<'_>) -> std::result::Result<T, E> + Send + 'static,
    {
        let db = Arc::clone(self);
        tokio::task::spawn_blocking(move || db.write_err(f))
            .await
            .map_err(|_| DbError::TaskJoin)?
    }
}

#[cfg(test)]
mod tests;
