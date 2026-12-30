//! OpenPGP (RFC 4880 / RFC 9580, PGP/MIME RFC 3156, Autocrypt Level 1).

pub mod keystore;
pub mod lookup;
pub mod outgoing;
pub mod process;

mod encryption_key;

#[cfg(test)]
mod gnupg_tests;
#[cfg(test)]
mod keystore_tests;
#[cfg(test)]
mod tests;
