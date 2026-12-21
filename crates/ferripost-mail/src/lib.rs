#![forbid(unsafe_code)]
//! Ferripost mail engine: unified MIME parsing, JWZ threading, OAuth2 PKCE,
//! TOFU loopback TLS pinning, priority IMAP sync and event-driven outbox.

use ferripost_core::{
    AccountId, AppError, EmailAddress, FolderId, ServiceFuture, Sha256Fingerprint, ThreadKey,
};

pub mod imap;
pub mod loopback_tls;
pub mod mime;
pub mod mime_builder;
pub mod oauth;
pub mod outbox;
pub mod smtp;
pub mod threading;

pub use loopback_tls::PinningLoopbackVerifier;
pub use mime::RichMimeParser;
pub use mime_builder::{OutgoingMessageInput, build_rfc5322_message};
pub use oauth::PkceOAuthClient;
pub use outbox::EventDrivenOutboxWorker;
pub use threading::JwzThreadingEngine;

pub struct ParsedMessage {
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub from: EmailAddress,
    pub subject: String,
    pub plain_text: String,
    pub untrusted_html: Option<String>,
}
pub trait MimeParser: Send + Sync {
    fn parse(&self, wire: &[u8]) -> Result<ParsedMessage, AppError>;
}
pub trait ThreadingEngine: Send + Sync {
    fn thread(&self, account: AccountId, message: &ParsedMessage) -> ThreadKey;
}
pub trait ImapSyncEngine: Send + Sync {
    fn sync(&self, folder: FolderId) -> ServiceFuture<'_, ()>;
}
pub trait OutboxWorker: Send + Sync {
    fn drain(&self, account: AccountId) -> ServiceFuture<'_, ()>;
}
pub trait LoopbackTlsVerifier: Send + Sync {
    /// Reject non-loopback peers and missing or mismatched pins.
    fn verify(
        &self,
        account: AccountId,
        peer: std::net::IpAddr,
        fingerprint: Sha256Fingerprint,
    ) -> Result<(), AppError>;
}
