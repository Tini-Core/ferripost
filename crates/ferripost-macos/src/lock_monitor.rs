//! macOS sleep & screen-lock notifications.
//!
//! [`SystemLockMonitor`] invokes a callback when the Mac is about to sleep,
//! when its screens fall asleep, or when the screen is locked, so the app can
//! lock itself before sensitive mail is exposed on an unattended machine.
//!
//! The monitor fails closed: on platforms without these notifications
//! [`SystemLockMonitor::start`] returns `Err(AppError::Unavailable)` instead
//! of pretending to watch. Dropping the monitor deactivates the callback and
//! removes every observer from its notification center, so no observer ever
//! leaks and no callback fires after drop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ferripost_core::AppError;

/// State shared between the monitor, its OS observer blocks and the test
/// hooks: the callback plus a liveness flag that `Drop` clears first, so a
/// notification racing with teardown can never fire the callback afterwards.
struct Shared {
    on_lock: Arc<dyn Fn() + Send + Sync>,
    active: AtomicBool,
}

impl Shared {
    // Off macOS no monitor can be constructed (start fails closed), so the
    // constructor is only exercised on macOS.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn new(on_lock: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            on_lock,
            active: AtomicBool::new(true),
        }
    }

    /// Runs the callback unless the monitor has been dropped. This is the
    /// single entry point both the OS observers and the test hooks use.
    fn fire(&self) {
        if self.active.load(Ordering::SeqCst) {
            (self.on_lock)();
        }
    }
}

/// Cloneable handle that fires the monitor's callback through the same path
/// the OS observers use.
///
/// Obtained via [`SystemLockMonitor::hooks`]; used by tests to simulate
/// sleep/screen-lock events without waiting for real ones. Triggering after
/// the monitor was dropped is a no-op.
#[derive(Clone)]
pub struct SystemLockHooks {
    shared: Arc<Shared>,
}

impl SystemLockHooks {
    /// Simulates one sleep/screen-lock event. No-op once the monitor that
    /// created this handle has been dropped.
    pub fn trigger(&self) {
        self.shared.fire();
    }
}

/// Watches macOS sleep and screen-lock notifications.
///
/// On macOS the monitor registers block observers on:
///
/// 1. `-[NSWorkspace notificationCenter]` for
///    `NSWorkspaceWillSleepNotification` and
///    `NSWorkspaceScreensDidSleepNotification`,
/// 2. `NSDistributedNotificationCenter` for `com.apple.screenIsLocked`.
///
/// The observer blocks run on whatever thread posts the notification, so the
/// callback must be `Send + Sync`. The monitor itself is confined to the
/// thread that created it (the observer tokens are not `Send`); create and
/// drop it on the same thread.
pub struct SystemLockMonitor {
    hooks: SystemLockHooks,
    #[cfg(target_os = "macos")]
    observers: Vec<macos::ObserverToken>,
}

impl SystemLockMonitor {
    /// Starts monitoring. `on_lock` runs on the posting thread for every
    /// sleep/screen-lock event until the monitor is dropped.
    ///
    /// Fails closed with `Err(AppError::Unavailable)` on platforms without
    /// macOS notification centers.
    #[cfg(target_os = "macos")]
    pub fn start(on_lock: Arc<dyn Fn() + Send + Sync>) -> Result<Self, AppError> {
        let shared = Arc::new(Shared::new(on_lock));
        let observers = macos::register(&shared);
        Ok(Self {
            hooks: SystemLockHooks { shared },
            observers,
        })
    }

    /// Fail-closed stub off macOS: no sleep/screen-lock notifications exist.
    #[cfg(not(target_os = "macos"))]
    pub fn start(on_lock: Arc<dyn Fn() + Send + Sync>) -> Result<Self, AppError> {
        let _ = on_lock;
        Err(AppError::Unavailable)
    }

    /// Returns a cloneable handle that fires the callback through the same
    /// path as the OS observers. Primarily for tests.
    pub fn hooks(&self) -> SystemLockHooks {
        self.hooks.clone()
    }

    /// Simulates one sleep/screen-lock event. No-op after drop.
    pub fn trigger_for_test(&self) {
        self.hooks.trigger();
    }
}

impl Drop for SystemLockMonitor {
    fn drop(&mut self) {
        // Deactivate first: a notification racing with teardown must not
        // fire the callback after drop has begun.
        self.hooks.shared.active.store(false, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        macos::remove_all(&mut self.observers);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceScreensDidSleepNotification, NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationName,
        NSString,
    };

    use super::Shared;

    /// Distributed notification posted by the login window on screen lock.
    const SCREEN_LOCKED_NOTIFICATION: &str = "com.apple.screenIsLocked";

    /// Which notification center an observer token was registered on.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(super) enum ObserverCenter {
        Workspace,
        Distributed,
    }

    /// One registered block observer plus the center it belongs to, so
    /// `Drop` can remove it from exactly the right center.
    pub(super) struct ObserverToken {
        center: ObserverCenter,
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    /// The two `NSWorkspace` sleep notifications (extern statics).
    #[allow(unsafe_code)]
    fn workspace_sleep_notifications() -> [&'static NSNotificationName; 2] {
        // SAFETY: these are read-only `extern "C"` statics exported by AppKit;
        // sharing the reference is sound.
        unsafe {
            [
                NSWorkspaceWillSleepNotification,
                NSWorkspaceScreensDidSleepNotification,
            ]
        }
    }

    /// Registers one block observer on `center` for `name`.
    #[allow(unsafe_code)]
    fn add_observer(
        center: &NSNotificationCenter,
        center_kind: ObserverCenter,
        name: &NSNotificationName,
        shared: &Arc<Shared>,
    ) -> ObserverToken {
        let shared = Arc::clone(shared);
        // With `queue: nil` the block runs on the posting thread; its only
        // capture is `Arc<Shared>`, which is `Send + Sync`.
        let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
            shared.fire();
        });
        // SAFETY: `addObserverForName:object:queue:usingBlock:` is called with
        // a valid notification name, no object filter, no queue and a block
        // whose captures are `Send`; the returned token is retained here and
        // passed to `removeObserver:` when the monitor drops.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };
        ObserverToken {
            center: center_kind,
            token,
        }
    }

    /// Registers all sleep/screen-lock observers and returns their tokens.
    pub(super) fn register(shared: &Arc<Shared>) -> Vec<ObserverToken> {
        let mut tokens = Vec::with_capacity(3);

        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        for name in workspace_sleep_notifications() {
            tokens.push(add_observer(
                &workspace_center,
                ObserverCenter::Workspace,
                name,
                shared,
            ));
        }

        let distributed_center = NSDistributedNotificationCenter::defaultCenter();
        let lock_name = NSString::from_str(SCREEN_LOCKED_NOTIFICATION);
        // `NSDistributedNotificationCenter` derefs to `NSNotificationCenter`,
        // so the same block-based registration applies.
        tokens.push(add_observer(
            &distributed_center,
            ObserverCenter::Distributed,
            &lock_name,
            shared,
        ));

        tokens
    }

    /// Removes every observer token from its notification center.
    #[allow(unsafe_code)]
    pub(super) fn remove_all(tokens: &mut Vec<ObserverToken>) {
        for ObserverToken { center, token } in tokens.drain(..) {
            let observer: &AnyObject = AsRef::as_ref(&*token);
            match center {
                ObserverCenter::Workspace => {
                    let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
                    // SAFETY: `observer` is the exact token returned by
                    // `addObserverForName:...` on this center, removed once.
                    unsafe { workspace_center.removeObserver(observer) };
                }
                ObserverCenter::Distributed => {
                    let distributed_center = NSDistributedNotificationCenter::defaultCenter();
                    // SAFETY: same argument as above, for the distributed center.
                    unsafe { distributed_center.removeObserver(observer) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    #[cfg(target_os = "macos")]
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn callback_fires_on_trigger_and_stops_after_drop() {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let monitor = SystemLockMonitor::start(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }))
        .unwrap_or_else(|err| panic!("start must succeed on macOS: {err}"));

        let hooks = monitor.hooks();
        monitor.trigger_for_test();
        hooks.trigger();
        assert_eq!(count.load(Ordering::SeqCst), 2);

        drop(monitor);
        // After drop the shared state is inactive: late events are no-ops.
        hooks.trigger();
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn drop_without_events_is_clean() {
        let monitor = SystemLockMonitor::start(Arc::new(|| {})).unwrap_or_else(|err| {
            panic!("start must succeed on macOS: {err}");
        });
        drop(monitor);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn fails_closed_off_macos() {
        let result = SystemLockMonitor::start(Arc::new(|| {}));
        assert!(matches!(result, Err(AppError::Unavailable)));
    }
}
