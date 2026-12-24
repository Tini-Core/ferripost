#![forbid(unsafe_code)]

mod app_lock;
mod html_sanitize;
mod key_rows;
pub mod mail_security;
pub mod mime;
pub mod pgp;
pub mod security_types;
pub mod smime;
mod threat_report;
mod threat_signals;
pub mod vault;

pub use app_lock::*;
pub use html_sanitize::*;
pub use threat_report::{load_threat_input, threat_assessment};
pub use threat_signals::*;

#[cfg(test)]
mod mail_security_tests;
#[cfg(test)]
mod smime_fixtures;
