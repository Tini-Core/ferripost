//! Where the computer takes its power from.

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
