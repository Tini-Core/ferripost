//! OpenPGP (RFC 4880 / RFC 9580, PGP/MIME RFC 3156, Autocrypt Level 1).

pub mod ai_policy;
pub mod keystore;
pub mod lookup;
pub mod outgoing;
pub mod process;

mod encryption_key;
mod service;

pub use service::*;

#[cfg(test)]
mod keystore_tests;
#[cfg(test)]
mod tests;
