#![forbid(unsafe_code)]

mod app_lock;
mod html_sanitize;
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
pub use pgp::ai_policy::{AiTargetLocality, ProtectedMailClass, is_ai_dispatch_allowed};
pub use threat_report::{load_threat_input, threat_assessment};
pub use threat_signals::*;

#[cfg(test)]
mod mail_security_tests;
#[cfg(test)]
mod smime_fixtures;

use ferripost_core::{
    AccountId, AppError, EmailAddress, MessageId, PgpFingerprint, ServiceFuture, Sha256Fingerprint,
};

pub trait AppLockService: ferripost_core::SecurityService {
    /// Ask the OS to authenticate. No credential material crosses the UI boundary.
    fn unlock(&self) -> ServiceFuture<'_, ()>;
}
pub trait PgpService: Send + Sync {
    fn recipients(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<PgpFingerprint>>;
}
pub trait SmimeService: Send + Sync {
    fn certificates(&self, address: EmailAddress) -> ServiceFuture<'_, Vec<Sha256Fingerprint>>;
}
pub trait MailSecurityService: Send + Sync {
    fn protect(
        &self,
        account: AccountId,
        recipients: Vec<EmailAddress>,
        mime: Vec<u8>,
    ) -> ServiceFuture<'_, Vec<u8>>;

    /// Plans and protects one outgoing envelope with typed To/Cc/Bcc roles.
    ///
    /// `mime_without_bcc` should not carry a `Bcc:` header (one is stripped
    /// defensively regardless). Bcc recipients are encrypted to but never
    /// appear in the wire headers, and their OpenPGP key IDs are hidden.
    /// Returns the immutable final wire message plus its non-secret summary.
    fn plan_and_protect_envelope(
        &self,
        account: AccountId,
        recipients: &mail_security::OutgoingRecipients,
        mime_without_bcc: &[u8],
    ) -> ServiceFuture<'_, mail_security::ProtectedWireMessage>;
}
pub trait HtmlSanitizer: Send + Sync {
    /// Remove active content and remote loads. Return an error if safety is uncertain.
    fn sanitize(&self, untrusted_html: &str) -> Result<String, AppError>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreatLevel {
    Clear,
    Suspicious,
    Dangerous,
}
pub trait ThreatAnalyzer: Send + Sync {
    fn analyze(&self, message: MessageId) -> ServiceFuture<'_, ThreatLevel>;
}
