//! S/MIME certificate import, CMS signing and verification, encryption and
//! decryption, including AES-256-GCM AuthEnvelopedData.

pub mod certstore;
pub mod chain;
pub mod cms;
pub mod encrypt_decrypt;
pub mod keys;
pub mod oids;
pub mod pkcs12;
pub mod sign;
pub mod verify;
pub mod x509;

mod block_mode;
mod service;

pub use service::*;
