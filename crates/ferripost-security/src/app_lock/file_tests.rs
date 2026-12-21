//! File-backed store and enrollment-anchor tests (review finding 21):
//! persistence across restarts, deletion after enrollment, symlink refusal
//! and interrupted saves.

use std::sync::Arc;

use zeroize::Zeroizing;

use super::tests::{BAD_PW, GOOD_PW, ManualClock, MockBiometric, T0, enable_with_password};
use super::*;

// ----- P1: FileLockStateStore persists across restarts -----

#[test]
fn file_store_persists_lockout_across_reload() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let clock = Arc::new(ManualClock::new(T0));
    let anchor = Arc::new(MemoryEnrollmentAnchor::new());

    {
        let store = Arc::new(FileLockStateStore::new(path.clone()));
        let biometric = Arc::new(MockBiometric::new(true, false));
        let mgr = AppLockManager::new(store, biometric, clock.clone(), anchor.clone())
            .unwrap_or_else(|e| panic!("manager init failed: {e}"));
        enable_with_password(&mgr, GOOD_PW);
        mgr.lock_now()
            .unwrap_or_else(|e| panic!("lock failed: {e}"));
        for _ in 0..5 {
            assert!(
                mgr.unlock_with_password(Zeroizing::new(BAD_PW.to_owned()))
                    .is_err()
            );
        }
        assert!(mgr.lockout_remaining_ms().is_some());
    } // manager + store dropped: simulates process exit

    // Fresh manager over a fresh store on the same file: lockout survives.
    let store2 = Arc::new(FileLockStateStore::new(path.clone()));
    let biometric2 = Arc::new(MockBiometric::new(true, false));
    let mgr2 = AppLockManager::new(store2, biometric2, clock.clone(), anchor)
        .unwrap_or_else(|e| panic!("manager reload failed: {e}"));
    assert!(mgr2.is_enabled());
    assert!(mgr2.is_locked());
    assert!(
        mgr2.lockout_remaining_ms().is_some(),
        "lockout must persist across store reload from disk"
    );
    assert!(
        mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
            .is_err(),
        "correct password refused inside the persisted lockout window"
    );

    // File permissions are 0o600.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .unwrap_or_else(|e| panic!("metadata: {e}"))
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "state file must be 0o600");
    }

    // After the window, unlock works and the reset persists too.
    clock.advance_ms(31_000);
    mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
        .unwrap_or_else(|e| panic!("unlock after window failed: {e}"));
    assert!(!mgr2.is_locked());
    let reloaded = FileLockStateStore::new(path.clone())
        .load()
        .unwrap_or_else(|e| panic!("reload: {e}"));
    assert_eq!(reloaded.failed_attempts, 0);
    assert_eq!(reloaded.locked_until_epoch_ms, 0);
}

#[test]
fn file_store_missing_file_loads_default() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("nonexistent.json");
    let store = FileLockStateStore::new(path);
    let state = store.load().unwrap_or_else(|e| panic!("load: {e}"));
    assert_eq!(state, LockState::default());
    assert!(!store.is_initialized().unwrap_or(true));
}

// ----- P1 #21: enrollment anchor and hardened file store -----

#[test]
fn first_run_without_enrollment_is_not_locked() {
    // Control: a genuinely fresh device (no state file, never enrolled)
    // starts unlocked and must not be mistaken for tampering.
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let store = Arc::new(FileLockStateStore::new(path));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let clock = Arc::new(ManualClock::new(T0));
    let mgr = AppLockManager::new(
        store,
        biometric,
        clock,
        Arc::new(MemoryEnrollmentAnchor::new()),
    )
    .unwrap_or_else(|e| panic!("manager init failed: {e}"));
    assert!(!mgr.is_locked());
    assert!(!mgr.is_enabled());
    assert!(!mgr.enrollment_lost());
}

#[test]
fn deleting_state_file_after_enrollment_fails_closed() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let clock = Arc::new(ManualClock::new(T0));
    let anchor = Arc::new(MemoryEnrollmentAnchor::new());

    {
        let store = Arc::new(FileLockStateStore::new(path.clone()));
        let biometric = Arc::new(MockBiometric::new(true, true));
        let mgr = AppLockManager::new(store, biometric, clock.clone(), anchor.clone())
            .unwrap_or_else(|e| panic!("manager init failed: {e}"));
        enable_with_password(&mgr, GOOD_PW);
        assert!(anchor.is_enrolled().unwrap_or(false), "enrollment anchored");
    }

    // Attacker (or accident) deletes the lock state file.
    std::fs::remove_file(&path).unwrap_or_else(|e| panic!("remove: {e}"));

    // The next start must NOT silently run unlocked: fail closed.
    let store2 = Arc::new(FileLockStateStore::new(path.clone()));
    let biometric2 = Arc::new(MockBiometric::new(true, true));
    let mgr2 = AppLockManager::new(store2, biometric2, clock, anchor)
        .unwrap_or_else(|e| panic!("manager reload failed: {e}"));
    assert!(mgr2.enrollment_lost(), "deletion after enrollment detected");
    assert!(mgr2.is_locked(), "must start locked");
    assert!(mgr2.is_enabled());
    assert!(
        mgr2.unlock_with_password(Zeroizing::new(GOOD_PW.to_owned()))
            .is_err(),
        "password unlock refused after enrollment loss"
    );
    assert!(
        mgr2.unlock_with_biometrics().is_err(),
        "biometric unlock refused after enrollment loss"
    );
    assert!(
        mgr2.configure(LockChanges::default(), None).is_err(),
        "configure refused after enrollment loss"
    );
}

#[test]
fn deliberate_disable_clears_the_enrollment_anchor() {
    // Disabling via configure is NOT tampering: the anchor is cleared, so a
    // later start (even without a state file) reads as first run.
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let clock = Arc::new(ManualClock::new(T0));
    let anchor = Arc::new(MemoryEnrollmentAnchor::new());
    let store = Arc::new(FileLockStateStore::new(path.clone()));
    let biometric = Arc::new(MockBiometric::new(true, false));
    let mgr = AppLockManager::new(store, biometric, clock.clone(), anchor.clone())
        .unwrap_or_else(|e| panic!("manager init failed: {e}"));
    enable_with_password(&mgr, GOOD_PW);
    assert!(anchor.is_enrolled().unwrap_or(false));

    mgr.configure(
        LockChanges {
            enabled: Some(false),
            ..Default::default()
        },
        Some(Reauth::Password(Zeroizing::new(GOOD_PW.to_owned()))),
    )
    .unwrap_or_else(|e| panic!("disable failed: {e}"));
    assert!(!anchor.is_enrolled().unwrap_or(true), "anchor cleared");

    // A fresh manager over the disabled state is not fail-closed.
    let store2 = Arc::new(FileLockStateStore::new(path));
    let biometric2 = Arc::new(MockBiometric::new(true, false));
    let mgr2 = AppLockManager::new(store2, biometric2, clock, anchor)
        .unwrap_or_else(|e| panic!("manager reload failed: {e}"));
    assert!(!mgr2.enrollment_lost());
    assert!(!mgr2.is_locked());
}

#[test]
fn file_store_refuses_preexisting_symlink() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let target = dir.path().join("target.json");
    std::fs::write(
        &target,
        b"{\"password_hash\":null,\"enabled\":false,\"idle_minutes\":5,\"failed_attempts\":0,\"locked_until_epoch_ms\":0}",
    )
    .unwrap_or_else(|e| panic!("write target: {e}"));
    std::os::unix::fs::symlink(&target, &path).unwrap_or_else(|e| panic!("symlink: {e}"));

    let store = FileLockStateStore::new(path);
    assert!(
        store.load().is_err(),
        "load through a symlink must be refused"
    );
    assert!(
        store.save(&LockState::default()).is_err(),
        "save through a symlink must be refused"
    );
    assert!(
        store.is_initialized().is_err(),
        "is_initialized through a symlink must be refused"
    );
    // The link target must be untouched.
    let contents = std::fs::read(&target).unwrap_or_else(|e| panic!("read target: {e}"));
    assert!(contents.starts_with(b"{\"password_hash\":null"));
}

#[test]
fn interrupted_save_leaves_the_previous_state_intact() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let path = dir.path().join("lockstate.json");
    let store = FileLockStateStore::new(path.clone());

    let first = LockState {
        enabled: true,
        idle_minutes: 5,
        ..LockState::default()
    };
    store
        .save(&first)
        .unwrap_or_else(|e| panic!("first save: {e}"));

    // Make the directory read-only so the exclusive temp file cannot be
    // created: the save fails mid-flight, before the rename.
    let mut perms = std::fs::metadata(dir.path())
        .unwrap_or_else(|e| panic!("metadata: {e}"))
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(0o500);
    std::fs::set_permissions(dir.path(), perms).unwrap_or_else(|e| panic!("chmod: {e}"));

    let second = LockState {
        enabled: true,
        idle_minutes: 15,
        failed_attempts: 3,
        ..LockState::default()
    };
    let interrupted = store.save(&second);

    // Restore permissions before asserting.
    let mut perms = std::fs::metadata(dir.path())
        .unwrap_or_else(|e| panic!("metadata: {e}"))
        .permissions();
    perms.set_mode(0o700);
    std::fs::set_permissions(dir.path(), perms).unwrap_or_else(|e| panic!("chmod: {e}"));

    assert!(interrupted.is_err(), "save into read-only dir must fail");
    let loaded = store.load().unwrap_or_else(|e| panic!("load: {e}"));
    assert_eq!(
        loaded, first,
        "the previous state file must survive an interrupted save"
    );
}

#[test]
fn replacing_enrolled_state_with_disabled_file_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(FileLockStateStore::new(dir.path().join("lockstate.json")));
    store.save(&LockState::default()).expect("replacement");
    let anchor = Arc::new(MemoryEnrollmentAnchor::new());
    anchor.mark_enrolled().expect("enrolled");
    let manager = AppLockManager::new(
        store,
        Arc::new(MockBiometric::new(true, true)),
        Arc::new(ManualClock::new(T0)),
        anchor,
    )
    .expect("manager");
    assert!(manager.enrollment_lost());
    assert!(manager.is_locked());
    assert!(manager.unlock_with_biometrics().is_err());
}
