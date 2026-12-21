//! On-device diagnostics.
//!
//! Everything stored or exported here is scrubbed first: error messages and
//! stacks can carry personal data by accident (an address in a "not found"
//! message, a home folder in a path, a server name in a network error, a
//! token in a URL). The rules err on the side of removing too much. Only
//! fixed metric names and finite numbers are ever recorded — never thread
//! keys, folder names, account identifiers, subjects, addresses, content or
//! file paths.

mod error_log;
mod histogram;
mod metrics;
mod scrub;

pub use error_log::*;
pub use histogram::*;
pub use metrics::*;
pub use scrub::*;
