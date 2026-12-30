//! Shows real files in the preview of macOS.
//!
//! The panel is main-thread only, so this target has its own `main` like
//! `webview_main_thread`. Off macOS it does nothing.

fn main() {
    #[cfg(target_os = "macos")]
    macos::check();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::Path;

    use ferripost_macos::quick_look::{PreviewPanel as _, QuickLook};
    use objc2::{MainThreadMarker, MainThreadOnly as _};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};
    use objc2_quick_look_ui::{QLPreviewItem as _, QLPreviewPanel};

    fn let_pass(seconds: f64) {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
    }

    /// The name of the file that the panel has.
    #[allow(unsafe_code)]
    fn name(mtm: MainThreadMarker) -> Option<String> {
        // SAFETY: called on the main thread.
        let url = unsafe {
            QLPreviewPanel::sharedPreviewPanel(mtm)?
                .currentPreviewItem()?
                .previewItemURL()?
        };
        Some(url.lastPathComponent()?.to_string())
    }

    pub(super) fn check() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.finishLaunching();
        let dir = tempfile::tempdir().expect("dir");
        let file = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, name).expect("file");
            path
        };
        let (first, second) = (file("first.txt"), file("second.txt"));
        assert!(QuickLook.show(&first).is_err(), "there is no window yet");
        assert!(!QuickLook.shows(&first));

        let style = NSWindowStyleMask::Titled;
        let frame = NSRect::new(NSPoint::new(100., 100.), NSSize::new(900., 600.));
        // SAFETY: a plain window that is not freed when it closes.
        #[allow(unsafe_code)]
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.makeKeyAndOrderFront(None);
        let_pass(0.5);

        let shows = |path: &Path, other: &Path| {
            QuickLook.show(path).expect("shown");
            let_pass(1.);
            let expected = path.file_name().and_then(|name| name.to_str());
            assert_eq!(name(mtm).as_deref(), expected);
            assert!(QuickLook.shows(path));
            assert!(!QuickLook.shows(other));
        };
        shows(&first, &second);
        shows(&second, &first);
        QuickLook.close();
        let_pass(1.);
        assert!(!QuickLook.shows(&second));
        shows(&first, &second);
        println!("quick_look_main_thread: passed");
    }
}
