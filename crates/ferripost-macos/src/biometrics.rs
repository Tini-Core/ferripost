//! Touch ID biometric authentication via the `LocalAuthentication` framework.
//!
//! [`LocalAuthBiometrics`] implements [`ferripost_security::BiometricAuth`] so
//! the app-lock flow can ask the OS for Touch ID without any credential
//! material crossing the boundary — only a success/failure answer.
//!
//! Everything fails closed: on non-macOS platforms, or when the policy
//! cannot be evaluated, the answer is "unavailable"/"not authenticated",
//! never a silent success.
//!
//! # Thread safety
//!
//! `LocalAuthBiometrics` contains **zero** main-thread-only AppKit calls.
//! Every FFI call goes through `LocalAuthentication` (`LAContext`) and
//! `Foundation` (`NSString`, `NSError`), both of which are safe to invoke
//! from any thread:
//!
//! - `+[LAContext new]` — plain alloc/init, any thread.
//! - `-[LAContext canEvaluatePolicy:error:]` — read-only preflight, any
//!   thread.
//! - `-[LAContext evaluatePolicy:localizedReason:reply:]` — the reply block
//!   runs on a private LocalAuthentication queue, never the main thread.
//!
//! The only blocking operation is `rx.recv_timeout(AUTH_TIMEOUT)` on the
//! *calling* thread, waiting for the reply block. Callers that must not
//! stall a UI thread (e.g. `ferripost-app`'s GPUI main thread) should invoke
//! `authenticate` on a dedicated background thread and deliver the result
//! back through a channel — the type is `Send + Sync` and `Copy`, so this
//! is trivial.

use ferripost_core::AppError;
use ferripost_security::BiometricAuth;

/// Touch ID via `LAContext` (macOS) — fail-closed everywhere else.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalAuthBiometrics;

impl LocalAuthBiometrics {
    /// Creates a new biometric authenticator.
    pub fn new() -> Self {
        Self
    }
}

impl BiometricAuth for LocalAuthBiometrics {
    fn is_available(&self) -> bool {
        imp::is_available()
    }

    fn authenticate(&self, reason: &str) -> Result<bool, AppError> {
        // `LAContext` raises an Objective-C exception for an empty reason, so
        // reject it here before any FFI call. This check lives on the shared
        // path so every platform behaves identically.
        if reason.is_empty() {
            return Err(AppError::InvalidInput);
        }
        imp::authenticate(reason)
    }
}

/// The answer to a prompt. One that nobody answered in time is a "no" and not
/// [`AppError::Unavailable`], which would take Touch ID off the lock screen.
#[cfg(any(target_os = "macos", test))]
fn answer_within(answer: &std::sync::mpsc::Receiver<bool>, timeout: std::time::Duration) -> bool {
    answer.recv_timeout(timeout).unwrap_or(false)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::mpsc::sync_channel;
    use std::time::Duration;

    use block2::RcBlock;
    use ferripost_core::AppError;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAPolicy};

    /// Upper bound for one Touch ID prompt. Beyond this the prompt is
    /// abandoned and counts as not authenticated.
    const AUTH_TIMEOUT: Duration = Duration::from_secs(60);

    /// Creates a fresh evaluation context.
    ///
    /// # Safety
    ///
    /// `+[LAContext new]` returns a retained, valid object on any thread.
    #[allow(unsafe_code)]
    fn new_context() -> Retained<LAContext> {
        // SAFETY: `LAContext::new` is a plain alloc/init of a valid object.
        unsafe { LAContext::new() }
    }

    /// Whether Touch ID can be evaluated right now. Fail closed: any error
    /// (not enrolled, locked out, headless, …) means "not available".
    fn can_evaluate(context: &LAContext) -> bool {
        can_evaluate_inner(context).is_ok()
    }

    #[allow(unsafe_code)]
    fn can_evaluate_inner(context: &LAContext) -> Result<(), Retained<NSError>> {
        // SAFETY: `canEvaluatePolicy:error:` is a read-only preflight check on
        // a valid context; the policy constant is a valid `LAPolicy`.
        unsafe {
            context.canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics)
        }
    }

    pub(super) fn is_available() -> bool {
        can_evaluate(&new_context())
    }

    pub(super) fn authenticate(reason: &str) -> Result<bool, AppError> {
        let context = new_context();
        if !can_evaluate(&context) {
            // Fail closed: no prompt is shown when the policy cannot run.
            return Ok(false);
        }

        let (tx, rx) = sync_channel::<bool>(1);
        let reason_ns = NSString::from_str(reason);
        // The reply block runs on a private LocalAuthentication queue, so it
        // may only capture `Send` state; a `SyncSender<bool>` is `Send`.
        let reply = RcBlock::new(move |success: Bool, _error: *mut NSError| {
            let _ = tx.send(success.as_bool());
        });

        evaluate(&context, &reason_ns, &reply);

        // Keep `context` alive across the wait: releasing it mid-evaluation
        // would cancel the prompt (per Apple's `LAContext` contract).
        let authenticated = super::answer_within(&rx, AUTH_TIMEOUT);
        drop(context);
        Ok(authenticated)
    }

    #[allow(unsafe_code)]
    fn evaluate(
        context: &LAContext,
        reason: &NSString,
        reply: &RcBlock<dyn Fn(Bool, *mut NSError)>,
    ) {
        // SAFETY: `evaluatePolicy:localizedReason:reply:` is called with a
        // valid context, a non-empty reason (validated by the caller) and a
        // reply block whose only capture is `Send`; the block may therefore
        // be invoked from any thread. `context` is kept alive by the caller
        // until the reply arrives or the wait times out.
        unsafe {
            context.evaluatePolicy_localizedReason_reply(
                LAPolicy::DeviceOwnerAuthenticationWithBiometrics,
                reason,
                reply,
            )
        };
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use ferripost_core::AppError;
    use ferripost_security::{BiometricAuth, UnavailableBiometricAuth};

    /// Fail closed off macOS: delegate to the always-unavailable placeholder.
    pub(super) fn is_available() -> bool {
        UnavailableBiometricAuth.is_available()
    }

    pub(super) fn authenticate(reason: &str) -> Result<bool, AppError> {
        UnavailableBiometricAuth.authenticate(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_cleanly() {
        // `Default` is part of the public API and must construct cleanly;
        // the lint is allowed here because calling it is the point.
        #[allow(clippy::default_constructed_unit_structs)]
        let _auth = LocalAuthBiometrics::default();
        let _auth = LocalAuthBiometrics::new();
    }

    #[test]
    fn is_available_does_not_panic_headless() {
        // In a headless or unbundled test process this is expected to be
        // `false`; on a Mac with Touch ID enrolled it may be `true`. The
        // invariant under test is that the FFI call never panics or aborts.
        let auth = LocalAuthBiometrics::new();
        let first = auth.is_available();
        let second = auth.is_available();
        assert_eq!(
            first, second,
            "availability must be stable within a process"
        );
    }

    #[test]
    fn is_available_runs_cleanly_on_a_worker_thread() {
        // `LAContext` has no main-thread-only calls, so
        // `is_available` must be safe to invoke from a dedicated background
        // thread — this is what allows `ferripost-app` to keep biometric
        // prompts off the GPUI UI thread.
        let handle = std::thread::spawn(|| {
            let auth = LocalAuthBiometrics::new();
            auth.is_available()
        });
        let result = handle
            .join()
            .unwrap_or_else(|err| panic!("worker thread panicked: {err:?}"));
        // The result itself is platform-dependent; the invariant is that
        // the call completes without panicking or aborting.
        let _ = result;
    }

    #[test]
    fn an_unanswered_prompt_is_a_no() {
        let wait = std::time::Duration::from_millis(1);
        let (answer, prompt) = std::sync::mpsc::sync_channel(1);
        assert!(!answer_within(&prompt, wait));
        answer.send(true).expect("open");
        assert!(answer_within(&prompt, wait));
        drop(answer);
        assert!(!answer_within(&prompt, wait));
    }

    #[test]
    fn empty_reason_is_invalid_input() {
        let auth = LocalAuthBiometrics::new();
        let result = auth.authenticate("");
        assert!(
            matches!(result, Err(AppError::InvalidInput)),
            "empty reason must be rejected before any FFI call, got {result:?}"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn fails_closed_off_macos() {
        let auth = LocalAuthBiometrics::new();
        assert!(!auth.is_available());
        let result = auth.authenticate("unlock Ferripost");
        assert!(matches!(result, Err(AppError::Unavailable)));
    }
}
