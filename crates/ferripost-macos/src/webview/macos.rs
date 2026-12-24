//! macOS FFI behind [`super::NativeWkWebViewBridge`]: rule-list compilation
//! through `WKContentRuleListStore`, the fail-closed `WKNavigationDelegate`
//! subclass, and web-view mounting. Every `unsafe` block carries a SAFETY
//! comment; the safe wrappers in the parent module are the only public API.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use ferripost_core::AppError;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSEvent, NSImage, NSView};
use objc2_core_graphics::{CGMutablePath, CGPath};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSError, NSNumber, NSObject, NSPoint, NSRect, NSRunLoop,
    NSRunLoopMode, NSSize, NSString,
};
use objc2_quartz_core::CAShapeLayer;
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKNavigationType, WKSnapshotConfiguration,
    WKUserContentController, WKWebView, WKWebViewConfiguration, WKWebpagePreferences,
};

use tokio::sync::oneshot;

use super::{NativeWkWebViewBridge, NavigationCallback, Placement, ViewRect, uncovered};

/// Fits the mail to the view and answers its height.
const MEASURE: &str = include_str!("measure.js");
/// Upper bound for one rule-list compile.
const COMPILE_TIMEOUT: Duration = Duration::from_secs(5);
/// Run-loop slice pumped per wait iteration.
const RUN_LOOP_SLICE: Duration = Duration::from_millis(50);

/// A mounted web view, the frame that cuts it to what is on the screen, and
/// the delegate that must stay retained (the web view holds it weakly).
pub(super) struct MountedWebView {
    clip: Retained<ClipView>,
    webview: Retained<MailWebView>,
    delegate: Retained<NavigationDelegate>,
    placement: RefCell<Placement>,
}

impl MountedWebView {
    pub(super) fn webview(&self) -> &WKWebView {
        &self.webview
    }

    pub(super) fn set_delegate_callback(&self, callback: Option<NavigationCallback>) {
        self.delegate.set_callback(callback);
    }

    pub(super) fn set_hidden(&self, hidden: bool) {
        self.clip.setHidden(hidden);
    }

    #[allow(unsafe_code)]
    pub(super) fn is_loading(&self) -> bool {
        // SAFETY: plain getter on a live, main-thread confined web view.
        unsafe { self.webview.isLoading() }
    }

    /// Moves the web view. GPUI measures from the top left of the window,
    /// AppKit from the bottom left of the parent view.
    pub(super) fn place(&self, placement: &Placement) {
        let parent_height = self
            .parent()
            .map_or(0., |parent| parent.bounds().size.height);
        let frame = from_top_left(placement.visible, parent_height);
        if *self.placement.borrow() == *placement && self.clip.frame() == frame {
            return;
        }
        self.clip.setFrame(frame);
        let height = placement.visible.height;
        self.webview.setFrame(from_top_left(
            placement.content.relative_to(placement.visible),
            height,
        ));
        self.clip.set_covers(placement);
        *self.placement.borrow_mut() = placement.clone();
    }

    #[allow(unsafe_code)]
    fn parent(&self) -> Option<Retained<NSView>> {
        // SAFETY: getter on a live view, on the main thread.
        unsafe { self.clip.superview() }
    }

    /// Fits the mail to its width and asks for the height. The script runs in a world of its
    /// own: the mail itself can never run any.
    #[allow(unsafe_code)]
    pub(super) fn measure(&self, send: oneshot::Sender<Option<f64>>) {
        let send = Cell::new(Some(send));
        let done: RcBlock<dyn Fn(*mut AnyObject, *mut NSError)> =
            RcBlock::new(move |value: *mut AnyObject, _: *mut NSError| {
                // SAFETY: WebKit hands over nil or a live object, valid for
                // the duration of this block.
                let height = unsafe { value.as_ref() }
                    .and_then(|value| value.downcast_ref::<NSNumber>())
                    .map(NSNumber::doubleValue);
                if let Some(send) = send.take() {
                    let _ = send.send(height);
                }
            });
        let script = NSString::from_str(MEASURE);
        let mtm = self.clip.mtm();
        // SAFETY: main thread by type; the script and the block are valid and
        // WebKit calls the block on the main thread.
        unsafe {
            self.webview
                .evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                    &script,
                    None,
                    &WKContentWorld::defaultClientWorld(mtm),
                    Some(&done),
                );
        }
    }

    /// Asks for a picture of `area`, measured from the top left of the mail.
    #[allow(unsafe_code)]
    pub(super) fn snapshot(&self, area: ViewRect, send: oneshot::Sender<Option<Vec<u8>>>) {
        let send = Cell::new(Some(send));
        let done: RcBlock<dyn Fn(*mut NSImage, *mut NSError)> =
            RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
                // SAFETY: WebKit hands over nil or a live image, valid for
                // the duration of this block.
                let picture = unsafe { image.as_ref() }
                    .and_then(NSImage::TIFFRepresentation)
                    .map(|data| data.to_vec());
                if let Some(send) = send.take() {
                    let _ = send.send(picture);
                }
            });
        // SAFETY: main thread by type; a web view counts from its top left,
        // like `area`. The block is called on the main thread.
        unsafe {
            let config = WKSnapshotConfiguration::new(self.clip.mtm());
            config.setRect(ns_rect(area));
            self.webview
                .takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
        }
    }

    /// Replaces all content rule lists on the web view's
    /// `WKUserContentController` with `rule_list`.
    #[allow(unsafe_code)]
    pub(super) fn attach_rules(&self, rule_list: &WKContentRuleList) {
        // SAFETY: the web view is main-thread confined by type; the
        // configuration and its user content controller are valid objects.
        unsafe {
            let controller = self.webview.configuration().userContentController();
            controller.removeAllContentRuleLists();
            controller.addContentRuleList(rule_list);
        }
    }
}

fn ns_rect(rect: ViewRect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.x, rect.y),
        NSSize::new(rect.width, rect.height),
    )
}

/// Turns a rectangle counted from the top into one counted from the bottom.
fn from_top_left(rect: ViewRect, parent_height: f64) -> NSRect {
    ns_rect(ViewRect {
        y: parent_height - rect.y - rect.height,
        ..rect
    })
}

// ------------------------------------------------------------------
// Views
// ------------------------------------------------------------------

#[derive(Default)]
struct ClipIvars {
    /// Places where something of the interface lies on top of the mail, in
    /// the coordinates of the clip view.
    covers: RefCell<Vec<NSRect>>,
    /// A click anywhere belongs to the interface, because a menu is open.
    clicks_blocked: Cell<bool>,
}

define_class!(
    // SAFETY: `NSView` allows subclassing; the overridden method keeps its
    // contract and the class does not implement `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ClipIvars]
    struct ClipView;

    impl ClipView {
        /// Lets clicks through to the interface where it covers the mail.
        #[unsafe(method(hitTest:))]
        #[allow(unsafe_code)]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            let origin = self.frame().origin;
            let inside = |rect: &NSRect| {
                let (x, y) = (point.x - origin.x, point.y - origin.y);
                x >= rect.origin.x
                    && y >= rect.origin.y
                    && x < rect.origin.x + rect.size.width
                    && y < rect.origin.y + rect.size.height
            };
            if self.ivars().clicks_blocked.get()
                || self.ivars().covers.borrow().iter().any(inside)
            {
                return std::ptr::null_mut();
            }
            // SAFETY: calls the implementation of the superclass.
            unsafe { msg_send![super(self), hitTest: point] }
        }
    }
);

impl ClipView {
    #[allow(unsafe_code)]
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ClipIvars::default());
        // SAFETY: designated initializer of `NSView`; the ivars are set.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        this.setWantsLayer(true);
        this.setClipsToBounds(true);
        this
    }

    /// Cuts holes where the interface lies on top. GPUI draws below every
    /// native view, so its menus and notices would be hidden otherwise.
    #[allow(unsafe_code)]
    fn set_covers(&self, placement: &Placement) {
        let bounds = ViewRect {
            x: 0.,
            y: 0.,
            ..placement.visible
        };
        let covers: Vec<ViewRect> = placement
            .covers
            .iter()
            .map(|cover| cover.relative_to(placement.visible))
            .collect();
        self.ivars().clicks_blocked.set(placement.clicks_blocked);
        *self.ivars().covers.borrow_mut() = covers
            .iter()
            .map(|cover| from_top_left(*cover, bounds.height))
            .collect();
        let Some(layer) = self.layer() else {
            return;
        };
        let mask = (!covers.is_empty()).then(|| {
            let path = CGMutablePath::new();
            for part in uncovered(bounds, &covers) {
                // SAFETY: a valid path; a null transform means none.
                unsafe {
                    CGMutablePath::add_rect(
                        Some(&path),
                        std::ptr::null(),
                        from_top_left(part, bounds.height),
                    );
                }
            }
            let mask = CAShapeLayer::new();
            let path: &CGPath = &path;
            mask.setPath(Some(path));
            mask
        });
        // SAFETY: the mask is new and has no parent layer.
        unsafe { layer.setMask(mask.as_deref().map(|mask| &**mask)) };
    }
}

define_class!(
    // SAFETY: `WKWebView` allows subclassing; the overridden method keeps its
    // contract and the class does not implement `Drop`.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    struct MailWebView;

    impl MailWebView {
        /// The mail is as high as its content, so up and down belong to the
        /// list around it. Wide mails still move sideways.
        #[unsafe(method(scrollWheel:))]
        #[allow(unsafe_code)]
        fn scroll_wheel(&self, event: &NSEvent) {
            if event.scrollingDeltaX().abs() > event.scrollingDeltaY().abs() {
                // SAFETY: calls the implementation of the superclass.
                let () = unsafe { msg_send![super(self), scrollWheel: event] };
                return;
            }
            // SAFETY: getter on a live view, on the main thread.
            if let Some(next) = unsafe { self.nextResponder() } {
                next.scrollWheel(event);
            }
        }
    }
);

impl MailWebView {
    #[allow(unsafe_code)]
    fn new(mtm: MainThreadMarker, configuration: &WKWebViewConfiguration) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: designated initializer of `WKWebView` with a valid
        // configuration.
        unsafe {
            msg_send![
                super(this),
                initWithFrame: NSRect::ZERO,
                configuration: configuration,
            ]
        }
    }
}

// ------------------------------------------------------------------
// Rule-list compilation
// ------------------------------------------------------------------

/// Compiles on the main thread, pumping the run loop while waiting.
///
/// Returns the retained `WKContentRuleList` on success. This synchronous
/// variant spins a bounded nested run loop and is intended for tests and
/// one-shot startup only; production UI callers should use
/// [`compile_async`].
pub(super) fn compile(
    identifier: &str,
    json: &str,
) -> Result<Retained<WKContentRuleList>, AppError> {
    // `WKContentRuleListStore` is main-thread only; libtest workers are
    // not the main thread, so fail closed there instead of calling WebKit.
    let mtm = MainThreadMarker::new().ok_or(AppError::Unavailable)?;
    let store = default_store(mtm).ok_or(AppError::Unavailable)?;

    let (tx, rx) = sync_channel::<Result<Retained<WKContentRuleList>, AppError>>(1);
    let identifier_ns = NSString::from_str(identifier);
    let json_ns = NSString::from_str(json);
    // The completion may run on any queue WebKit chooses; its only
    // capture is a `SyncSender`, which is `Send`.
    let completion: RcBlock<dyn Fn(*mut WKContentRuleList, *mut NSError)> = RcBlock::new(
        move |rule_list: *mut WKContentRuleList, error: *mut NSError| {
            let result = rule_list_from_completion(rule_list, error);
            let _ = tx.send(result);
        },
    );

    start_compile(&store, &identifier_ns, &json_ns, &completion);
    wait_for_compile(&rx)
}

/// Compiles on the main thread without blocking: the completion handler
/// invokes `on_done` on whatever queue WebKit chooses. No nested run-loop
/// spin, so this is safe for production UI code.
pub(super) fn compile_async(
    identifier: &str,
    json: &str,
    on_done: impl FnOnce(Result<Retained<WKContentRuleList>, AppError>) + Send + 'static,
) -> Result<(), AppError> {
    let mtm = MainThreadMarker::new().ok_or(AppError::Unavailable)?;
    let store = default_store(mtm).ok_or(AppError::Unavailable)?;

    let identifier_ns = NSString::from_str(identifier);
    let json_ns = NSString::from_str(json);
    // `RcBlock` requires an `Fn` closure, but `on_done` is `FnOnce`. Park
    // it in a `Mutex<Option<…>>` so the block can take it out exactly once
    // when WebKit invokes the completion.
    let on_done = std::sync::Mutex::new(Some(on_done));
    // The completion may run on any queue WebKit chooses; its captures
    // (`Mutex<Option<…>>` of a `Send` closure) are `Send`.
    let completion: RcBlock<dyn Fn(*mut WKContentRuleList, *mut NSError)> = RcBlock::new(
        move |rule_list: *mut WKContentRuleList, error: *mut NSError| {
            let result = rule_list_from_completion(rule_list, error);
            if let Ok(mut guard) = on_done.lock()
                && let Some(cb) = guard.take()
            {
                cb(result);
            }
        },
    );

    start_compile(&store, &identifier_ns, &json_ns, &completion);
    Ok(())
}

/// Converts WebKit's completion-handler out-parameters into a `Result`.
///
/// Success means: no error AND a non-nil rule list. The rule list pointer
/// is +0 (block parameters are not retained), so it is retained here.
#[allow(unsafe_code)]
fn rule_list_from_completion(
    rule_list: *mut WKContentRuleList,
    error: *mut NSError,
) -> Result<Retained<WKContentRuleList>, AppError> {
    if !error.is_null() || rule_list.is_null() {
        return Err(AppError::Unavailable);
    }
    // SAFETY: WebKit guarantees a valid, live `WKContentRuleList` object
    // pointer on successful compilation; `Retained::retain` takes a +1
    // reference so the list stays alive after the completion handler
    // returns.
    unsafe { Retained::retain(rule_list) }.ok_or(AppError::Unavailable)
}

#[allow(unsafe_code)]
fn default_store(mtm: MainThreadMarker) -> Option<Retained<WKContentRuleListStore>> {
    // SAFETY: `mtm` proves the current thread is the main thread, which
    // is exactly what `+defaultStore` requires.
    unsafe { WKContentRuleListStore::defaultStore(mtm) }
}

#[allow(unsafe_code)]
fn start_compile(
    store: &WKContentRuleListStore,
    identifier: &NSString,
    json: &NSString,
    completion: &RcBlock<dyn Fn(*mut WKContentRuleList, *mut NSError)>,
) {
    let block: &DynBlock<dyn Fn(*mut WKContentRuleList, *mut NSError)> = completion;
    // SAFETY: the store was obtained on the main thread (see
    // `default_store`); identifier and JSON are valid strings; the
    // completion block's only captures are `Send`, so invoking it from any
    // queue is sound.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(identifier),
            Some(json),
            Some(block),
        )
    };
}

/// Waits for the compile result, pumping the main run loop in bounded
/// slices so a main-queue completion can fire. Times out fail-closed.
///
/// This nested run-loop spin is the re-entrancy risk the async variant
/// avoids; it is kept only for the synchronous test/startup path.
fn wait_for_compile(
    rx: &Receiver<Result<Retained<WKContentRuleList>, AppError>>,
) -> Result<Retained<WKContentRuleList>, AppError> {
    let deadline = Instant::now() + COMPILE_TIMEOUT;
    let run_loop = NSRunLoop::mainRunLoop();
    loop {
        match rx.try_recv() {
            Ok(result) => return result,
            Err(TryRecvError::Disconnected) => return Err(AppError::Unavailable),
            Err(TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            return Err(AppError::Unavailable);
        }
        pump_run_loop(&run_loop);
        // The run loop returns immediately when it has no sources; sleep
        // briefly so the wait never busy-spins.
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn pump_run_loop(run_loop: &NSRunLoop) {
    let slice = NSDate::dateWithTimeIntervalSinceNow(RUN_LOOP_SLICE.as_secs_f64());
    let _ = run_loop.runMode_beforeDate(default_run_loop_mode(), &slice);
}

#[allow(unsafe_code)]
fn default_run_loop_mode() -> &'static NSRunLoopMode {
    // SAFETY: read-only `extern "C"` static exported by Foundation.
    unsafe { NSDefaultRunLoopMode }
}

// ------------------------------------------------------------------
// Navigation delegate (fail-closed: cancel everything but about:blank)
// ------------------------------------------------------------------

struct DelegateIvars {
    on_navigation: RefCell<Option<NavigationCallback>>,
}

define_class!(
    // SAFETY: the superclass `NSObject` has no subclassing requirements;
    // the class is main-thread only (matching `WKNavigationDelegate`)
    // and does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl WKNavigationDelegate for NavigationDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        #[allow(non_snake_case)]
        fn webView_decidePolicyForNavigationAction_decisionHandler(
            &self,
            _web_view: &WKWebView,
            navigation_action: &WKNavigationAction,
            decision_handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let url = action_url(navigation_action).unwrap_or_default();
            // Fail closed: only the srcdoc origin (`about:blank`) may
            // navigate; everything else is cancelled and forwarded.
            if url.is_empty() || url.starts_with("about:blank") {
                decision_handler.call((WKNavigationActionPolicy::Allow,));
                return;
            }
            let kind = action_kind(navigation_action);
            // Clone the `Arc` out of the `RefCell` before invoking the
            // callback: holding the borrow across a user callback would
            // panic with `BorrowMutError` if the callback re-enters
            // `set_callback` (e.g. by triggering another navigation).
            let callback = self.ivars().on_navigation.borrow().clone();
            if let Some(cb) = callback {
                cb(&url, kind);
            }
            decision_handler.call((WKNavigationActionPolicy::Cancel,));
        }
    }
);

impl NavigationDelegate {
    #[allow(unsafe_code)]
    fn new(mtm: MainThreadMarker, on_navigation: Option<NavigationCallback>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            on_navigation: RefCell::new(on_navigation),
        });
        // SAFETY: `init` is `NSObject`'s designated initializer and the
        // ivars were fully initialized above.
        unsafe { msg_send![super(this), init] }
    }

    /// Replaces the navigation callback after mounting.
    pub(super) fn set_callback(&self, callback: Option<NavigationCallback>) {
        *self.ivars().on_navigation.borrow_mut() = callback;
    }
}

/// Absolute URL of a navigation action, if any.
#[allow(unsafe_code)]
fn action_url(action: &WKNavigationAction) -> Option<String> {
    // SAFETY: `request` is a read-only getter on a valid
    // `WKNavigationAction` that WebKit passes to the delegate on the main
    // thread; the returned request is retained.
    let request = unsafe { action.request() };
    request
        .URL()
        .and_then(|url| url.absoluteString())
        .map(|s| s.to_string())
}

/// Machine-readable kind of a navigation action.
#[allow(unsafe_code)]
fn action_kind(action: &WKNavigationAction) -> &'static str {
    // SAFETY: read-only getter on a valid `WKNavigationAction`.
    match unsafe { action.navigationType() } {
        WKNavigationType::LinkActivated => "link",
        WKNavigationType::FormSubmitted => "form-submitted",
        WKNavigationType::BackForward => "back-forward",
        WKNavigationType::Reload => "reload",
        WKNavigationType::FormResubmitted => "form-resubmitted",
        _ => "other",
    }
}

// ------------------------------------------------------------------
// Mounting / loading / unmounting
// ------------------------------------------------------------------

/// Attaches `rule_list` to `controller`, replacing any existing lists.
#[allow(unsafe_code)]
fn attach_rules_to_controller(controller: &WKUserContentController, rule_list: &WKContentRuleList) {
    // SAFETY: both objects are valid and main-thread confined; removing all
    // lists before adding ensures exactly one rule set is active.
    unsafe {
        controller.removeAllContentRuleLists();
        controller.addContentRuleList(rule_list);
    }
}

/// Disables JavaScript on the configuration's default webpage preferences.
#[allow(unsafe_code)]
fn disable_javascript(configuration: &WKWebViewConfiguration) {
    // SAFETY: the configuration is a valid, main-thread-confined object;
    // `defaultWebpagePreferences` returns a retained preferences object and
    // `setAllowsContentJavaScript:` is a plain setter (macOS 11+).
    unsafe {
        let preferences: Retained<WKWebpagePreferences> = configuration.defaultWebpagePreferences();
        preferences.setAllowsContentJavaScript(false);
    }
}

#[allow(unsafe_code)]
pub(super) fn mount(
    bridge: &mut NativeWkWebViewBridge,
    parent: &NSView,
    mtm: MainThreadMarker,
) -> Result<(), AppError> {
    if bridge.native.is_some() {
        return Err(AppError::InvalidInput);
    }

    // Fail closed: never create a web view without content blocking. The
    // retained rule list is attached to the configuration before the
    // WKWebView is constructed, so there is no window where content could
    // load unfiltered.
    let rule_list = bridge
        .compiled_rules
        .as_ref()
        .ok_or(AppError::PolicyDenied)?;

    // SAFETY: `mtm` proves the main thread; the configuration is a fresh
    // valid object.
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };

    disable_javascript(&configuration);

    // SAFETY: `userContentController` returns a retained, valid controller
    // on the main-thread-confined configuration.
    let controller = unsafe { configuration.userContentController() };
    attach_rules_to_controller(&controller, rule_list);

    let webview = MailWebView::new(mtm, &configuration);

    let delegate = NavigationDelegate::new(mtm, bridge.on_navigation.clone());
    // SAFETY: the delegate is retained by `MountedWebView` below (the
    // property is weak) and conforms to `WKNavigationDelegate`.
    unsafe {
        webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    }

    let clip = ClipView::new(mtm);
    clip.addSubview(&webview);
    clip.setHidden(bridge.overlay_active);
    parent.addSubview(&clip);

    bridge.native = Some(MountedWebView {
        clip,
        webview,
        delegate,
        placement: RefCell::default(),
    });
    Ok(())
}

/// Loads HTML into a mounted web view. Callers guarantee the main thread
/// (the web view is not `Send`) and active rules.
#[allow(unsafe_code)]
pub(super) fn load_html(webview: &WKWebView, srcdoc: &str) {
    let html = NSString::from_str(srcdoc);
    // SAFETY: the web view is main-thread confined by type; a nil base
    // URL is valid for srcdoc-style content.
    let _ = unsafe { webview.loadHTMLString_baseURL(&html, None) };
}

/// Blanks the web view and removes it from its superview.
#[allow(unsafe_code)]
pub(super) fn unmount(native: &mut Option<MountedWebView>) {
    if let Some(mounted) = native.take() {
        let empty = NSString::from_str("");
        // SAFETY: main-thread confined web view; clearing content before
        // removal is the fail-closed teardown order.
        let _ = unsafe { mounted.webview.loadHTMLString_baseURL(&empty, None) };
        mounted.clip.removeFromSuperview();
    }
}
