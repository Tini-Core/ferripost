//! Shared, UI-independent security verdicts for incoming and outgoing mail.

/// The wire format that provided the security verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityFormat {
    PgpMime,
    Inline,
    Smime,
}

/// Whether encrypted content could be opened on this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecryptionStatus {
    None,
    Ok,
    Failed,
}

/// Signature status in the same vocabulary for OpenPGP and S/MIME.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureStatus {
    None,
    Valid,
    Invalid,
    UnknownKey,
    Mismatch,
}

/// The result of checking one signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureResult {
    pub status: SignatureStatus,
    pub fingerprint: Option<String>,
    pub address: Option<String>,
}

impl SignatureResult {
    pub const fn none() -> Self {
        Self {
            status: SignatureStatus::None,
            fingerprint: None,
            address: None,
        }
    }

    pub const fn invalid() -> Self {
        Self {
            status: SignatureStatus::Invalid,
            fingerprint: None,
            address: None,
        }
    }

    pub const fn unknown_key() -> Self {
        Self {
            status: SignatureStatus::UnknownKey,
            fingerprint: None,
            address: None,
        }
    }
}

/// Structured security information returned by [`crate::mail_security`].
#[derive(Clone, Debug)]
pub struct MailSecurityVerdict {
    pub format: SecurityFormat,
    pub encrypted: bool,
    pub decryption: DecryptionStatus,
    pub signature: SignatureStatus,
    pub signer_fingerprint: Option<String>,
    pub signer_address: Option<String>,
    /// Subject recovered from protected headers, when present.
    pub protected_subject: Option<String>,
    /// Decrypted or signed inner MIME entity, when one was recovered.
    pub inner_mime: Option<Vec<u8>>,
}

impl MailSecurityVerdict {
    pub fn new(
        format: SecurityFormat,
        encrypted: bool,
        decryption: DecryptionStatus,
        signature: SignatureResult,
    ) -> Self {
        Self {
            format,
            encrypted,
            decryption,
            signature: signature.status,
            signer_fingerprint: signature.fingerprint,
            signer_address: signature.address,
            protected_subject: None,
            inner_mime: None,
        }
    }

    pub fn with_protected_subject(mut self, subject: Option<String>) -> Self {
        self.protected_subject = subject;
        self
    }

    pub fn with_inner_mime(mut self, inner: Vec<u8>) -> Self {
        self.inner_mime = Some(inner);
        self
    }
}
