//! On-device diagnostics.
//!
//! Everything stored or exported here is scrubbed first: error messages and
//! stacks can carry personal data by accident (an address in a "not found"
//! message, a home folder in a path, a server name in a network error, a
//! token in a URL). The rules err on the side of removing too much. Only
//! fixed metric names and finite numbers are ever recorded — never thread
//! keys, folder names, account identifiers, subjects, addresses, content or
//! file paths.

mod budgets;
mod error_log;
mod performance;
mod readings;
mod scrub;
mod timings;

pub use budgets::*;
pub use error_log::*;
pub use performance::*;
pub use readings::*;
pub use scrub::*;
pub use timings::*;

/// Replaces a file that only its owner can read. It is complete or untouched.
pub fn write_private(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};

    if let Some(folder) = file.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let new = file.with_extension("new");
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    target.write_all(bytes)?;
    drop(target);
    std::fs::rename(&new, file)
}
