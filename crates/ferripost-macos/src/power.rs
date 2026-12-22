//! How busy the computer and its user are. Background work that can wait asks
//! here first.

use std::time::Duration;

/// Whether the computer runs on its battery right now. Background work that
/// can wait slows down then. Unknown counts as plugged in.
pub fn on_battery() -> bool {
    #[cfg(target_os = "macos")]
    {
        /// `kIOPSTimeRemainingUnlimited`: plugged in, or no battery at all.
        const UNLIMITED: f64 = -2.0;

        #[allow(unsafe_code)]
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOPSGetTimeRemainingEstimate() -> f64;
        }

        // SAFETY: the function takes nothing, returns a plain number and may
        // be called from any thread.
        #[allow(unsafe_code)]
        let remaining = unsafe { IOPSGetTimeRemainingEstimate() };
        remaining != UNLIMITED
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Whether the user saves energy or the computer is so hot that it slows itself
/// down. Unknown counts as no.
pub fn is_strained() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSProcessInfo, NSProcessInfoThermalState};

        let info = NSProcessInfo::processInfo();
        info.isLowPowerModeEnabled()
            || info.thermalState().0 >= NSProcessInfoThermalState::Serious.0
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// How long ago someone last used the keyboard, mouse or trackpad, in any app.
/// `None` where this is unknown.
pub fn since_last_input() -> Option<Duration> {
    #[cfg(target_os = "macos")]
    {
        /// `kCGEventSourceStateCombinedSessionState`
        const THIS_SESSION: i32 = 0;
        /// `kCGAnyInputEventType`
        const ANY_INPUT: u32 = u32::MAX;

        #[allow(unsafe_code)]
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
        }

        // SAFETY: the function takes two plain numbers, returns one, keeps no
        // reference and may be called from any thread. It tells only the time,
        // not what was typed, and needs no permission.
        #[allow(unsafe_code)]
        let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(THIS_SESSION, ANY_INPUT) };
        Duration::try_from_secs_f64(seconds).ok()
    }
    #[cfg(not(target_os = "macos"))]
    None
}
