//! Opens the "About" window of macOS and reads what it says.
//!
//! The window is main-thread only, so this target has its own `main` like
//! `webview_main_thread`. Off macOS it does nothing.

fn main() {
    #[cfg(target_os = "macos")]
    macos::check();
}

#[cfg(target_os = "macos")]
mod macos {
    use ferripost_macos::about_panel::{About, show};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSTextField, NSTextView, NSView};
    use objc2_foundation::{NSDate, NSRunLoop};

    /// All text in a view and the views inside it.
    fn texts(view: &NSView, found: &mut Vec<String>) {
        if let Some(field) = view.downcast_ref::<NSTextField>() {
            found.push(field.stringValue().to_string());
        } else if let Some(text) = view.downcast_ref::<NSTextView>() {
            found.push(text.string().to_string());
        }
        for inner in view.subviews() {
            texts(&inner, found);
        }
    }

    pub(super) fn check() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.finishLaunching();
        let about = About {
            version: "12.3.4",
            description: "Mail für alle",
            link: ("Source code", "https://example.invalid/source"),
            copyright: "© Example",
        };
        assert!(show(&about));
        assert!(show(&about), "a second click");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.5));

        let open: Vec<_> = app.windows().iter().filter(|w| w.isVisible()).collect();
        assert_eq!(open.len(), 1, "one window, also after the second click");
        let mut found = Vec::new();
        texts(&open[0].contentView().expect("content"), &mut found);
        let all = found.join("\n");
        for part in [
            "Ferripost",
            "12.3.4",
            "Mail für alle",
            "Source code",
            "© Example",
        ] {
            assert!(all.contains(part), "{part} is missing in {found:?}");
        }
        assert!(!all.contains("()"), "empty brackets in {found:?}");
        println!("The About window says {found:?}");
    }
}
