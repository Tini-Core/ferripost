//! Shows a file in Quick Look, the preview of macOS that Finder and Mail use.
//!
//! Quick Look draws files in sandboxed processes of the system, so this app
//! never opens a file from a stranger itself.

use std::path::Path;

use ferripost_core::AppError;

/// The window that shows a preview. There is one per app.
pub trait PreviewPanel {
    /// Shows the file in place of the last one.
    fn show(&self, file: &Path) -> Result<(), AppError>;
    /// Whether the user still sees this file.
    fn shows(&self, file: &Path) -> bool;
    fn close(&self);
}

/// The panel of macOS. Main thread only; anywhere else it shows nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct QuickLook;

#[cfg(not(target_os = "macos"))]
impl PreviewPanel for QuickLook {
    fn show(&self, _file: &Path) -> Result<(), AppError> {
        Err(AppError::Unavailable)
    }

    fn shows(&self, _file: &Path) -> bool {
        false
    }

    fn close(&self) {}
}

#[cfg(target_os = "macos")]
impl PreviewPanel for QuickLook {
    fn show(&self, file: &Path) -> Result<(), AppError> {
        macos::show(file)
    }

    fn shows(&self, file: &Path) -> bool {
        macos::shows(file)
    }

    fn close(&self) {
        macos::close();
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::{OnceCell, RefCell};
    use std::path::{Path, PathBuf};

    use ferripost_core::AppError;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2::{
        DefinedClass, MainThreadMarker, MainThreadOnly, Message as _, define_class, msg_send,
    };
    use objc2_app_kit::{NSApplication, NSResponder};
    use objc2_foundation::{NSInteger, NSURL};
    use objc2_quick_look_ui::{QLPreviewItem, QLPreviewPanel, QLPreviewPanelDataSource};

    thread_local! {
        /// Lives as long as the app, because the panel and the window refer to
        /// it without keeping it alive.
        static CONTROLLER: OnceCell<Retained<Controller>> = const { OnceCell::new() };
    }

    define_class!(
        // SAFETY: `NSResponder` allows subclassing, no method of it is
        // overridden, and the class does not implement `Drop`.
        #[unsafe(super(NSResponder))]
        #[thread_kind = MainThreadOnly]
        #[ivars = RefCell<Option<PathBuf>>]
        struct Controller;

        unsafe impl NSObjectProtocol for Controller {}

        /// The panel asks everything behind the main window for these three
        /// methods to find out who controls it.
        impl Controller {
            #[unsafe(method(acceptsPreviewPanelControl:))]
            fn accepts(&self, _panel: Option<&QLPreviewPanel>) -> bool {
                self.ivars().borrow().is_some()
            }

            #[unsafe(method(beginPreviewPanelControl:))]
            fn begin(&self, panel: Option<&QLPreviewPanel>) {
                if let Some(panel) = panel {
                    // SAFETY: the controller is never freed, see `CONTROLLER`.
                    #[allow(unsafe_code)]
                    unsafe {
                        panel.setDataSource(Some(ProtocolObject::from_ref(self)));
                    }
                }
            }

            #[unsafe(method(endPreviewPanelControl:))]
            fn end(&self, panel: Option<&QLPreviewPanel>) {
                if let Some(panel) = panel {
                    // SAFETY: the panel allows to have no data source.
                    #[allow(unsafe_code)]
                    unsafe {
                        panel.setDataSource(None);
                    }
                }
            }
        }

        // SAFETY: the methods have the types that the protocol asks for.
        unsafe impl QLPreviewPanelDataSource for Controller {
            #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
            #[allow(non_snake_case)]
            fn numberOfPreviewItemsInPreviewPanel(&self, _panel: Option<&QLPreviewPanel>) -> NSInteger {
                NSInteger::from(self.ivars().borrow().is_some())
            }

            #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
            #[allow(non_snake_case)]
            fn previewPanel_previewItemAtIndex(
                &self,
                _panel: Option<&QLPreviewPanel>,
                _index: NSInteger,
            ) -> Option<Retained<ProtocolObject<dyn QLPreviewItem>>> {
                let file = self.ivars().borrow();
                let url = file.as_ref().and_then(NSURL::from_file_path);
                url.map(ProtocolObject::from_retained)
            }
        }
    );

    impl Controller {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(RefCell::new(None));
            // SAFETY: `NSResponder` is set up with a plain `init`.
            #[allow(unsafe_code)]
            unsafe {
                msg_send![super(this), init]
            }
        }

        /// Puts itself behind the window of the app, where the panel looks for
        /// it. The window may be a new one since the last time.
        fn follow_window(&self, mtm: MainThreadMarker) -> Result<(), AppError> {
            let window = NSApplication::sharedApplication(mtm)
                .windows()
                .iter()
                .find(|window| window.canBecomeMainWindow())
                .ok_or(AppError::Unavailable)?;
            // SAFETY: called on the main thread. What came behind the window
            // still does, and the controller is never freed.
            #[allow(unsafe_code)]
            unsafe {
                let next = window.nextResponder();
                if next.as_deref() != Some(&**self) {
                    self.setNextResponder(next.as_deref());
                    window.setNextResponder(Some(self));
                }
            }
            Ok(())
        }
    }

    fn controller(mtm: MainThreadMarker) -> Retained<Controller> {
        CONTROLLER.with(|cell| cell.get_or_init(|| Controller::new(mtm)).retain())
    }

    /// The panel, if it was ever needed.
    fn panel(mtm: MainThreadMarker) -> Option<Retained<QLPreviewPanel>> {
        // SAFETY: called on the main thread.
        #[allow(unsafe_code)]
        unsafe {
            QLPreviewPanel::sharedPreviewPanelExists(mtm)
                .then(|| QLPreviewPanel::sharedPreviewPanel(mtm))
                .flatten()
        }
    }

    pub(super) fn show(file: &Path) -> Result<(), AppError> {
        let mtm = MainThreadMarker::new().ok_or(AppError::Unavailable)?;
        let controller = controller(mtm);
        controller.follow_window(mtm)?;
        controller.ivars().replace(Some(file.to_owned()));
        // SAFETY: called on the main thread.
        #[allow(unsafe_code)]
        let panel =
            unsafe { QLPreviewPanel::sharedPreviewPanel(mtm) }.ok_or(AppError::Unavailable)?;
        panel.makeKeyAndOrderFront(None);
        // SAFETY: called on the main thread, and the controller is never freed.
        #[allow(unsafe_code)]
        unsafe {
            panel.updateController();
            // While another app is in front there is no main window, so the
            // panel finds nobody and would stay empty.
            if panel.dataSource().is_none() {
                panel.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
            }
            panel.reloadData();
        }
        Ok(())
    }

    pub(super) fn shows(file: &Path) -> bool {
        MainThreadMarker::new().is_some_and(|mtm| {
            controller(mtm).ivars().borrow().as_deref() == Some(file)
                && panel(mtm).is_some_and(|panel| panel.isVisible())
        })
    }

    pub(super) fn close() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if let Some(panel) = panel(mtm).filter(|panel| panel.isVisible()) {
            panel.orderOut(None);
        }
        controller(mtm).ivars().replace(None);
    }
}
