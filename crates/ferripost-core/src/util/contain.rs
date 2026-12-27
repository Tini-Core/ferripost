//! Keeps a crash in one piece of work away from the rest of the app.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs work on content from outside, such as a mail. `None` when it crashed.
/// GPUI ends the whole app when a task panics, and a mail that did that would
/// do it again at every start. The panic hook has recorded the crash by then.
///
/// The work must not leave anything half changed behind that is used later.
pub fn contained<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

#[cfg(test)]
mod tests {
    use super::contained;

    #[test]
    fn a_crash_ends_only_the_work() {
        assert_eq!(contained(|| 1), Some(1));
        assert_eq!(contained(|| -> u8 { panic!("broken mail") }), None);
    }
}
