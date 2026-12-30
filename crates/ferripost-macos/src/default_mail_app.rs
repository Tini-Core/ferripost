//! The app that macOS opens for a click on a mail address (`NSWorkspace`).

use ferripost_core::AppError;

/// Whether this app is the default mail app. `None` if it can't be, because it
/// runs without its bundle or on another system.
pub fn is_this() -> Option<bool> {
    #[cfg(target_os = "macos")]
    return macos::is_this();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Asks to make this app the default mail app. macOS then asks the user.
/// `answered` gets whether it was done, on any thread.
pub fn ask_to_become(answered: impl Fn(bool) + Send + 'static) -> Result<(), AppError> {
    #[cfg(target_os = "macos")]
    return macos::ask_to_become(answered);
    #[cfg(not(target_os = "macos"))]
    {
        drop(answered);
        Err(AppError::Unavailable)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use ferripost_core::AppError;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSError, NSURL, ns_string};

    pub(super) fn is_this() -> Option<bool> {
        let this = NSBundle::mainBundle().bundleIdentifier()?;
        let link = NSURL::URLWithString(ns_string!("mailto:"))?;
        let default = NSWorkspace::sharedWorkspace()
            .URLForApplicationToOpenURL(&link)
            .and_then(|app| NSBundle::bundleWithURL(&app))
            .and_then(|app| app.bundleIdentifier());
        Some(default.is_some_and(|default| default.isEqualToString(&this)))
    }

    pub(super) fn ask_to_become(answered: impl Fn(bool) + Send + 'static) -> Result<(), AppError> {
        let bundle = NSBundle::mainBundle();
        // Without a bundle macOS would register the folder of the program.
        if bundle.bundleIdentifier().is_none() {
            return Err(AppError::Unavailable);
        }
        // The block may run on another queue. It only holds `answered`, which
        // is `Send`.
        let done = RcBlock::new(move |error: *mut NSError| answered(error.is_null()));
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                &bundle.bundleURL(),
                ns_string!("mailto"),
                Some(&done),
            );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_without_a_bundle_never_becomes_the_default() {
        assert_eq!(is_this(), None);
        let asked = ask_to_become(|_| panic!("macOS was asked"));
        assert_eq!(asked, Err(AppError::Unavailable));
    }
}
