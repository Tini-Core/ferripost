//! The composition root: data directories, the vault, the database key, the
//! app-lock manager and the booted [`AppRuntime`] that `main` shares with
//! the GPUI shell.
//!
//! Profile isolation:
//! the dev profile uses `ferripost`, a release build uses `ferripost-prod` — or the
//! Company Edition's own `…-prod` name from `ORG_CONFIG` — so the two never
//! share a database. Directories are created `0o700`; the database key is a
//! 32-byte `Zeroizing<[u8; 32]>` held in the vault (Keychain on disk,
//! `MemoryVault` in tests) and every vault failure is fail-closed — there is
//! NO plaintext-database fallback.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferripost_core::{AppError, EventBus, ORG_CONFIG, Pool, record_pool};
use ferripost_db::vault::SecretVault;
#[cfg(target_os = "macos")]
use ferripost_db::vault::{KeychainVault, OneEntryVault};
use ferripost_security::{
    AppLockManager, EnrollmentAnchor, FileLockStateStore, LockState, LockStateStore,
    MemoryLockStateStore, SystemClock, UnavailableBiometricAuth,
};
use zeroize::Zeroizing;

use super::background;
use super::services::{LiveAppServices, load_or_create_db_key};
use super::startup::{BackgroundStage, StartupBackgroundScheduler};
use super::storage;

/// A [`SensitiveResourceGuard`](ferripost_security::SensitiveResourceGuard) that
/// publishes `AppEvent::LockChanged` on the event bus for every lock/unlock
/// transition. The window's GPUI listener reacts by unmounting the
/// `Shell` inside `AppLockGate` — so sleep, screen-lock, idle timer and the
/// menu `LockNow` all truly hide the workspace, not just flip the manager.
struct EventBusLockGuard {
    events: Arc<ferripost_core::EventBus>,
}

impl ferripost_security::SensitiveResourceGuard for EventBusLockGuard {
    fn on_lock(&self) {
        self.events
            .publish(ferripost_core::AppEvent::LockChanged(true));
    }

    fn on_unlock(&self) {
        self.events
            .publish(ferripost_core::AppEvent::LockChanged(false));
    }
}

/// The bounded fallback wait for the shell's inbox signal.
pub const STARTUP_FALLBACK: Duration = Duration::from_millis(1_500);

/// The vault label of the 32-byte SQLCipher database key.
pub const DB_KEY_LABEL: &str = "ferripost-db-key";

/// The vault label of the app-lock enrollment anchor.
pub const ENROLLMENT_LABEL: &str = "ferripost-app-lock-enrolled";

/// The isolated data directories of one profile.
#[derive(Clone, Debug)]
pub struct AppDataDirs {
    root: PathBuf,
    database: PathBuf,
    lock_state: PathBuf,
}

impl AppDataDirs {
    /// Explicit directories (tests and embedding).
    pub fn at(root: PathBuf) -> Self {
        Self {
            database: root.join("ferripost.sqlite"),
            lock_state: root.join("app-lock.json"),
            root,
        }
    }

    /// Development uses `ferripost`. Packaged builds use `ferripost-prod` or the
    /// organization's own profile.
    pub fn for_profile(dev: bool) -> Result<Self, AppError> {
        let home = std::env::var("HOME").map_err(|_| AppError::Unavailable)?;
        let name = if dev {
            "ferripost".to_owned()
        } else {
            packaged_app_name()
        };
        Ok(Self::at(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(name),
        ))
    }

    /// Creates the root directory with `0o700` permissions (idempotent).
    pub fn ensure(&self) -> Result<(), AppError> {
        std::fs::create_dir_all(&self.root).map_err(|_| AppError::Unavailable)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| AppError::Unavailable)?;
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the measurements of the app are stored.
    pub fn diagnostics(&self) -> PathBuf {
        self.root.join("diagnostics")
    }

    pub fn database(&self) -> &Path {
        &self.database
    }

    pub fn lock_state(&self) -> &Path {
        &self.lock_state
    }
}

/// The packaged app name: `ferripost-prod` upstream; a Company Edition gets
/// `${executableName ?? slugify(productName ?? appId)}-prod` so it installs
/// next to the upstream build without sharing the database.
fn packaged_app_name() -> String {
    let org = &*ORG_CONFIG;
    if org.product_name.is_none() && org.app_id.is_none() && org.executable_name.is_none() {
        return "ferripost-prod".to_owned();
    }
    let base = org
        .executable_name
        .clone()
        .or_else(|| org.product_name.as_deref().map(slugify))
        .or_else(|| org.app_id.as_deref().map(slugify))
        .unwrap_or_else(|| "app".to_owned());
    format!("{base}-prod")
}

/// `slugifyProductName`: lowercase, every run of non-alphanumerics becomes
/// one `-`, no leading/trailing dash.
fn slugify(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    if slug.is_empty() {
        "app".to_owned()
    } else {
        slug
    }
}

/// The production vault: one entry in the macOS Keychain, namespaced per profile
/// so dev and release never share secrets. Fail-closed on other platforms.
///
/// The database key also keeps an entry of its own, so that the mail storage
/// opens even if the shared entry is lost. So does the enrollment of the app
/// lock: without it, a lost entry would look like a lock that was never set.
#[cfg(target_os = "macos")]
pub fn disk_vault(dev: bool) -> Result<Arc<dyn SecretVault>, AppError> {
    let service = if dev {
        "ferripost".to_owned()
    } else {
        packaged_app_name()
    };
    Ok(Arc::new(OneEntryVault::new(
        Arc::new(KeychainVault { service }),
        &[DB_KEY_LABEL, ENROLLMENT_LABEL],
    )))
}

#[cfg(not(target_os = "macos"))]
pub fn disk_vault(_dev: bool) -> Result<Arc<dyn SecretVault>, AppError> {
    // No Keychain off macOS: fail closed rather than silently falling back
    // to an ephemeral vault for a disk database.
    Err(AppError::Unavailable)
}

/// The enrollment anchor backed by the vault: on disk that is the Keychain
/// (out of reach of the lock-state file), in tests the `MemoryVault`.
struct VaultEnrollmentAnchor {
    vault: Arc<dyn SecretVault>,
}

impl EnrollmentAnchor for VaultEnrollmentAnchor {
    fn is_enrolled(&self) -> Result<bool, AppError> {
        Ok(self
            .vault
            .get(ENROLLMENT_LABEL)
            .map_err(|_| AppError::Unavailable)?
            .is_some())
    }

    fn mark_enrolled(&self) -> Result<(), AppError> {
        self.vault
            .put(ENROLLMENT_LABEL, Zeroizing::new(vec![2]))
            .map_err(|_| AppError::Unavailable)
    }

    fn clear_enrolled(&self) -> Result<(), AppError> {
        self.vault
            .remove(ENROLLMENT_LABEL)
            .map_err(|_| AppError::Unavailable)
    }
}

/// Keep the verifier and retry counters outside the replaceable profile
/// directory. The old file is read only when migrating an earlier installation.
struct VaultLockStore {
    vault: Arc<dyn SecretVault>,
}

pub(super) const LOCK_STATE_LABEL: &str = "ferripost-app-lock-state";

impl LockStateStore for VaultLockStore {
    fn load(&self) -> Result<LockState, AppError> {
        match self
            .vault
            .get(LOCK_STATE_LABEL)
            .map_err(|_| AppError::Unavailable)?
        {
            Some(data) => serde_json::from_slice(&data).map_err(|_| AppError::InvalidInput),
            None => Ok(LockState::default()),
        }
    }

    fn is_initialized(&self) -> Result<bool, AppError> {
        self.vault
            .get(LOCK_STATE_LABEL)
            .map(|state| state.is_some())
            .map_err(|_| AppError::Unavailable)
    }

    fn save(&self, state: &LockState) -> Result<(), AppError> {
        let data = Zeroizing::new(serde_json::to_vec(state).map_err(|_| AppError::InvalidInput)?);
        self.vault
            .put(LOCK_STATE_LABEL, data)
            .map_err(|_| AppError::Unavailable)
    }
}

/// Builds the hardened app-lock manager. `ephemeral` keeps the lock state in
/// memory (tests); production persists it via [`VaultLockStore`] so the
/// brute-force lockout survives restarts. Biometrics are the real Touch ID
/// binding ([`ferripost_macos::biometrics::LocalAuthBiometrics`]) outside
/// ephemeral mode; tests keep [`UnavailableBiometricAuth`] so they never
/// trigger a Touch ID prompt — fail-closed, the password path always works.
pub fn app_lock_manager(
    dirs: &AppDataDirs,
    vault: Arc<dyn SecretVault>,
    ephemeral: bool,
) -> Result<Arc<AppLockManager>, AppError> {
    let store: Arc<dyn LockStateStore> = if ephemeral {
        Arc::new(MemoryLockStateStore::new())
    } else {
        let store = VaultLockStore {
            vault: vault.clone(),
        };
        if !store.is_initialized()? {
            let legacy = FileLockStateStore::new(dirs.lock_state.clone());
            let marker = vault
                .get(ENROLLMENT_LABEL)
                .map_err(|_| AppError::Unavailable)?;
            // A missing v2 record with an active enrollment must remain lost.
            if marker
                .as_deref()
                .is_none_or(|value| value.as_slice() == [1])
                && legacy.is_initialized()?
            {
                let state = legacy.load()?;
                store.save(&state)?;
                if state.enabled {
                    VaultEnrollmentAnchor {
                        vault: vault.clone(),
                    }
                    .mark_enrolled()?;
                }
            }
        }
        Arc::new(store)
    };
    let biometrics: Arc<dyn ferripost_security::BiometricAuth> = if ephemeral {
        Arc::new(UnavailableBiometricAuth)
    } else {
        Arc::new(ferripost_macos::biometrics::LocalAuthBiometrics::new())
    };
    let manager = AppLockManager::new(
        store,
        biometrics,
        Arc::new(SystemClock),
        Arc::new(VaultEnrollmentAnchor { vault }),
    )?;
    Ok(Arc::new(manager))
}

/// The booted application: directories, live services and the startup
/// scheduler, shared with the shell as `Arc`s.
pub struct AppRuntime {
    pub dirs: AppDataDirs,
    pub services: Arc<LiveAppServices>,
    pub scheduler: Arc<StartupBackgroundScheduler>,
    /// The shared Tokio runtime the live background stages spawn onto;
    /// `None` for headless boots ([`AppRuntime::boot`]).
    pub tokio: Option<Arc<tokio::runtime::Runtime>>,
}

/// Boots the shared foundation of every profile: the hybrid PQ TLS provider
/// (active before any network client is constructed), the data directories,
/// the vault-backed database key, the migrated database, the event bus, the
/// app lock and the live services.
fn boot_foundation(
    dirs: &AppDataDirs,
    vault: Arc<dyn SecretVault>,
    ephemeral: bool,
) -> Result<Arc<LiveAppServices>, AppError> {
    ferripost_core::ensure_hybrid_tls_provider()?;
    dirs.ensure()?;
    let key = load_or_create_db_key(vault.as_ref(), DB_KEY_LABEL, dirs.database())
        .map_err(|_| storage::key_error(dirs.database()))?;
    let opening = Instant::now();
    let (db, notice) = storage::open(dirs.database(), key)?;
    record_pool(Pool::DbOpen, opening.elapsed());
    let starting = Instant::now();
    let db = Arc::new(db);
    // Mail from an earlier run waits until its countdown is on the screen.
    // Without this a mail could go out that nobody sees, so it must work.
    let now = chrono::Local::now().timestamp_millis();
    db.write_err(|tx| {
        ferripost_db::repos::hold_waiting_outbox(tx, now)?;
        ferripost_db::repos::expire_discarded_drafts(tx, now)
    })
    .map_err(|_| AppError::Unavailable)?;
    let events = Arc::new(EventBus::new(
        NonZeroUsize::new(64).ok_or(AppError::InvalidInput)?,
    ));
    let lock = app_lock_manager(dirs, Arc::clone(&vault), ephemeral)?;
    // Register the event-bus guard so every lock/unlock transition
    // (sleep, screen-lock, idle timer, menu LockNow, configure) publishes
    // AppEvent::LockChanged — the window unmounts the Shell on lock.
    lock.add_guard(Arc::new(EventBusLockGuard {
        events: Arc::clone(&events),
    }));
    let services = LiveAppServices::new(db, events, vault, lock, dirs.root())?;
    if let Some(notice) = notice {
        services.set_storage_notice(notice);
    }
    record_pool(Pool::Services, starting.elapsed());
    Ok(Arc::new(services))
}

impl AppRuntime {
    /// Boots one profile: directories, vault key, migrated database, app
    /// lock, live services and the armed-later startup scheduler.
    ///
    /// `ephemeral` selects the in-memory lock store and is meant for tests;
    /// the vault is always injected so tests never touch the Keychain.
    pub fn boot(
        dirs: AppDataDirs,
        vault: Arc<dyn SecretVault>,
        stages: Vec<BackgroundStage>,
        ephemeral: bool,
    ) -> Result<Self, AppError> {
        let services = boot_foundation(&dirs, vault, ephemeral)?;
        let scheduler = StartupBackgroundScheduler::new(stages, STARTUP_FALLBACK);
        Ok(Self {
            dirs,
            services,
            scheduler,
            tokio: None,
        })
    }

    /// Boots the live profile: like [`AppRuntime::boot`], but owns the shared
    /// Tokio runtime and wires the four real background stages
    /// ([`background::live_stages`]) into the startup scheduler.
    pub fn boot_live(
        dirs: AppDataDirs,
        vault: Arc<dyn SecretVault>,
        ephemeral: bool,
    ) -> Result<Self, AppError> {
        let tokio = background::build_tokio_runtime()?;
        let services = boot_foundation(&dirs, vault, ephemeral)?;
        // Share the Tokio runtime with the services so Ferris chat
        // can spawn reqwest streams onto it (GPUI's executor has no reactor).
        services.set_tokio(tokio.handle().clone());
        let events = Arc::clone(services.events());
        services
            .notification_sink()
            .on_click(Box::new(move |id, button| {
                if let Some(event) = background::notify::clicked(id, button) {
                    events.publish(event);
                }
            }));
        let stages = background::live_stages(Arc::clone(&services), Arc::clone(&tokio));
        let scheduler = StartupBackgroundScheduler::new(stages, STARTUP_FALLBACK);
        Ok(Self {
            dirs,
            services,
            scheduler,
            tokio: Some(tokio),
        })
    }
}
