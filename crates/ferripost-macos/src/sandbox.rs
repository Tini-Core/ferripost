//! Shuts this process off from the rest of the computer, before it opens a
//! file from a stranger.

use ferripost_core::AppError;

/// From here on this process cannot open files, use the network or start
/// programs. What it has open already stays usable. There is no way back.
/// Anywhere but on macOS this does nothing.
pub fn shut_off() -> Result<(), AppError> {
    #[cfg(target_os = "macos")]
    {
        /// Only asking for its own memory use stays allowed.
        const PROFILE: &std::ffi::CStr =
            c"(version 1)(deny default)(allow process-info* (target self))";

        #[allow(unsafe_code)]
        unsafe extern "C" {
            fn sandbox_init(
                profile: *const libc::c_char,
                flags: u64,
                error: *mut *mut libc::c_char,
            ) -> libc::c_int;
        }

        let mut error = std::ptr::null_mut();
        // SAFETY: the profile is a valid C string, 0 says that it is the text
        // of a profile, and `error` is a valid place for one pointer. The
        // message behind it is not read; the process ends soon, so it needs
        // not be freed.
        #[allow(unsafe_code)]
        let result = unsafe { sandbox_init(PROFILE.as_ptr(), 0, &mut error) };
        if result != 0 {
            return Err(AppError::Unavailable);
        }
    }
    Ok(())
}
