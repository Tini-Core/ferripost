//! Native `WKWebView` bridge with fail-closed content blocking.
//!
//! Two pieces live here:
//!
//! - [`compile_wk_content_rule_list`] compiles a `WKContentRuleList` JSON
//!   through `WKContentRuleListStore` and returns the retained rule list.
//!   WebKit's store is main-thread only, so the function fails closed with
//!   `Err(AppError::Unavailable)` off the main thread (which includes every
//!   libtest worker thread). The synchronous variant pumps the main run loop
//!   with a bounded timeout — it is intended for tests and startup only.
//!   Production UI callers should use
//!   [`compile_wk_content_rule_list_async`], which never spins a nested run
//!   loop.
//! - [`NativeWkWebViewBridge`] owns the fail-closed state machine around a
//!   native web view: HTML is only loaded once a rule list has been
//!   compiled, retained and activated, the compiled list is attached to the
//!   web view's `WKUserContentController` (both at mount time and when rules
//!   are activated on an already-mounted view), JavaScript is disabled on
//!   the configuration, an active overlay hides the web view, every
//!   non-`about:blank` navigation is cancelled and forwarded to a callback,
//!   and `unmount` blanks the web view and removes it from its superview.
//!
//! The bridge is confined to the main thread on macOS (the native web view
//! is not `Send`); the pure state (flags, config, callback) is platform
//! independent and unit-tested everywhere. The Objective-C FFI lives in the
//! [`macos`] submodule (`src/webview/macos.rs`).

use std::sync::Arc;

use ferripost_core::AppError;

#[cfg(target_os = "macos")]
use placement::uncovered;
pub use placement::{Placement, ViewRect};

mod placement;

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_web_kit::WKContentRuleList;

/// Callback for cancelled navigations: receives the target URL and a
/// machine-readable kind (`"link"`, `"form-submitted"`, `"reload"`, …).
pub type NavigationCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Intent for the content rules a web view should enforce.
///
/// The JSON itself is compiled separately via
/// [`compile_wk_content_rule_list`]; this config records what the caller
/// wants so the wiring layer can build the matching rule list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WkWebViewConfig {
    /// Whether remote (http/https) content may load at all.
    pub remote_allowed: bool,
    /// Whether known tracking endpoints should be blocked.
    pub strip_tracking: bool,
}

/// Compiles a `WKContentRuleList` from JSON and returns the retained list.
///
/// Returns `Ok(rule_list)` only when WebKit compiled the list with no error
/// and a non-nil rule list; every other outcome — malformed JSON, WebKit
/// failure, missing store, wrong thread, timeout — is
/// `Err(AppError::Unavailable)`.
///
/// Must be called on the main thread; off the main thread it fails closed
/// without touching WebKit.
///
/// This synchronous variant pumps the main run loop in bounded slices while
/// waiting for WebKit's completion handler. It is intended for tests and
/// one-shot startup compilation only; production UI callers should use
/// [`compile_wk_content_rule_list_async`] to avoid nested run-loop
/// re-entrancy.
#[cfg(target_os = "macos")]
pub fn compile_wk_content_rule_list(
    identifier: &str,
    json: &str,
) -> Result<Retained<WKContentRuleList>, AppError> {
    macos::compile(identifier, json)
}

/// Fail-closed stub off macOS: there is no WebKit store.
#[cfg(not(target_os = "macos"))]
pub fn compile_wk_content_rule_list(identifier: &str, json: &str) -> Result<(), AppError> {
    let _ = (identifier, json);
    Err(AppError::Unavailable)
}

/// Compiles a `WKContentRuleList` from JSON without blocking the caller.
///
/// The compilation runs through `WKContentRuleListStore` directly and
/// invokes `on_done` on whatever queue WebKit chooses — no nested run-loop
/// spin, so this is safe to call from production UI code on the main thread.
///
/// Must be called on the main thread; off the main thread it fails closed
/// with `Err(AppError::Unavailable)` without invoking `on_done`.
#[cfg(target_os = "macos")]
pub fn compile_wk_content_rule_list_async(
    identifier: &str,
    json: &str,
    on_done: impl FnOnce(Result<Retained<WKContentRuleList>, AppError>) + Send + 'static,
) -> Result<(), AppError> {
    macos::compile_async(identifier, json, on_done)
}

/// Fail-closed stub off macOS: there is no WebKit store.
#[cfg(not(target_os = "macos"))]
pub fn compile_wk_content_rule_list_async(
    identifier: &str,
    json: &str,
    on_done: impl FnOnce(Result<(), AppError>) + Send + 'static,
) -> Result<(), AppError> {
    let _ = (identifier, json, on_done);
    Err(AppError::Unavailable)
}

/// Fail-closed state machine around a native `WKWebView`.
///
/// Invariants:
///
/// - [`load_html`](Self::load_html) returns `Err(AppError::PolicyDenied)`
///   until a rule list has been compiled and activated through
///   [`compile_and_activate_rules`](Self::compile_and_activate_rules) — the
///   active flag can only be set by a successful WebKit compile whose
///   result is retained in the bridge.
/// - [`mount`](Self::mount) refuses to create a web view when no compiled
///   rule list is retained (`Err(AppError::PolicyDenied)`); otherwise the
///   retained list is attached to the configuration's
///   `WKUserContentController` before the `WKWebView` is constructed, and
///   JavaScript is disabled via `defaultWebpagePreferences`.
/// - [`set_overlay_active`](Self::set_overlay_active)`(true)` hides the
///   native web view (`setHidden(true)`); deactivating shows it again.
/// - [`unmount`](Self::unmount) blanks the web view
///   (`loadHTMLString("", nil)`) and removes it from its superview.
/// - Every navigation that is not `about:blank` is cancelled and forwarded
///   to the navigation callback.
pub struct NativeWkWebViewBridge {
    config: WkWebViewConfig,
    rules_active: bool,
    overlay_active: bool,
    on_navigation: Option<NavigationCallback>,
    #[cfg(target_os = "macos")]
    compiled_rules: Option<Retained<WKContentRuleList>>,
    #[cfg(target_os = "macos")]
    native: Option<macos::MountedWebView>,
}

impl NativeWkWebViewBridge {
    /// Creates an unmounted bridge with no active rules (fail-closed).
    pub fn new(config: WkWebViewConfig) -> Self {
        Self {
            config,
            rules_active: false,
            overlay_active: false,
            on_navigation: None,
            #[cfg(target_os = "macos")]
            compiled_rules: None,
            #[cfg(target_os = "macos")]
            native: None,
        }
    }

    /// The config this bridge was created with.
    pub fn config(&self) -> WkWebViewConfig {
        self.config
    }

    /// Whether a compiled rule list is currently active.
    pub fn rules_active(&self) -> bool {
        self.rules_active
    }

    /// Whether a compiled `WKContentRuleList` is retained by this bridge and
    /// ready to be attached to a web view.
    #[cfg(target_os = "macos")]
    pub fn has_compiled_rules(&self) -> bool {
        self.compiled_rules.is_some()
    }

    /// Fail-closed stub off macOS: no rule list can ever be compiled.
    #[cfg(not(target_os = "macos"))]
    pub fn has_compiled_rules(&self) -> bool {
        false
    }

    /// Compiles `json` under `identifier` and, only on success, retains the
    /// compiled rule list and marks it active. This is the only way to
    /// activate rules, so `load_html` can never run without a real WebKit
    /// compile behind it.
    ///
    /// When a web view is already mounted, the newly compiled list replaces
    /// any previously attached lists on its `WKUserContentController`.
    pub fn compile_and_activate_rules(
        &mut self,
        identifier: &str,
        json: &str,
    ) -> Result<(), AppError> {
        #[cfg(target_os = "macos")]
        {
            let rule_list = compile_wk_content_rule_list(identifier, json)?;
            self.compiled_rules = Some(rule_list);
            // If a web view is already mounted, swap the attached lists so
            // the new rules take effect immediately.
            if let (Some(mounted), Some(rules)) = (&self.native, &self.compiled_rules) {
                mounted.attach_rules(rules);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            compile_wk_content_rule_list(identifier, json)?;
        }
        self.rules_active = true;
        Ok(())
    }

    /// Deactivates the rule list; `load_html` fails closed again.
    pub fn deactivate_rules(&mut self) {
        self.rules_active = false;
    }

    /// Sets the callback for cancelled navigations. When a web view is
    /// mounted, its delegate is updated immediately.
    pub fn set_navigation_callback(&mut self, callback: Option<NavigationCallback>) {
        self.on_navigation = callback;
        #[cfg(target_os = "macos")]
        if let Some(mounted) = &self.native {
            mounted.set_delegate_callback(self.on_navigation.clone());
        }
    }

    /// Whether the overlay (which hides the web view) is active.
    pub fn overlay_active(&self) -> bool {
        self.overlay_active
    }

    /// Activates or deactivates the overlay. While active, the native web
    /// view is hidden; the flag is remembered so a later `mount` starts
    /// hidden as well.
    pub fn set_overlay_active(&mut self, active: bool) {
        self.overlay_active = active;
        #[cfg(target_os = "macos")]
        if let Some(mounted) = &self.native {
            mounted.set_hidden(active);
        }
    }

    /// Loads an HTML string into the web view.
    ///
    /// Fails closed with `Err(AppError::PolicyDenied)` when no rule list is
    /// active, and with `Err(AppError::Unavailable)` when no web view is
    /// mounted (or on non-macOS platforms).
    pub fn load_html(&self, srcdoc: &str) -> Result<(), AppError> {
        if !self.rules_active {
            return Err(AppError::PolicyDenied);
        }
        self.load_html_mounted(srcdoc)
    }

    /// Whether a native web view is currently mounted.
    pub fn is_mounted(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.native.is_some()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Puts the mounted web view where the interface wants it. Costs nothing
    /// when the placement did not change.
    ///
    /// Fails closed with `Err(AppError::Unavailable)` when no web view is
    /// mounted (or on non-macOS platforms).
    pub fn place(&self, placement: &Placement) -> Result<(), AppError> {
        #[cfg(target_os = "macos")]
        {
            let mounted = self.native.as_ref().ok_or(AppError::Unavailable)?;
            mounted.place(placement);
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = placement;
            Err(AppError::Unavailable)
        }
    }

    /// Whether the web view is still loading the document or its images.
    #[cfg(target_os = "macos")]
    pub fn is_loading(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(macos::MountedWebView::is_loading)
    }

    /// Fits the mail to the current width and tells its height. `None` when no web view
    /// is mounted or it can't tell.
    #[cfg(target_os = "macos")]
    pub fn content_height(&self) -> impl Future<Output = Option<f64>> + use<> {
        let (send, receive) = tokio::sync::oneshot::channel();
        if let Some(mounted) = &self.native {
            mounted.measure(send);
        }
        async move { receive.await.ok().flatten() }
    }

    /// A picture (TIFF) of a part of the mail, for the time in which the web
    /// view itself has to make room. `area` is relative to the mail.
    #[cfg(target_os = "macos")]
    pub fn snapshot(&self, area: ViewRect) -> impl Future<Output = Option<Vec<u8>>> + use<> {
        let (send, receive) = tokio::sync::oneshot::channel();
        if let Some(mounted) = &self.native {
            mounted.snapshot(area, send);
        }
        async move { receive.await.ok().flatten() }
    }

    /// Compile without pumping a nested AppKit run loop inside GPUI paint.
    #[cfg(target_os = "macos")]
    pub async fn prepare_before_mount(
        &mut self,
        identifier: &str,
        json: &str,
    ) -> Result<(), AppError> {
        if self.is_mounted() {
            return Err(AppError::InvalidInput);
        }
        let (send, receive) = tokio::sync::oneshot::channel();
        compile_wk_content_rule_list_async(identifier, json, move |rules| {
            let result = rules.and_then(|rules| {
                let mtm = objc2::MainThreadMarker::new().ok_or(AppError::Unavailable)?;
                Ok(dispatch2::MainThreadBound::new(rules, mtm))
            });
            let _ = send.send(result);
        })?;
        let rules = receive.await.map_err(|_| AppError::Unavailable)??;
        let mtm = objc2::MainThreadMarker::new().ok_or(AppError::Unavailable)?;
        self.compiled_rules = Some(rules.into_inner(mtm));
        self.rules_active = true;
        Ok(())
    }

    /// Borrow the live AppKit view only for the duration of this call.
    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    pub fn mount_in_window(
        &mut self,
        window: &impl raw_window_handle::HasWindowHandle,
    ) -> Result<(), AppError> {
        let mtm = objc2::MainThreadMarker::new().ok_or(AppError::Unavailable)?;
        let handle = window.window_handle().map_err(|_| AppError::Unavailable)?;
        let raw_window_handle::RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return Err(AppError::Unavailable);
        };
        // SAFETY: the borrowed AppKit handle guarantees a live NSView for
        // this scope. The marker above restricts access to the main thread.
        let parent = unsafe { raw.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
        self.mount(parent, mtm)
    }

    /// Mounts a native `WKWebView` into `parent`. Main thread only.
    ///
    /// Fails closed with `Err(AppError::PolicyDenied)` when no compiled rule
    /// list has been retained — a web view without content blocking must
    /// never be created. Otherwise the retained list is attached to the
    /// configuration's `WKUserContentController` and JavaScript is disabled
    /// before the `WKWebView` is constructed.
    ///
    /// The web view starts hidden when the overlay is active. Mounting twice
    /// without `unmount` is rejected with `Err(AppError::InvalidInput)`.
    #[cfg(target_os = "macos")]
    pub fn mount(
        &mut self,
        parent: &objc2_app_kit::NSView,
        mtm: objc2::MainThreadMarker,
    ) -> Result<(), AppError> {
        macos::mount(self, parent, mtm)
    }

    /// Blanks the web view and removes it from its superview. No-op when
    /// nothing is mounted.
    pub fn unmount(&mut self) {
        #[cfg(target_os = "macos")]
        macos::unmount(&mut self.native);
    }

    #[cfg(target_os = "macos")]
    fn load_html_mounted(&self, srcdoc: &str) -> Result<(), AppError> {
        match &self.native {
            Some(mounted) => {
                macos::load_html(mounted.webview(), srcdoc);
                Ok(())
            }
            None => Err(AppError::Unavailable),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn load_html_mounted(&self, srcdoc: &str) -> Result<(), AppError> {
        let _ = srcdoc;
        Err(AppError::Unavailable)
    }
}

impl Drop for NativeWkWebViewBridge {
    fn drop(&mut self) {
        // Never leave a live web view behind in a view hierarchy.
        self.unmount();
    }
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> WkWebViewConfig {
        WkWebViewConfig {
            remote_allowed: false,
            strip_tracking: true,
        }
    }

    #[test]
    fn load_html_fails_closed_before_rules_are_installed() {
        let bridge = NativeWkWebViewBridge::new(config());
        assert!(!bridge.rules_active());
        let result = bridge.load_html("<p>hello</p>");
        assert!(
            matches!(result, Err(AppError::PolicyDenied)),
            "load_html must fail closed before rules are active, got {result:?}"
        );
    }

    #[test]
    fn rules_can_be_deactivated_again() {
        let mut bridge = NativeWkWebViewBridge::new(config());
        bridge.deactivate_rules();
        assert!(!bridge.rules_active());
        assert!(matches!(
            bridge.load_html("<p>hello</p>"),
            Err(AppError::PolicyDenied)
        ));
    }

    #[test]
    fn overlay_flag_is_tracked() {
        let mut bridge = NativeWkWebViewBridge::new(config());
        assert!(!bridge.overlay_active());
        bridge.set_overlay_active(true);
        assert!(bridge.overlay_active());
        bridge.set_overlay_active(false);
        assert!(!bridge.overlay_active());
    }

    #[test]
    fn config_is_returned() {
        let bridge = NativeWkWebViewBridge::new(config());
        assert_eq!(bridge.config(), config());
    }

    #[test]
    fn unmount_and_drop_without_mount_are_clean() {
        let mut bridge = NativeWkWebViewBridge::new(config());
        assert!(!bridge.is_mounted());
        bridge.unmount();
        assert!(!bridge.is_mounted());
        drop(bridge);
    }

    #[test]
    fn placing_fails_closed_when_not_mounted() {
        let bridge = NativeWkWebViewBridge::new(config());
        assert!(matches!(
            bridge.place(&Placement::default()),
            Err(AppError::Unavailable)
        ));
    }

    #[test]
    fn no_compiled_rules_initially() {
        let bridge = NativeWkWebViewBridge::new(config());
        assert!(!bridge.has_compiled_rules());
    }

    #[test]
    fn compile_fails_closed_off_main_thread() {
        #[cfg(target_os = "macos")]
        if objc2::MainThreadMarker::new().is_some() {
            // On the main thread the real compile path runs; covered by the
            // harness-less main-thread test target instead.
            return;
        }
        let result = compile_wk_content_rule_list("ferripost-test-offmain", "[]");
        assert!(
            matches!(result, Err(AppError::Unavailable)),
            "off the main thread compilation must fail closed, got {result:?}"
        );
    }

    #[test]
    fn activate_rules_fails_closed_when_compile_fails() {
        // Off the main thread (all libtest workers) the compile always fails,
        // so activation must not happen.
        #[cfg(target_os = "macos")]
        if objc2::MainThreadMarker::new().is_some() {
            return;
        }
        let mut bridge = NativeWkWebViewBridge::new(config());
        let result = bridge.compile_and_activate_rules("ferripost-test-offmain", "[]");
        assert!(matches!(result, Err(AppError::Unavailable)));
        assert!(!bridge.rules_active());
        assert!(!bridge.has_compiled_rules());
        assert!(matches!(
            bridge.load_html("<p>hello</p>"),
            Err(AppError::PolicyDenied)
        ));
    }
}
