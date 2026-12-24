use super::*;
use std::sync::atomic::{AtomicI64, AtomicUsize};

/// Controllable clock for deterministic lockout tests.
pub(crate) struct ManualClock {
    now: AtomicI64,
}

impl ManualClock {
    pub(crate) fn new(start_ms: i64) -> Self {
        Self {
            now: AtomicI64::new(start_ms),
        }
    }

    pub(crate) fn advance_ms(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_epoch_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

pub(crate) struct MockBiometric {
    available: bool,
    accept: bool,
    calls: AtomicUsize,
}

impl MockBiometric {
    pub(crate) fn new(available: bool, accept: bool) -> Self {
        Self {
            available,
            accept,
            calls: AtomicUsize::new(0),
        }
    }
}

impl BiometricAuth for MockBiometric {
    fn is_available(&self) -> bool {
        self.available
    }

    fn authenticate(&self, _reason: &str) -> Result<bool, AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.accept)
    }
}

#[derive(Default)]
struct MockGuard {
    locks: AtomicUsize,
    unlocks: AtomicUsize,
}

impl SensitiveResourceGuard for MockGuard {
    fn on_lock(&self) {
        self.locks.fetch_add(1, Ordering::SeqCst);
    }

    fn on_unlock(&self) {
        self.unlocks.fetch_add(1, Ordering::SeqCst);
    }
}

/// A store that always fails on save — used to verify persist-before-publish.
struct FailingStore {
    inner: MemoryLockStateStore,
}

impl FailingStore {
    fn new() -> Self {
        Self {
            inner: MemoryLockStateStore::new(),
        }
    }
}

impl LockStateStore for FailingStore {
    fn load(&self) -> Result<LockState, AppError> {
        self.inner.load()
    }

    fn save(&self, _state: &LockState) -> Result<(), AppError> {
        Err(AppError::Unavailable)
    }

    fn is_initialized(&self) -> Result<bool, AppError> {
        self.inner.is_initialized()
    }
}

pub(crate) const T0: i64 = 1_700_000_000_000;

fn manager(
    store: Arc<MemoryLockStateStore>,
    clock: Arc<ManualClock>,
    biometric_accept: bool,
) -> (AppLockManager, Arc<MockBiometric>) {
    let biometric = Arc::new(MockBiometric::new(true, biometric_accept));
    let mgr = AppLockManager::new(
        store,
        biometric.clone(),
        clock,
        Arc::new(MemoryEnrollmentAnchor::new()),
    )
    .unwrap_or_else(|e| panic!("manager init failed: {e}"));
    (mgr, biometric)
}

/// Enable the lock with a password on a fresh (disabled) manager.
pub(crate) fn enable_with_password(mgr: &AppLockManager, password: &str) {
    mgr.configure(
        LockChanges {
            enabled: Some(true),
            new_password: Some(Zeroizing::new(password.to_owned())),
            ..Default::default()
        },
        None,
    )
    .unwrap_or_else(|e| panic!("enable failed: {e}"));
}

#[test]
fn password_setup_and_scrypt_verify_roundtrip() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);

    enable_with_password(&mgr, "correct horse");
    assert!(mgr.has_password());
    assert!(mgr.is_enabled());

    // Stored format is the interoperable scrypt string, not the plaintext.
    let stored = lock_ignore_poison(&mgr.state).password_hash.clone();
    let Some(stored) = stored else {
        panic!("password hash missing");
    };
    assert!(stored.starts_with("scrypt:15:"));
    assert!(!stored.contains("correct horse"));
    assert!(verify_password("correct horse", &stored).unwrap_or(false));
    assert!(!verify_password("wrong", &stored).unwrap_or(true));
}

/// Passwords stored by earlier versions must keep unlocking the app. The hash
/// was computed independently with OpenSSL's scrypt (N = 2^15, r = 8, p = 1).
#[test]
fn password_hash_from_an_earlier_version_still_verifies() {
    let stored = "scrypt:15:AAECAwQFBgcICQoLDA0ODw==:MQVE9Z48JkEjWrEhS8tXpnwbqT7hmnsZWkbcmD6kJBg=";
    assert_eq!(verify_password("Grüße-42", stored).ok(), Some(true));
    assert_eq!(verify_password("Grüße-43", stored).ok(), Some(false));
}

#[test]
fn unlock_with_password_accepts_correct_and_rejects_wrong() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, "hunter2hunter2");
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert!(mgr.is_locked());

    assert!(
        mgr.unlock_with_password(Zeroizing::new("nope-nope".to_owned()))
            .is_err()
    );
    assert!(mgr.is_locked());
    mgr.unlock_with_password(Zeroizing::new("hunter2hunter2".to_owned()))
        .unwrap_or_else(|e| panic!("unlock failed: {e}"));
    assert!(!mgr.is_locked());
}

// Clearly synthetic fixture passwords (never real credentials).
pub(crate) const GOOD_PW: &str = "fixture-good-pw-7f3a9c2e";
pub(crate) const BAD_PW: &str = "fixture-bad-pw-0000dead";

#[test]
fn lockout_is_persistent_across_manager_reinstantiation() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store.clone(), clock.clone(), false);
    enable_with_password(&mgr, GOOD_PW);
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));

    // Five wrong passwords -> 30 s lockout, persisted in the store.
    for _ in 0..5 {
        assert!(
            mgr.unlock_with_password(Zeroizing::new(BAD_PW.to_owned()))
                .is_err()
        );
    }
    assert!(mgr.lockout_remaining_ms().is_some());
    drop(mgr);

    // A brand-new manager over the same store inherits the lockout: even
    // the CORRECT password is refused inside the window.
    let (mgr2, _) = manager(store, clock.clone(), false);
    assert!(mgr2.is_locked());
    assert!(mgr2.lockout_remaining_ms().is_some());
    assert!(
        mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
            .is_err(),
        "correct password must be refused while locked out"
    );

    // After the window expires the correct password works again.
    clock.advance_ms(31_000);
    assert!(mgr2.lockout_remaining_ms().is_none());
    mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
        .unwrap_or_else(|e| panic!("unlock after window failed: {e}"));
    assert!(!mgr2.is_locked());
}

#[test]
fn lockout_backoff_grows_exponentially_and_caps() {
    assert_eq!(lockout_delay_ms(0), 0);
    assert_eq!(lockout_delay_ms(4), 0);
    assert_eq!(lockout_delay_ms(5), 30_000);
    assert_eq!(lockout_delay_ms(6), 60_000);
    assert_eq!(lockout_delay_ms(7), 120_000);
    assert_eq!(lockout_delay_ms(8), 240_000);
    assert_eq!(lockout_delay_ms(9), 480_000);
    assert_eq!(lockout_delay_ms(10), 900_000);
    assert_eq!(lockout_delay_ms(30), 900_000);
}

#[test]
fn configure_requires_fresh_auth_when_enabled() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);

    // No proof -> denied.
    assert!(
        mgr.configure(
            LockChanges {
                enabled: Some(false),
                ..Default::default()
            },
            None,
        )
        .is_err()
    );
    assert!(mgr.is_enabled());

    // Wrong password proof -> denied.
    assert!(
        mgr.configure(
            LockChanges {
                enabled: Some(false),
                ..Default::default()
            },
            Some(Reauth::Password(Zeroizing::new(BAD_PW.to_owned()))),
        )
        .is_err()
    );
    assert!(mgr.is_enabled());

    // Correct password proof -> allowed.
    mgr.configure(
        LockChanges {
            idle_minutes: Some(15),
            ..Default::default()
        },
        Some(Reauth::Password(Zeroizing::new(GOOD_PW.to_owned()))),
    )
    .unwrap_or_else(|e| panic!("reauth configure failed: {e}"));
    assert_eq!(mgr.idle_minutes(), 15);
}

#[test]
fn configure_accepts_biometric_reauth() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, biometric) = manager(store, clock, true);
    enable_with_password(&mgr, GOOD_PW);

    mgr.configure(
        LockChanges {
            enabled: Some(false),
            ..Default::default()
        },
        Some(Reauth::Biometric),
    )
    .unwrap_or_else(|e| panic!("biometric reauth failed: {e}"));
    assert!(!mgr.is_enabled());
    assert!(!mgr.has_password(), "disabling forgets the password");
    assert_eq!(biometric.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn configure_rejects_invalid_values() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);

    // Bad idle minutes.
    assert!(
        mgr.configure(
            LockChanges {
                idle_minutes: Some(7),
                ..Default::default()
            },
            None,
        )
        .is_err()
    );
    // Too-short password (built synthetically, below MIN_PASSWORD_LEN).
    assert!(
        mgr.configure(
            LockChanges {
                enabled: Some(true),
                new_password: Some(Zeroizing::new("q".repeat(3))),
                ..Default::default()
            },
            None,
        )
        .is_err()
    );
}

#[test]
fn notifications_masked_while_locked_or_when_hidden() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);

    assert!(!mgr.is_locked());
    assert!(!mgr.should_mask_notifications(false));
    assert!(mgr.should_mask_notifications(true));

    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert!(mgr.is_locked());
    assert!(mgr.should_mask_notifications(false));
    assert!(mgr.should_mask_notifications(true));
}

#[test]
fn sensitive_resource_guard_fires_on_lock_and_unlock() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);
    let guard = Arc::new(MockGuard::default());
    mgr.add_guard(guard.clone());

    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert_eq!(guard.locks.load(Ordering::SeqCst), 1);
    assert_eq!(guard.unlocks.load(Ordering::SeqCst), 0);

    mgr.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
        .unwrap_or_else(|e| panic!("unlock failed: {e}"));
    assert_eq!(guard.unlocks.load(Ordering::SeqCst), 1);
}

#[test]
fn unlock_with_biometrics_uses_the_biometric_service() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, biometric) = manager(store, clock, true);
    enable_with_password(&mgr, GOOD_PW);
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));

    mgr.unlock_with_biometrics()
        .unwrap_or_else(|e| panic!("biometric unlock failed: {e}"));
    assert!(!mgr.is_locked());
    assert_eq!(biometric.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn security_service_trait_wires_lock_and_state() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);

    // Poll the boxed future once with a no-op waker (it is always ready).
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut fut = mgr.lock();
    let polled = std::future::Future::poll(std::pin::Pin::as_mut(&mut fut), &mut cx);
    assert!(matches!(polled, std::task::Poll::Ready(Ok(()))));
    assert!(SecurityService::is_locked(&mgr));
}

// ----- P0: persist-before-publish -----

#[test]
fn failing_store_leaves_live_state_unchanged_on_save_error() {
    let store = Arc::new(FailingStore::new());
    let clock = Arc::new(ManualClock::new(T0));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let mgr = AppLockManager::new(
        store,
        biometric,
        clock,
        Arc::new(MemoryEnrollmentAnchor::new()),
    )
    .unwrap_or_else(|e| panic!("manager init failed: {e}"));

    // First-time setup: store.save fails, so nothing may go live.
    let result = mgr.configure(
        LockChanges {
            enabled: Some(true),
            new_password: Some(Zeroizing::new(GOOD_PW.to_owned())),
            ..Default::default()
        },
        None,
    );
    assert!(result.is_err(), "save failure must propagate");
    assert!(
        !mgr.is_enabled(),
        "live state must be unchanged on save error"
    );
    assert!(!mgr.has_password(), "no password may go live on save error");
    assert_eq!(mgr.idle_minutes(), DEFAULT_IDLE_MINUTES);
}

#[test]
fn failing_store_during_unlock_keeps_app_locked() {
    // Set up a working store first, then swap in a failing one for the
    // unlock path: a save error on lockout-reset must keep the app locked.
    let mem = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(mem.clone(), clock.clone(), false);
    enable_with_password(&mgr, GOOD_PW);
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert!(mgr.is_locked());

    // Rebuild a manager over a store that loads the same state but fails saves.
    let snapshot = mem.load().unwrap_or_default();
    let fail = Arc::new(FailingStore::new());
    fail.inner
        .save(&snapshot)
        .unwrap_or_else(|e| panic!("seed: {e}"));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let mgr2 = AppLockManager::new(
        fail,
        biometric,
        clock,
        Arc::new(MemoryEnrollmentAnchor::new()),
    )
    .unwrap_or_else(|e| panic!("manager init failed: {e}"));
    assert!(mgr2.is_locked());

    // Correct password, but the lockout-reset save fails -> still locked.
    let result = mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()));
    assert!(result.is_err(), "save failure must propagate");
    assert!(mgr2.is_locked(), "app must stay locked when persist fails");
}

// ----- P0: op_lock serializes concurrent operations -----

#[test]
fn concurrent_first_time_setups_are_serialized() {
    use std::sync::Barrier;
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let mgr = Arc::new(
        AppLockManager::new(
            store,
            biometric,
            clock,
            Arc::new(MemoryEnrollmentAnchor::new()),
        )
        .unwrap_or_else(|e| panic!("manager init failed: {e}")),
    );

    // Two threads race to configure a first-time setup with different
    // passwords. op_lock serializes them: the first wins, the second now
    // needs reauth (state.enabled || password_hash.is_some()) and is denied
    // because it supplies no proof.
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for pw in ["fixture-pw-alpha-1", "fixture-pw-beta-2"] {
        let mgr = mgr.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            mgr.configure(
                LockChanges {
                    enabled: Some(true),
                    new_password: Some(Zeroizing::new(pw.to_owned())),
                    ..Default::default()
                },
                None,
            )
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().unwrap_or_else(|_| panic!("thread panicked")))
        .collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(
        ok_count, 1,
        "exactly one first-time setup may succeed; got {results:?}"
    );
    assert!(mgr.is_enabled());
    assert!(mgr.has_password());
}

#[test]
fn generation_bumps_on_transitions() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    let g0 = mgr.generation();
    enable_with_password(&mgr, GOOD_PW);
    assert!(mgr.generation() > g0, "configure bumps generation");
    let g1 = mgr.generation();
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert!(mgr.generation() > g1, "lock bumps generation");
    let g2 = mgr.generation();
    mgr.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
        .unwrap_or_else(|e| panic!("unlock failed: {e}"));
    assert!(mgr.generation() > g2, "unlock bumps generation");
}

// ----- P1: require password when enabling -----

#[test]
fn enabling_without_password_is_rejected() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);

    // Prevent lockout when biometrics are unavailable.
    let result = mgr.configure(
        LockChanges {
            enabled: Some(true),
            ..Default::default()
        },
        None,
    );
    assert!(result.is_err(), "enabling without a password must fail");
    assert!(!mgr.is_enabled());
    assert!(!mgr.has_password());
}

// ----- P1: guard transition ordering -----

#[test]
fn guard_registered_while_locked_gets_immediate_on_lock() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert!(mgr.is_locked());

    // Registering a guard while already locked fires on_lock immediately.
    let guard = Arc::new(MockGuard::default());
    mgr.add_guard(guard.clone());
    assert_eq!(guard.locks.load(Ordering::SeqCst), 1);
    assert_eq!(guard.unlocks.load(Ordering::SeqCst), 0);
}

#[test]
fn configure_disable_while_locked_fires_on_unlock() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let (mgr, _) = manager(store, clock, false);
    enable_with_password(&mgr, GOOD_PW);
    let guard = Arc::new(MockGuard::default());
    mgr.add_guard(guard.clone());
    mgr.lock_now()
        .unwrap_or_else(|e| panic!("lock failed: {e}"));
    assert_eq!(guard.locks.load(Ordering::SeqCst), 1);
    assert!(mgr.is_locked());

    // Disabling the lock while locked is an unlock transition.
    mgr.configure(
        LockChanges {
            enabled: Some(false),
            ..Default::default()
        },
        Some(Reauth::Password(Zeroizing::new(GOOD_PW.to_owned()))),
    )
    .unwrap_or_else(|e| panic!("disable failed: {e}"));
    assert!(!mgr.is_locked());
    assert!(!mgr.is_enabled());
    assert_eq!(
        guard.unlocks.load(Ordering::SeqCst),
        1,
        "on_unlock must fire when configure disables while locked"
    );
}

// ----- P1: scrypt parameter bounds -----

#[test]
fn scrypt_params_above_safe_bounds_are_rejected() {
    // log_n = 30 would allocate ~128 GiB; must be rejected before allocation.
    let salt_b64 = BASE64.encode([0_u8; SALT_LEN]);
    let hash_b64 = BASE64.encode([0_u8; HASH_LEN]);
    let truncated = format!("scrypt:14:{salt_b64}:{}", BASE64.encode([0_u8]));
    assert!(verify_password("any", &truncated).is_err());
    let evil = format!("scrypt:30:{salt_b64}:{hash_b64}");
    assert!(
        verify_password("any", &evil).is_err(),
        "log_n=30 must be rejected as corruption"
    );
    let at_bound = format!("scrypt:18:{salt_b64}:{hash_b64}");
    // log_n=18 is at the bound: accepted as well-formed (returns Ok(false)
    // for a non-matching hash, not Err).
    assert!(
        verify_password("any", &at_bound).is_ok(),
        "log_n=18 (at bound) must not be rejected as malformed"
    );
    let zero = format!("scrypt:0:{salt_b64}:{hash_b64}");
    assert!(verify_password("any", &zero).is_err(), "log_n=0 is invalid");
}

// ----- P1: Debug redaction -----

#[test]
fn debug_output_redacts_password_hash() {
    let state = LockState {
        password_hash: Some("scrypt:15:c2FsdA==:aGFzaA==".to_string()),
        enabled: true,
        idle_minutes: 5,
        failed_attempts: 2,
        locked_until_epoch_ms: 0,
    };
    let dbg = format!("{state:?}");
    assert!(!dbg.contains("c2FsdA=="), "salt must not appear in Debug");
    assert!(!dbg.contains("aGFzaA=="), "hash must not appear in Debug");
    assert!(
        !dbg.contains("scrypt:15"),
        "hash string must not appear in Debug"
    );
    assert!(dbg.contains("<redacted>"), "Debug must show <redacted>");
    assert!(dbg.contains("enabled"), "non-sensitive fields still shown");
}

// ----- P1-8: failing anchor rolls back configure() -----

struct FailingAnchor {
    fail_mark: std::sync::atomic::AtomicBool,
    fail_clear: std::sync::atomic::AtomicBool,
    enrolled: std::sync::atomic::AtomicBool,
}

impl FailingAnchor {
    fn new(fail_mark: bool, fail_clear: bool) -> Self {
        Self {
            fail_mark: std::sync::atomic::AtomicBool::new(fail_mark),
            fail_clear: std::sync::atomic::AtomicBool::new(fail_clear),
            enrolled: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl EnrollmentAnchor for FailingAnchor {
    fn is_enrolled(&self) -> Result<bool, AppError> {
        Ok(self.enrolled.load(Ordering::SeqCst))
    }

    fn mark_enrolled(&self) -> Result<(), AppError> {
        if self.fail_mark.load(Ordering::SeqCst) {
            return Err(AppError::Unavailable);
        }
        self.enrolled.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn clear_enrolled(&self) -> Result<(), AppError> {
        if self.fail_clear.load(Ordering::SeqCst) {
            return Err(AppError::Unavailable);
        }
        self.enrolled.store(false, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn failing_anchor_rolls_back_state_on_enable_and_disable() {
    let store = MemoryLockStateStore::shared();
    let clock = Arc::new(ManualClock::new(T0));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let anchor = Arc::new(FailingAnchor::new(true, false));
    let mgr = AppLockManager::new(store.clone(), biometric, clock, anchor.clone()).expect("init");

    // Enabling fails when mark_enrolled fails: both live state and store roll back.
    let err = mgr.configure(
        LockChanges {
            enabled: Some(true),
            new_password: Some(Zeroizing::new(GOOD_PW.to_owned())),
            ..Default::default()
        },
        None,
    );
    assert!(err.is_err(), "mark_enrolled failure must propagate");
    assert!(!mgr.is_enabled(), "live state must roll back");
    assert!(!mgr.has_password(), "password must roll back");
    assert!(
        !store.load().expect("load").enabled,
        "persisted store must roll back"
    );

    // Allow mark_enrolled, enable cleanly, then fail clear_enrolled on disable.
    anchor.fail_mark.store(false, Ordering::SeqCst);
    mgr.configure(
        LockChanges {
            enabled: Some(true),
            new_password: Some(Zeroizing::new(GOOD_PW.to_owned())),
            ..Default::default()
        },
        None,
    )
    .expect("enable succeeds");
    assert!(mgr.is_enabled());

    anchor.fail_clear.store(true, Ordering::SeqCst);
    let err = mgr.configure(
        LockChanges {
            enabled: Some(false),
            ..Default::default()
        },
        Some(Reauth::Password(Zeroizing::new(GOOD_PW.to_owned()))),
    );
    assert!(err.is_err(), "clear_enrolled failure must propagate");
    assert!(mgr.is_enabled(), "live state must roll back to enabled");
    assert!(mgr.has_password(), "password must stay restored");
    assert!(
        store.load().expect("load").enabled,
        "persisted store must roll back to enabled"
    );
}

#[test]
fn sleep_during_biometric_prompt_never_blocks_or_accepts_stale_proof() {
    use std::sync::mpsc;
    use std::time::Duration;
    struct Prompt(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);
    impl BiometricAuth for Prompt {
        fn is_available(&self) -> bool {
            true
        }
        fn authenticate(&self, _: &str) -> Result<bool, AppError> {
            self.0.send(()).expect("signal");
            self.1
                .lock()
                .expect("prompt")
                .recv_timeout(Duration::from_secs(5))
                .expect("release");
            Ok(true)
        }
    }
    let (started, waiting) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let manager = Arc::new(
        AppLockManager::new(
            Arc::new(MemoryLockStateStore::new()),
            Arc::new(Prompt(started, Mutex::new(proceed))),
            Arc::new(ManualClock::new(T0)),
            Arc::new(MemoryEnrollmentAnchor::new()),
        )
        .expect("manager"),
    );
    enable_with_password(&manager, "synthetic-password");
    manager.lock_now().expect("lock");
    let prompt = manager.clone();
    let worker = std::thread::spawn(move || prompt.unlock_with_biometrics());
    waiting
        .recv_timeout(Duration::from_secs(5))
        .expect("prompt opened");
    assert!(manager.op_lock.try_lock().is_ok());
    manager.lock_now().expect("sleep");
    release.send(()).expect("release");
    assert!(matches!(
        worker.join().expect("worker"),
        Err(AppError::PolicyDenied)
    ));
    assert!(manager.is_locked());
}
