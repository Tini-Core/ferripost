//! Hardened app lock.
//!
//! Off by default. When enabled the app locks at start, on screen lock / sleep
//! and after an idle timeout. While locked only the lock screen is usable.
//!
//! Store failed attempts and lockout deadlines across restarts. Require fresh
//! authentication to disable the lock, change its password or weaken the idle
//! timeout. Mask mail and calendar notifications while locked.
//!
//! Only a scrypt hash of the unlock password is ever persisted; the password
//! itself crosses the boundary as [`Zeroizing`]`<String>` and is zeroized on
//! drop. Verification is constant-time ([`subtle`]). Stored scrypt parameters
//! are validated against safe upper bounds before any work buffer is allocated,
//! so a corrupted/tampered state file cannot cause memory-exhaustion.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ferripost_core::{AppError, SecurityService, ServiceFuture};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::AppLockService;

mod store;
pub use store::{
    EnrollmentAnchor, FileLockStateStore, LockStateStore, MemoryEnrollmentAnchor,
    MemoryLockStateStore,
};

/// Idle-timeout choices in minutes; `0` means "only at start, screen lock, sleep".
pub const ALLOWED_IDLE_MINUTES: [u32; 5] = [0, 1, 5, 15, 60];
pub const DEFAULT_IDLE_MINUTES: u32 = 5;
pub const MIN_PASSWORD_LEN: usize = 6;

const SCRYPT_LOG_N: u8 = 15;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
/// Wrong passwords allowed before each further try has to wait.
const FREE_ATTEMPTS: u32 = 5;
const LOCKOUT_BASE_MS: i64 = 30_000;
const LOCKOUT_MAX_MS: i64 = 15 * 60_000;

/// Upper bounds for stored scrypt parameters. A tampered/corrupted state file
/// with extreme values must be rejected before any work buffer is allocated
/// (memory = 128 * r * 2^logN bytes; logN=18,r=16 is already 64 MiB).
const MAX_SCRYPT_LOG_N: u8 = 18;
const MAX_SCRYPT_R: u32 = 16;
const MAX_SCRYPT_P: u32 = 4;

/// Lock a mutex, recovering the inner value if a previous holder panicked.
///
/// Poisoning only happens when a panic occurred while holding the lock; the
/// protected state is still consistent for our purposes, so we carry on rather
/// than crash. Avoids `unwrap()` (denied by workspace lints).
fn lock_ignore_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Wall-clock source, injected so lockout expiry is deterministically testable.
pub trait Clock: Send + Sync {
    fn now_epoch_ms(&self) -> i64;
}

/// Real system clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_epoch_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// OS biometric authentication (Touch ID on macOS). No credential material
/// crosses this boundary — only a success/failure answer.
pub trait BiometricAuth: Send + Sync {
    /// Whether a biometric prompt can be shown at all.
    fn is_available(&self) -> bool;
    /// Ask the OS to authenticate. `Ok(true)` means the user authenticated.
    fn authenticate(&self, reason: &str) -> Result<bool, AppError>;
}

/// Placeholder for the macOS LocalAuthentication binding.
///
/// Deliberately kept free of `unsafe` so the crate keeps
/// `#![forbid(unsafe_code)]`. It reports biometrics as unavailable, which is
/// fail-closed: the password path always keeps working and nothing ever
/// unlocks without real authentication. Replace with a safe `objc2`
/// LocalAuthentication wrapper when that binding lands.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableBiometricAuth;

impl BiometricAuth for UnavailableBiometricAuth {
    fn is_available(&self) -> bool {
        false
    }

    fn authenticate(&self, _reason: &str) -> Result<bool, AppError> {
        Err(AppError::Unavailable)
    }
}

/// Persisted app-lock state. The brute-force lockout fields are part of this
/// struct on purpose: because they are stored (not held in process memory), a
/// restart cannot reset the backoff.
///
/// The `Debug` implementation is custom: the password hash (which contains the
/// salt and scrypt output) is never printed, only `<redacted>`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockState {
    /// `scrypt:<logN>:<salt-b64>:<hash-b64>`; `None` when no password is set.
    pub password_hash: Option<String>,
    pub enabled: bool,
    pub idle_minutes: u32,
    pub failed_attempts: u32,
    pub locked_until_epoch_ms: i64,
}

impl std::fmt::Debug for LockState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockState")
            .field(
                "password_hash",
                &self.password_hash.as_ref().map(|_| "<redacted>"),
            )
            .field("enabled", &self.enabled)
            .field("idle_minutes", &self.idle_minutes)
            .field("failed_attempts", &self.failed_attempts)
            .field("locked_until_epoch_ms", &self.locked_until_epoch_ms)
            .finish()
    }
}

impl Default for LockState {
    fn default() -> Self {
        Self {
            password_hash: None,
            enabled: false,
            idle_minutes: DEFAULT_IDLE_MINUTES,
            failed_attempts: 0,
            locked_until_epoch_ms: 0,
        }
    }
}

/// Hook invoked on lock/unlock so callers can evict or zeroize open SQLCipher
/// handles and cached secrets while the app is locked.
///
/// Callbacks run while the manager's operation lock is held, so competing
/// notifications cannot reorder. Guards must not call back into the manager.
pub trait SensitiveResourceGuard: Send + Sync {
    fn on_lock(&self);
    fn on_unlock(&self);
}

/// Fresh authentication required by [`AppLockManager::configure`] while the
/// lock is enabled.
pub enum Reauth {
    /// The current unlock password; verified against the stored scrypt hash.
    Password(Zeroizing<String>),
    /// A biometric prompt, performed now by the manager.
    Biometric,
}

/// Changes accepted by [`AppLockManager::configure`]. `None` leaves a field
/// untouched.
#[derive(Default)]
pub struct LockChanges {
    pub enabled: Option<bool>,
    pub idle_minutes: Option<u32>,
    pub new_password: Option<Zeroizing<String>>,
}

/// After five failed attempts, double the delay from 30 seconds up to 15 minutes.
fn lockout_delay_ms(failed_attempts: u32) -> i64 {
    if failed_attempts < FREE_ATTEMPTS {
        return 0;
    }
    let exponent = (failed_attempts - FREE_ATTEMPTS).min(20);
    LOCKOUT_BASE_MS
        .saturating_mul(1_i64 << exponent)
        .min(LOCKOUT_MAX_MS)
}

/// Validates stored scrypt parameters against safe upper bounds before any
/// work buffer is allocated. Returns `Err` on violation (treated as state
/// corruption, not as a wrong password).
fn validate_scrypt_params(log_n: u8, r: u32, p: u32) -> Result<(), AppError> {
    if log_n > MAX_SCRYPT_LOG_N || r > MAX_SCRYPT_R || p > MAX_SCRYPT_P || log_n == 0 {
        return Err(AppError::InvalidInput);
    }
    Ok(())
}

/// Normalize passwords to NFC before hashing for storage.
fn hash_password(password: &str) -> Result<String, AppError> {
    let mut salt = Zeroizing::new([0_u8; SALT_LEN]);
    getrandom::getrandom(salt.as_mut()).map_err(|_| AppError::Unavailable)?;
    let normalized = Zeroizing::new(password.nfc().collect::<String>());
    let params = scrypt::Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, HASH_LEN)
        .map_err(|_| AppError::Unavailable)?;
    let mut hash = Zeroizing::new([0_u8; HASH_LEN]);
    scrypt::scrypt(
        normalized.as_bytes(),
        salt.as_slice(),
        &params,
        hash.as_mut_slice(),
    )
    .map_err(|_| AppError::Unavailable)?;
    Ok(format!(
        "scrypt:{SCRYPT_LOG_N}:{}:{}",
        BASE64.encode(salt.as_slice()),
        BASE64.encode(hash.as_slice())
    ))
}

/// Verify a password against a stored `scrypt:<logN>:<salt>:<hash>` string.
///
/// Returns `Ok(false)` for a well-formed hash that does not match, and
/// `Err(_)` when the stored value is malformed or its scrypt parameters exceed
/// safe bounds (treated as corruption, not as a wrong password, so it does not
/// feed the brute-force lockout). The final comparison is constant-time.
/// Temporary key material is zeroized on drop.
fn verify_password(password: &str, stored: &str) -> Result<bool, AppError> {
    let mut parts = stored.split(':');
    let (Some(schema), Some(log_n), Some(salt_b64), Some(hash_b64), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(AppError::Unavailable);
    };
    if schema != "scrypt" {
        return Err(AppError::Unavailable);
    }
    let log_n: u8 = log_n.parse().map_err(|_| AppError::Unavailable)?;
    // The stored format only carries logN; r and p are fixed by the schema.
    // Validate logN against the safe upper bound before allocating buffers.
    validate_scrypt_params(log_n, SCRYPT_R, SCRYPT_P)?;
    let salt = Zeroizing::new(BASE64.decode(salt_b64).map_err(|_| AppError::Unavailable)?);
    let expected = BASE64.decode(hash_b64).map_err(|_| AppError::Unavailable)?;
    if salt.len() != SALT_LEN || expected.len() != HASH_LEN {
        return Err(AppError::Unavailable);
    }
    let normalized = Zeroizing::new(password.nfc().collect::<String>());
    let params = scrypt::Params::new(log_n, SCRYPT_R, SCRYPT_P, expected.len())
        .map_err(|_| AppError::Unavailable)?;
    let mut actual = Zeroizing::new(vec![0_u8; expected.len()]);
    scrypt::scrypt(
        normalized.as_bytes(),
        salt.as_slice(),
        &params,
        actual.as_mut_slice(),
    )
    .map_err(|_| AppError::Unavailable)?;
    Ok(actual.as_slice().ct_eq(expected.as_slice()).into())
}

/// Hardened app-lock manager. Implements [`SecurityService`] and
/// [`AppLockService`]; the synchronous inherent methods carry the logic and the
/// trait methods are thin async wrappers around them.
///
/// All mutating operations (`unlock_with_password`, `unlock_with_biometrics`,
/// `configure`, `lock_now`, `add_guard`) are serialized end-to-end under
/// [`op_lock`](Self::op_lock), so lockout accounting and setup checks are
/// strictly atomic — no TOCTOU between concurrent brute-force guesses or
/// first-time setups. State is persisted before it is published: a failing
/// store leaves the live in-memory state untouched.
pub struct AppLockManager {
    store: Arc<dyn LockStateStore>,
    biometrics: Arc<dyn BiometricAuth>,
    clock: Arc<dyn Clock>,
    anchor: Arc<dyn EnrollmentAnchor>,
    /// Serializes every auth/config transition end-to-end (P0: eliminates
    /// TOCTOU / brute-force and setup races).
    op_lock: Mutex<()>,
    guards: Mutex<Vec<Arc<dyn SensitiveResourceGuard>>>,
    /// Runtime lock state (not persisted): starts locked when the lock is enabled.
    locked: AtomicBool,
    /// Set when the enrollment anchor says the lock was enrolled but the
    /// persisted state shows no enrollment: the state file was deleted after
    /// enrollment. Every unlock and configure then fails closed.
    enrollment_lost: bool,
    /// Monotonic generation counter, bumped on every lock/unlock/config
    /// transition. Proofs or reads tied to an older generation are stale.
    generation: AtomicU64,
    /// Cached copy of the persisted state; every mutation is written through to
    /// the store first and only published here when the write succeeds.
    state: Mutex<LockState>,
}

impl AppLockManager {
    pub fn new(
        store: Arc<dyn LockStateStore>,
        biometrics: Arc<dyn BiometricAuth>,
        clock: Arc<dyn Clock>,
        anchor: Arc<dyn EnrollmentAnchor>,
    ) -> Result<Self, AppError> {
        let state = store.load()?;
        let enrolled = anchor.is_enrolled()?;
        let initialized = store.is_initialized()?;
        // A deliberate disable clears the anchor. A default/disabled replacement
        // file with a live anchor is just as untrustworthy as a deleted file.
        let enrollment_lost =
            enrolled && (!initialized || !state.enabled || state.password_hash.is_none());
        let state = if enrollment_lost {
            LockState {
                enabled: true,
                ..state
            }
        } else {
            state
        };
        let locked = state.enabled;
        Ok(Self {
            store,
            biometrics,
            clock,
            anchor,
            op_lock: Mutex::new(()),
            guards: Mutex::new(Vec::new()),
            locked: AtomicBool::new(locked),
            enrollment_lost,
            generation: AtomicU64::new(0),
            state: Mutex::new(state),
        })
    }

    /// Whether the state file was deleted after enrollment (fail-closed
    /// state: locked, every unlock and configure refused). The UI uses this
    /// to offer an explicit reset flow.
    pub fn enrollment_lost(&self) -> bool {
        self.enrollment_lost
    }

    /// Current auth/state generation. Bumped on every transition.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Register a guard invoked on every lock/unlock. When the app is already
    /// locked, `on_lock` fires immediately so the guard never misses the
    /// locked state. Runs under the operation lock so notifications cannot
    /// reorder against concurrent transitions.
    pub fn add_guard(&self, guard: Arc<dyn SensitiveResourceGuard>) {
        let _op = lock_ignore_poison(&self.op_lock);
        lock_ignore_poison(&self.guards).push(guard.clone());
        if self.locked.load(Ordering::SeqCst) {
            guard.on_lock();
        }
    }

    pub fn is_enabled(&self) -> bool {
        lock_ignore_poison(&self.state).enabled
    }

    pub fn idle_minutes(&self) -> u32 {
        lock_ignore_poison(&self.state).idle_minutes
    }

    pub fn has_password(&self) -> bool {
        lock_ignore_poison(&self.state).password_hash.is_some()
    }

    pub fn biometrics_available(&self) -> bool {
        self.biometrics.is_available()
    }

    /// Milliseconds until the next password try is allowed, if locked out.
    pub fn lockout_remaining_ms(&self) -> Option<i64> {
        let state = lock_ignore_poison(&self.state);
        let remaining = state.locked_until_epoch_ms - self.clock.now_epoch_ms();
        (remaining > 0).then_some(remaining)
    }

    /// Notification content must be masked whenever the app is locked, or when
    /// the user hides content outright — fixes the lock-screen reminder leak.
    pub fn should_mask_notifications(&self, hide_content_setting: bool) -> bool {
        self.is_locked() || hide_content_setting
    }

    /// Caller must hold `op_lock`. Clones the guard list under its mutex, then
    /// invokes callbacks — all while `op_lock` is held, so notifications are
    /// strictly ordered against state transitions.
    fn notify_lock(&self) {
        let guards = lock_ignore_poison(&self.guards).clone();
        for guard in guards {
            guard.on_lock();
        }
    }

    /// Caller must hold `op_lock`. See [`notify_lock`](Self::notify_lock).
    fn notify_unlock(&self) {
        let guards = lock_ignore_poison(&self.guards).clone();
        for guard in guards {
            guard.on_unlock();
        }
    }

    /// Lock only when enabled and currently unlocked. Serialize changes under
    /// `op_lock`.
    pub fn lock_now(&self) -> Result<(), AppError> {
        let _op = lock_ignore_poison(&self.op_lock);
        if !self.is_enabled() {
            return Ok(());
        }
        // A second OS lock while a prompt is open invalidates its proof too.
        self.generation.fetch_add(1, Ordering::SeqCst);
        if !self.locked.swap(true, Ordering::SeqCst) {
            self.notify_lock();
        }
        Ok(())
    }

    /// Persist `staged` first; only on success publish it as the live state.
    /// Caller must hold `op_lock`. Returns `Err` without touching live state
    /// when the store write fails (fail-closed: mutated config never goes live).
    fn persist_and_publish(&self, staged: LockState) -> Result<(), AppError> {
        self.store.save(&staged)?;
        *lock_ignore_poison(&self.state) = staged;
        Ok(())
    }

    /// Record a successful authentication: reset the lockout, persist, unlock.
    /// Caller must hold `op_lock`.
    ///
    /// The store write happens before the unlocked flag is set, so a storage
    /// failure keeps the app locked (fail-closed) rather than silently dropping
    /// the lockout reset.
    fn opened(&self) -> Result<(), AppError> {
        let staged = {
            let state = lock_ignore_poison(&self.state);
            let mut staged = state.clone();
            staged.failed_attempts = 0;
            staged.locked_until_epoch_ms = 0;
            staged
        };
        self.persist_and_publish(staged)?;
        self.locked.store(false, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.notify_unlock();
        Ok(())
    }

    /// Record a wrong password: bump the counter and apply the backoff, then
    /// persist. Caller must hold `op_lock`. Persisting here is security-critical
    /// (losing it would be fail-open on restart), so errors propagate and the
    /// live state is left unchanged on failure.
    fn register_failure(&self, now_epoch_ms: i64) -> Result<(), AppError> {
        let staged = {
            let state = lock_ignore_poison(&self.state);
            let mut staged = state.clone();
            staged.failed_attempts = staged.failed_attempts.saturating_add(1);
            let delay = lockout_delay_ms(staged.failed_attempts);
            if delay > 0 {
                staged.locked_until_epoch_ms = now_epoch_ms.saturating_add(delay);
            }
            staged
        };
        self.persist_and_publish(staged)
    }

    /// Unlock with the password. Wrong passwords feed the persistent exponential
    /// lockout; a correct password during the lockout window is still refused.
    /// The whole check-verify-commit sequence runs under `op_lock`, so
    /// concurrent guesses cannot race the lockout accounting.
    pub fn unlock_with_password(&self, password: Zeroizing<String>) -> Result<(), AppError> {
        let _op = lock_ignore_poison(&self.op_lock);
        if self.enrollment_lost {
            return Err(AppError::PolicyDenied);
        }
        if !self.is_locked() {
            return Ok(());
        }
        let now = self.clock.now_epoch_ms();
        let hash = {
            let state = lock_ignore_poison(&self.state);
            if now < state.locked_until_epoch_ms {
                return Err(AppError::PolicyDenied);
            }
            state.password_hash.clone()
        };
        let Some(hash) = hash else {
            return Err(AppError::PolicyDenied);
        };
        // scrypt runs under op_lock: expensive by design, and serializing here
        // is exactly what makes the lockout accounting atomic.
        match verify_password(password.as_str(), &hash) {
            Ok(true) => self.opened(),
            Ok(false) => {
                self.register_failure(now)?;
                Err(AppError::PolicyDenied)
            }
            Err(err) => Err(err),
        }
    }

    /// Unlock via OS biometrics. Biometric failures do not feed the password
    /// lockout (a separate mechanism).
    ///
    /// The blocking `biometrics.authenticate` call (Touch ID can wait up to
    /// 60 s for the user) runs WITHOUT holding `op_lock` (P1-12), so
    /// `lock_now` / `configure` / sleep-lock from any other thread never
    /// stall behind the prompt. The generation counter is snapshotted before
    /// the prompt and re-checked after: a `configure` or re-lock that raced
    /// in while the user was at the Touch ID prompt invalidates the proof and
    /// the unlock is refused (fail-closed).
    pub fn unlock_with_biometrics(&self) -> Result<(), AppError> {
        let generation = {
            let _op = lock_ignore_poison(&self.op_lock);
            if self.enrollment_lost {
                return Err(AppError::PolicyDenied);
            }
            if !self.is_locked() {
                return Ok(());
            }
            if !self.biometrics.is_available() {
                return Err(AppError::Unavailable);
            }
            self.generation.load(Ordering::SeqCst)
        };
        // Blocking OS prompt — op_lock is NOT held here (P1-12).
        let authenticated = self.biometrics.authenticate("Unlock Ferripost")?;
        let _op = lock_ignore_poison(&self.op_lock);
        // A configure/re-lock raced in during the prompt: the proof is stale.
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err(AppError::PolicyDenied);
        }
        if self.enrollment_lost {
            return Err(AppError::PolicyDenied);
        }
        if !self.is_locked() {
            return Ok(());
        }
        match authenticated {
            true => self.opened(),
            false => Err(AppError::PolicyDenied),
        }
    }

    /// Verify a fresh-authentication proof for [`configure`]. Caller must hold
    /// `op_lock`. Password proofs go through the same lockout as unlock attempts
    /// so the settings path cannot be used to brute-force the password.
    fn verify_reauth(&self, proof: Reauth) -> Result<(), AppError> {
        match proof {
            Reauth::Password(password) => {
                let now = self.clock.now_epoch_ms();
                let hash = {
                    let state = lock_ignore_poison(&self.state);
                    if now < state.locked_until_epoch_ms {
                        return Err(AppError::PolicyDenied);
                    }
                    state.password_hash.clone()
                };
                let Some(hash) = hash else {
                    return Err(AppError::PolicyDenied);
                };
                match verify_password(password.as_str(), &hash) {
                    Ok(true) => Ok(()),
                    Ok(false) => {
                        self.register_failure(now)?;
                        Err(AppError::PolicyDenied)
                    }
                    Err(err) => Err(err),
                }
            }
            Reauth::Biometric => {
                if !self.biometrics.is_available() {
                    return Err(AppError::Unavailable);
                }
                match self
                    .biometrics
                    .authenticate("Confirm to change App Lock settings")?
                {
                    true => Ok(()),
                    false => Err(AppError::PolicyDenied),
                }
            }
        }
    }

    /// Apply settings changes. The entire operation — validation, reauth,
    /// hashing, persist, publish, guard notification — runs under `op_lock`, so
    /// two concurrent first-time setups cannot overwrite each other and lockout
    /// accounting is strictly atomic.
    ///
    /// While the lock is enabled (or a password is set), this requires fresh
    /// authentication via `reauth` — disabling the lock, changing the password
    /// or weakening the idle timeout without it returns
    /// [`AppError::PolicyDenied`]. First-time setup (nothing enabled, no
    /// password) needs no proof. Enabling the lock requires a password (either
    /// newly supplied or already set), matching the original implementation — without
    /// one and without biometrics the user could be permanently locked out.
    /// Disabling forgets the password and, when the app is currently locked,
    /// fires `on_unlock` on all guards.
    pub fn configure(&self, changes: LockChanges, reauth: Option<Reauth>) -> Result<(), AppError> {
        let _op = lock_ignore_poison(&self.op_lock);
        if self.enrollment_lost {
            // The enrolled state was deleted: no reconfiguration path may
            // silently re-enable or disable anything.
            return Err(AppError::PolicyDenied);
        }
        if let Some(minutes) = changes.idle_minutes
            && !ALLOWED_IDLE_MINUTES.contains(&minutes)
        {
            return Err(AppError::InvalidInput);
        }
        if let Some(password) = &changes.new_password
            && password.chars().count() < MIN_PASSWORD_LEN
        {
            return Err(AppError::InvalidInput);
        }

        let (needs_reauth, currently_enabled, has_existing_password) = {
            let state = lock_ignore_poison(&self.state);
            (
                state.enabled || state.password_hash.is_some(),
                state.enabled,
                state.password_hash.is_some(),
            )
        };

        // Require a password so users can regain access when biometrics are unavailable.
        if changes.enabled == Some(true) && changes.new_password.is_none() && !has_existing_password
        {
            return Err(AppError::InvalidInput);
        }

        if needs_reauth {
            let proof = reauth.ok_or(AppError::PolicyDenied)?;
            self.verify_reauth(proof)?;
        }

        // Hash inside the op lock: scrypt is intentionally expensive, and
        // serializing here keeps setup atomic against concurrent unlocks.
        let new_hash = match &changes.new_password {
            Some(password) if changes.enabled != Some(false) => {
                Some(hash_password(password.as_str())?)
            }
            _ => None,
        };

        let disabled = changes.enabled == Some(false);
        let was_locked = self.locked.load(Ordering::SeqCst);
        let previous = lock_ignore_poison(&self.state).clone();
        let staged = {
            let mut staged = previous.clone();
            if let Some(hash) = new_hash {
                staged.password_hash = Some(hash);
            }
            if let Some(minutes) = changes.idle_minutes {
                staged.idle_minutes = minutes;
            }
            if let Some(enabled) = changes.enabled {
                staged.enabled = enabled;
                if !enabled {
                    staged.password_hash = None;
                    staged.failed_attempts = 0;
                    staged.locked_until_epoch_ms = 0;
                }
            }
            staged
        };
        // Publish only after both durable writes succeed. A failed rollback
        // must never expose the weaker staged policy to live readers.
        self.store.save(&staged)?;
        let anchor_result = if disabled {
            self.anchor.clear_enrolled()
        } else if staged.enabled {
            self.anchor.mark_enrolled()
        } else {
            Ok(())
        };
        if let Err(err) = anchor_result {
            self.store.save(&previous)?;
            return Err(err);
        }
        *lock_ignore_poison(&self.state) = staged;

        if disabled {
            self.locked.store(false, Ordering::SeqCst);
        }
        let changed = disabled || changes.enabled == Some(true) || changes.new_password.is_some();
        if changed {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        // Disabling while currently locked is an unlock transition: fire
        // on_unlock on all guards, serialized under op_lock.
        if disabled && was_locked && currently_enabled {
            self.notify_unlock();
        }
        Ok(())
    }
}

impl SecurityService for AppLockManager {
    fn is_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    fn lock(&self) -> ServiceFuture<'_, ()> {
        Box::pin(std::future::ready(self.lock_now()))
    }
}

impl AppLockService for AppLockManager {
    /// Ask the OS to authenticate (biometric unlock).
    fn unlock(&self) -> ServiceFuture<'_, ()> {
        Box::pin(std::future::ready(self.unlock_with_biometrics()))
    }
}

#[cfg(test)]
mod file_tests;
#[cfg(test)]
pub(crate) mod tests;
