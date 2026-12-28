//! How busy the computer and its user are. Background work that can wait asks
//! here first. The app itself asks here not to be slowed down.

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

/// As long as this lives, macOS doesn't slow the app down while none of its
/// windows can be seen (App Nap), nor end it on its own because it has none.
/// The computer still goes to sleep as usual. Does nothing on other systems.
pub struct FullSpeed {
    #[cfg(target_os = "macos")]
    _activity:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
}

impl FullSpeed {
    pub fn keep() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            _activity: {
                use objc2_foundation::{NSActivityOptions, NSProcessInfo, ns_string};

                NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                    NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                    ns_string!("Receives mail and sends it on time"),
                )
            },
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for FullSpeed {
    fn drop(&mut self) {
        // SAFETY: the object comes from `beginActivityWithOptions:reason:` and
        // is ended once.
        #[allow(unsafe_code)]
        unsafe {
            objc2_foundation::NSProcessInfo::processInfo().endActivity(&self._activity);
        }
    }
}
