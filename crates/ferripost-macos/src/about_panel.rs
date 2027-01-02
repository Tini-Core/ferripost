//! The standard "About" window of macOS (`NSApplication`).

/// What the window says below the icon and the name of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About<'a> {
    pub version: &'a str,
    pub description: &'a str,
    /// The text of a link and where it leads.
    pub link: (&'a str, &'a str),
    pub copyright: &'a str,
}

/// Shows the window, or brings it to the front if it is open. `false` if there
/// is none: on another system or away from the main thread.
pub fn show(about: &About) -> bool {
    #[cfg(target_os = "macos")]
    return macos::show(about);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = about;
        false
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread as _, MainThreadMarker};
    use objc2_app_kit::{
        NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion,
        NSAboutPanelOptionCredits, NSAboutPanelOptionKey, NSAboutPanelOptionVersion, NSApplication,
        NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSLinkAttributeName,
        NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSTextAlignment,
    };
    use objc2_foundation::{
        NSDictionary, NSMutableAttributedString, NSRange, NSString, NSURL, ns_string,
    };

    use super::About;

    pub(super) fn show(about: &About) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let credits = credits(about);
        let version = NSString::from_str(about.version);
        let copyright = NSString::from_str(about.copyright);
        // SAFETY: constants of AppKit that exist since macOS 10.13.
        #[allow(unsafe_code)]
        let keys: [&NSAboutPanelOptionKey; 5] = unsafe {
            [
                NSAboutPanelOptionApplicationName,
                NSAboutPanelOptionApplicationVersion,
                // The build number in brackets. It equals the version.
                NSAboutPanelOptionVersion,
                NSAboutPanelOptionCredits,
                // Has no constant in AppKit, only this documented name.
                ns_string!("Copyright"),
            ]
        };
        let values: [&AnyObject; 5] = [
            ns_string!("Ferripost"),
            &version,
            ns_string!(""),
            &credits,
            &copyright,
        ];
        let options = NSDictionary::from_slices(&keys, &values);
        // SAFETY: every value has the type that AppKit documents for its key.
        #[allow(unsafe_code)]
        unsafe {
            NSApplication::sharedApplication(mtm).orderFrontStandardAboutPanelWithOptions(&options);
        }
        true
    }

    /// The description and the link below it, in the small font of the window.
    fn credits(about: &About) -> objc2::rc::Retained<NSMutableAttributedString> {
        let (label, address) = about.link;
        let description = NSString::from_str(&format!("{}\n", about.description));
        let label = NSString::from_str(label);
        let text = NSMutableAttributedString::initWithString(
            NSMutableAttributedString::alloc(),
            &description.stringByAppendingString(&label),
        );
        let all = NSRange::new(0, text.length());
        let centered = NSMutableParagraphStyle::new();
        centered.setAlignment(NSTextAlignment::Center);
        let font = NSFont::systemFontOfSize(NSFont::smallSystemFontSize());
        // SAFETY: each attribute gets a value of its documented type, and both
        // ranges lie within the text.
        #[allow(unsafe_code)]
        unsafe {
            text.addAttribute_value_range(NSParagraphStyleAttributeName, &centered, all);
            text.addAttribute_value_range(NSFontAttributeName, &font, all);
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::labelColor(),
                all,
            );
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) {
                let link = NSRange::new(description.length(), label.length());
                text.addAttribute_value_range(NSLinkAttributeName, &url, link);
            }
        }
        text
    }
}
