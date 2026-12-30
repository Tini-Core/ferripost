#![forbid(unsafe_code)]
//! Ferripost mail engine: unified MIME parsing, JWZ threading, OAuth2 PKCE,
//! TOFU loopback TLS pinning, priority IMAP sync and event-driven outbox.

pub mod away;
pub mod imap;
pub mod loopback_tls;
pub mod mime;
mod mime_body;
pub mod mime_builder;
pub mod oauth;
pub mod outbox;
pub mod server_lookup;
pub mod smtp;
pub mod threading;
pub mod unsubscribe;

pub use loopback_tls::PinningLoopbackVerifier;
pub use mime::RichMimeParser;
pub use mime_builder::{OutgoingMessageInput, build_rfc5322_message};
pub use oauth::PkceOAuthClient;
pub use outbox::EventDrivenOutboxWorker;
