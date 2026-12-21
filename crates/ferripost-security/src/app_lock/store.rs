use std::sync::{Arc, Mutex};

use ferripost_core::AppError;

use super::{LockState, lock_ignore_poison};

/// Enrollment anchor: records whether app-lock enrollment ever completed on
/// this device, stored somewhere the lock-state file cannot reach (the OS
/// keychain in production; [`MemoryEnrollmentAnchor`] in tests).
///
/// This distinguishes a first run (no state file, never enrolled) from a
/// deleted enrolled state (no state file, but enrollment was anchored). The
/// latter must fail closed — deleting the lock file must never silently
/// disable App Lock (review finding 21).
pub trait EnrollmentAnchor: Send + Sync {
    /// Whether enrollment was completed and not deliberately cleared.
    fn is_enrolled(&self) -> Result<bool, AppError>;
    /// Record that enrollment completed (after the first enabled state with
    /// a password is durably persisted).
    fn mark_enrolled(&self) -> Result<(), AppError>;
    /// Clear the anchor when the user deliberately disables the lock.
    fn clear_enrolled(&self) -> Result<(), AppError>;
}

/// In-memory [`EnrollmentAnchor`] for tests and ephemeral profiles.
/// Production wiring replaces this with a Keychain-backed flag.
#[derive(Debug, Default)]
pub struct MemoryEnrollmentAnchor {
    enrolled: std::sync::atomic::AtomicBool,
}

impl MemoryEnrollmentAnchor {
    pub fn new() -> Self {
        Self::default()
    }
}

impl EnrollmentAnchor for MemoryEnrollmentAnchor {
    fn is_enrolled(&self) -> Result<bool, AppError> {
        Ok(self.enrolled.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn mark_enrolled(&self) -> Result<(), AppError> {
        self.enrolled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn clear_enrolled(&self) -> Result<(), AppError> {
        self.enrolled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// Persistence for [`LockState`]. Production implementations must durably store
/// this (secret store for the password hash, database/file for the rest) so the
/// lockout survives restarts; tests use [`MemoryLockStateStore`].
pub trait LockStateStore: Send + Sync {
    fn load(&self) -> Result<LockState, AppError>;
    fn save(&self, state: &LockState) -> Result<(), AppError>;
    /// Whether any state has ever been persisted. Distinguishes a first run
    /// (nothing stored) from a deleted enrolled state — the enrollment
    /// anchor alone cannot tell them apart.
    fn is_initialized(&self) -> Result<bool, AppError>;
}

/// In-memory [`LockStateStore`]. Shared via [`Arc`] across manager instances it
/// stands in for a durable backend: state written by one manager is visible to
/// the next, which is exactly what the reinstantiation test relies on.
#[derive(Debug, Default)]
pub struct MemoryLockStateStore {
    state: Mutex<LockState>,
    initialized: std::sync::atomic::AtomicBool,
}

impl MemoryLockStateStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }
}

impl LockStateStore for MemoryLockStateStore {
    fn load(&self) -> Result<LockState, AppError> {
        Ok(lock_ignore_poison(&self.state).clone())
    }

    fn save(&self, state: &LockState) -> Result<(), AppError> {
        *lock_ignore_poison(&self.state) = state.clone();
        self.initialized
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn is_initialized(&self) -> Result<bool, AppError> {
        Ok(self.initialized.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// File-backed [`LockStateStore`]: JSON written with `0o600` permissions
/// atomically via an exclusive same-directory temporary file + rename, so a
/// crash mid-write cannot leave a torn state file. The lockout therefore
/// survives process restarts.
///
/// Hardening (review finding 21): the temporary file is created exclusively
/// (`create_new` — which refuses to follow a preexisting symlink — plus a
/// random suffix) instead of a predictable truncate/create name, the
/// destination is refused when it is a symlink, and the rename is followed by a
/// directory fsync where supported.
pub struct FileLockStateStore {
    path: std::path::PathBuf,
}

impl FileLockStateStore {
    pub fn new(path: std::path::PathBuf) -> Self {
        Self { path }
    }

    /// Fail closed when the state path is a symlink: never read or write
    /// through an attacker-planted link.
    fn refuse_symlink(&self) -> Result<(), AppError> {
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(AppError::PolicyDenied),
            Ok(_) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(AppError::Unavailable),
        }
    }
}

impl std::fmt::Debug for FileLockStateStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileLockStateStore")
            .field("path", &self.path)
            .finish()
    }
}

impl LockStateStore for FileLockStateStore {
    fn load(&self) -> Result<LockState, AppError> {
        self.refuse_symlink()?;
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| AppError::InvalidInput),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LockState::default()),
            Err(_) => Err(AppError::Unavailable),
        }
    }

    fn is_initialized(&self) -> Result<bool, AppError> {
        self.refuse_symlink()?;
        match std::fs::symlink_metadata(&self.path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(AppError::Unavailable),
        }
    }

    fn save(&self, state: &LockState) -> Result<(), AppError> {
        self.refuse_symlink()?;
        let json = serde_json::to_vec(state).map_err(|_| AppError::InvalidInput)?;
        let parent = self.path.parent().ok_or(AppError::InvalidInput)?;
        // Exclusive same-directory temp file with a random suffix:
        // `create_new` fails rather than following a preexisting link, and
        // the random name cannot be predicted or pre-planted.
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random).map_err(|_| AppError::Unavailable)?;
        let tmp = parent.join(format!(
            ".{}.tmp{}",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("lockstate"),
            hex::encode(random)
        ));
        let write_result = (|| -> Result<(), AppError> {
            use std::os::unix::fs::OpenOptionsExt;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true).mode(0o600);
            let mut file = opts.open(&tmp).map_err(|_| AppError::Unavailable)?;
            use std::io::Write;
            file.write_all(&json).map_err(|_| AppError::Unavailable)?;
            file.sync_all().map_err(|_| AppError::Unavailable)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        // Atomic rename within the same directory; a crash before this
        // point leaves the previous state file fully intact.
        if std::fs::rename(&tmp, &self.path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Err(AppError::Unavailable);
        }
        // Durability of the rename itself; best effort where unsupported.
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}
