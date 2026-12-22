//! Native notification delivery via `UNUserNotificationCenter`.
//!
//! [`MacOsNotificationSink`] posts user notifications through the
//! `UserNotifications` framework. It fails closed: in unbundled binaries
//! (like `cargo test` or `cargo run`) the bundle-identifier check returns
//! `false` and `deliver`/`request_authorization` return
//! `Err(AppError::Unavailable)` — calling
//! `+ [UNUserNotificationCenter currentNotificationCenter]` in an unbundled
//! process would raise an Objective-C `NSInternalInconsistencyException`
//! and abort the process, so the check always runs first.
//!
//! In bundled apps the sink additionally:
//!
//! - Installs a retained `UNUserNotificationCenterDelegate` that presents
//!   notifications as banner + list + sound even while Ferripost is frontmost
//!   (without a delegate the system silently drops them).
//! - `request_authorization` asks the user for alert/sound/badge
//!   permission and reports the grant result.
//! - `deliver` passes a real completion handler to
//!   `addNotificationRequest:withCompletionHandler:` and surfaces macOS
//!   errors instead of silently succeeding.
//!
//! [`RecordingNotificationSink`] is a small in-memory test double that
//! records every delivered notification.

use std::sync::Mutex;

use ferripost_core::AppError;

/// One native notification to deliver.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeNotification {
    /// Stable identifier; delivering the same id twice replaces the first.
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    /// Play the default sound. Without it the notification is silent.
    pub sound: bool,
    /// The text of a button on the notification.
    pub button: Option<String>,
}

/// Receives the id of a notification that the user clicked and whether it was
/// its button, on any thread.
pub type ClickHandler = Box<dyn Fn(&str, bool) + Send + Sync>;

/// A destination for native notifications.
pub trait NotificationSink: Send + Sync {
    /// Whether delivery can work at all right now (platform + bundling).
    fn is_available(&self) -> bool;
    /// Request permission before resolving lock-sensitive notification content.
    fn authorize(&self) -> Result<(), AppError> {
        Ok(())
    }
    fn deliver(&self, notification: &NativeNotification) -> Result<(), AppError>;
    /// The number on the Dock icon; zero removes it.
    fn set_badge(&self, _count: u32) {}
    /// Called for every click from now on. Only the first handler counts.
    fn on_click(&self, _handler: ClickHandler) {}
}

/// In-memory test double: records every delivered notification in order.
#[derive(Debug, Default)]
pub struct RecordingNotificationSink {
    delivered: Mutex<Vec<NativeNotification>>,
}

impl RecordingNotificationSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a snapshot of everything delivered so far, in order.
    pub fn delivered(&self) -> Vec<NativeNotification> {
        match self.delivered.lock() {
            Ok(guard) => guard.clone(),
            // A poisoned lock means a previous deliver panicked mid-push;
            // fail closed rather than pretend the record is intact.
            Err(_) => Vec::new(),
        }
    }
}

impl NotificationSink for RecordingNotificationSink {
    fn is_available(&self) -> bool {
        true
    }

    fn deliver(&self, notification: &NativeNotification) -> Result<(), AppError> {
        match self.delivered.lock() {
            Ok(mut guard) => {
                guard.push(notification.clone());
                Ok(())
            }
            Err(_) => Err(AppError::Unavailable),
        }
    }
}

/// `UNUserNotificationCenter` backing. Available only in bundled macOS apps.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsNotificationSink;

impl MacOsNotificationSink {
    pub fn new() -> Self {
        Self
    }

    /// Asks the user for notification permission (alert, sound, badge).
    ///
    /// Returns `Ok(true)` when the user granted authorization, `Ok(false)`
    /// when denied. Fails closed with `Err(AppError::Unavailable)` when
    /// notifications are not available (unbundled binary, non-macOS) or
    /// when the system does not answer within the bounded timeout.
    pub fn request_authorization(&self) -> Result<bool, AppError> {
        // Fail closed before any UserNotifications FFI call: in unbundled
        // binaries the center would raise an exception and abort the process.
        if !self.is_available() {
            return Err(AppError::Unavailable);
        }
        imp::request_authorization()
    }
}

impl NotificationSink for MacOsNotificationSink {
    fn is_available(&self) -> bool {
        imp::is_available()
    }

    fn authorize(&self) -> Result<(), AppError> {
        if self.request_authorization()? {
            Ok(())
        } else {
            Err(AppError::PolicyDenied)
        }
    }

    fn deliver(&self, notification: &NativeNotification) -> Result<(), AppError> {
        // Fail closed before any UserNotifications FFI call: in unbundled
        // binaries the center would raise an exception and abort the process.
        if !self.is_available() {
            return Err(AppError::Unavailable);
        }
        imp::deliver(notification)
    }

    fn set_badge(&self, count: u32) {
        if self.is_available() {
            imp::set_badge(count);
        }
    }

    fn on_click(&self, handler: ClickHandler) {
        if self.is_available() {
            imp::on_click(handler);
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::OnceLock;
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;

    use block2::{DynBlock, RcBlock};
    use ferripost_core::AppError;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, define_class, msg_send};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSSet, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
        UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    use super::{ClickHandler, NativeNotification};

    /// Upper bound for the authorization response.
    const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
    /// Upper bound for one delivery completion.
    const DELIVER_TIMEOUT: Duration = Duration::from_secs(5);

    /// Whether the running binary is a bundled app. `NSBundle::mainBundle`
    /// and `bundleIdentifier` are plain getters and safe to call anywhere;
    /// unbundled binaries (test runners, CLI tools) get `nil` here.
    fn is_bundled() -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    pub(super) fn is_available() -> bool {
        is_bundled()
    }

    // --------------------------------------------------------------
    // Presentation delegate: show banners even while frontmost
    // --------------------------------------------------------------

    define_class!(
        // SAFETY: the superclass `NSObject` has no subclassing requirements;
        // the class has no ivars and does not implement `Drop`. Delegate
        // callbacks arrive on arbitrary system queues, so the class is
        // `AnyThread` (the default) rather than `MainThreadOnly`.
        #[unsafe(super(NSObject))]
        struct NotificationCenterDelegate;

        unsafe impl NSObjectProtocol for NotificationCenterDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for NotificationCenterDelegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            #[allow(non_snake_case)]
            fn userNotificationCenter_willPresentNotification_withCompletionHandler(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                // Present as banner + notification-center list + sound even
                // while Ferripost is the frontmost app.
                let options = UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound;
                completion_handler.call((options,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            #[allow(non_snake_case)]
            fn userNotificationCenter_didReceiveNotificationResponse_withCompletionHandler(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                completion_handler: &DynBlock<dyn Fn()>,
            ) {
                if let Some(handler) = CLICK_HANDLER.get() {
                    let id = response.notification().request().identifier();
                    let button = response.actionIdentifier().to_string() == BUTTON;
                    handler(&id.to_string(), button);
                }
                completion_handler.call(());
            }
        }
    );

    impl NotificationCenterDelegate {
        #[allow(unsafe_code)]
        fn new() -> Retained<Self> {
            // SAFETY: `alloc` + `init` is the standard `NSObject`
            // construction pattern; the class has no ivars and does not
            // override `init`.
            unsafe { msg_send![Self::alloc(), init] }
        }
    }

    /// Identifies the button in the answer and its category.
    const BUTTON: &str = "ferripost.button";

    /// macOS takes the buttons of a notification from a registered category.
    fn add_button(content: &UNMutableNotificationContent, title: &str) {
        let id = NSString::from_str(BUTTON);
        let action = UNNotificationAction::actionWithIdentifier_title_options(
            &id,
            &NSString::from_str(title),
            UNNotificationActionOptions::Foreground,
        );
        let category =
            UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                &id,
                &NSArray::from_retained_slice(&[action]),
                &NSArray::new(),
                UNNotificationCategoryOptions::empty(),
            );
        UNUserNotificationCenter::currentNotificationCenter()
            .setNotificationCategories(&NSSet::from_retained_slice(&[category]));
        content.setCategoryIdentifier(&id);
    }

    static CLICK_HANDLER: OnceLock<ClickHandler> = OnceLock::new();

    /// Installed at start, so a click that launches the app arrives too.
    pub(super) fn on_click(handler: ClickHandler) {
        if CLICK_HANDLER.set(handler).is_ok() {
            ensure_delegate_installed();
        }
    }

    pub(super) fn set_badge(count: u32) {
        let count = isize::try_from(count).unwrap_or(isize::MAX);
        UNUserNotificationCenter::currentNotificationCenter()
            .setBadgeCount_withCompletionHandler(count, None);
    }

    /// The process-wide retained presentation delegate. The center's
    /// `delegate` property is weak, so the delegate must be retained here
    /// for as long as notifications may be delivered.
    static DELEGATE: OnceLock<Retained<NotificationCenterDelegate>> = OnceLock::new();

    /// Installs the presentation delegate on the shared notification
    /// center. Must only be called after `is_bundled()` returned `true` —
    /// `currentNotificationCenter` raises an Objective-C exception in
    /// unbundled binaries.
    fn ensure_delegate_installed() {
        DELEGATE.get_or_init(|| {
            let delegate = NotificationCenterDelegate::new();
            let center = UNUserNotificationCenter::currentNotificationCenter();
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            delegate
        });
    }

    // --------------------------------------------------------------
    // Authorization
    // --------------------------------------------------------------

    pub(super) fn request_authorization() -> Result<bool, AppError> {
        // Re-check so this function is sound regardless of call order.
        if !is_bundled() {
            return Err(AppError::Unavailable);
        }
        ensure_delegate_installed();

        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (tx, rx) = sync_channel::<bool>(1);
        // The completion runs on an arbitrary system queue; its only
        // capture is a `SyncSender<bool>`, which is `Send`.
        let completion: RcBlock<dyn Fn(Bool, *mut NSError)> =
            RcBlock::new(move |granted: Bool, _error: *mut NSError| {
                let _ = tx.send(granted.as_bool());
            });
        let options = UNAuthorizationOptions::Alert
            | UNAuthorizationOptions::Sound
            | UNAuthorizationOptions::Badge;
        let block: &DynBlock<dyn Fn(Bool, *mut NSError)> = &completion;
        center.requestAuthorizationWithOptions_completionHandler(options, block);

        match rx.recv_timeout(AUTH_TIMEOUT) {
            Ok(granted) => Ok(granted),
            Err(_) => Err(AppError::Unavailable),
        }
    }

    // --------------------------------------------------------------
    // Delivery
    // --------------------------------------------------------------

    pub(super) fn deliver(notification: &NativeNotification) -> Result<(), AppError> {
        // The caller checked `is_available()` first; re-check here so this
        // function is sound regardless of call order.
        if !is_bundled() {
            return Err(AppError::Unavailable);
        }
        ensure_delegate_installed();

        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notification.title));
        content.setBody(&NSString::from_str(&notification.body));
        if let Some(subtitle) = &notification.subtitle {
            content.setSubtitle(&NSString::from_str(subtitle));
        }
        if let Some(title) = &notification.button {
            add_button(&content, title);
        }
        if notification.sound {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }

        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification.id),
            &content,
            None,
        );

        deliver_request(&request)
    }

    fn deliver_request(request: &UNNotificationRequest) -> Result<(), AppError> {
        // `+currentNotificationCenter` raises an Objective-C
        // NSInternalInconsistencyException (aborting the process) in
        // unbundled binaries; the caller guaranteed a bundled app by
        // re-checking `is_bundled()` above.
        let center = UNUserNotificationCenter::currentNotificationCenter();

        // A real completion handler: macOS reports delivery errors through
        // it, and silently dropping them would fake success.
        let (tx, rx) = sync_channel::<bool>(1);
        let completion: RcBlock<dyn Fn(*mut NSError)> = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(error.is_null());
        });
        let block: &DynBlock<dyn Fn(*mut NSError)> = &completion;
        center.addNotificationRequest_withCompletionHandler(request, Some(block));

        match rx.recv_timeout(DELIVER_TIMEOUT) {
            Ok(true) => Ok(()),
            // macOS reported an NSError, or the channel disconnected.
            Ok(false) | Err(_) => Err(AppError::Unavailable),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use ferripost_core::AppError;

    use super::{ClickHandler, NativeNotification};

    pub(super) fn is_available() -> bool {
        false
    }

    pub(super) fn request_authorization() -> Result<bool, AppError> {
        Err(AppError::Unavailable)
    }

    pub(super) fn deliver(_notification: &NativeNotification) -> Result<(), AppError> {
        Err(AppError::Unavailable)
    }

    pub(super) fn set_badge(_count: u32) {}

    pub(super) fn on_click(_handler: ClickHandler) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str) -> NativeNotification {
        NativeNotification {
            id: id.to_string(),
            title: "Ferripost".to_string(),
            sound: true,
            subtitle: None,
            button: None,
            body: "New mail arrived".to_string(),
        }
    }

    #[test]
    fn recording_sink_records_in_order() {
        let sink = RecordingNotificationSink::new();
        assert!(sink.is_available());
        assert_eq!(sink.delivered(), Vec::new());

        sink.deliver(&sample("a"))
            .unwrap_or_else(|err| panic!("deliver: {err}"));
        sink.deliver(&sample("b"))
            .unwrap_or_else(|err| panic!("deliver: {err}"));

        assert_eq!(sink.delivered(), vec![sample("a"), sample("b")]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sink_fails_closed_in_unbundled_test_binary() {
        // `cargo test` binaries are unbundled, so the bundle-identifier check
        // must report unavailable and deliver must error cleanly — calling
        // UNUserNotificationCenter here would abort the process.
        let sink = MacOsNotificationSink::new();
        assert!(
            !sink.is_available(),
            "unbundled test binary must not report notifications as available"
        );
        let result = sink.deliver(&sample("x"));
        assert!(
            matches!(result, Err(AppError::Unavailable)),
            "deliver must fail closed, got {result:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn request_authorization_fails_closed_in_unbundled_test_binary() {
        // Must return a clean error without crashing — calling
        // UNUserNotificationCenter here would abort the process.
        let sink = MacOsNotificationSink::new();
        let result = sink.request_authorization();
        assert!(
            matches!(result, Err(AppError::Unavailable)),
            "request_authorization must fail closed, got {result:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn macos_sink_fails_closed_off_macos() {
        let sink = MacOsNotificationSink::new();
        assert!(!sink.is_available());
        assert!(matches!(
            sink.deliver(&sample("x")),
            Err(AppError::Unavailable)
        ));
        assert!(matches!(
            sink.request_authorization(),
            Err(AppError::Unavailable)
        ));
    }
}
