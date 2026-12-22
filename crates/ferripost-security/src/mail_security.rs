//! Unified incoming and outgoing mail security.
//!
//! Incoming parsing is fail-closed and never panics on hostile MIME/CMS:
//! unsuccessful decryption is represented by a verdict. Outgoing planning
//! prefers OpenPGP, falls back to S/MIME, and enforces organization policy
//! before any plaintext is returned.

use std::time::SystemTime;

use der::Decode;
use ferripost_core::{AccountId, AppError, EmailAddress, ORG_CONFIG, OrgPolicy, ServiceFuture};

use crate::mime;
use crate::pgp::{self, keystore::PgpKeyStore, process::PgpIncoming};
use crate::smime::{
    self,
    certstore::{self, CertStore},
    chain::TrustRoots,
    cms::ContentInfo,
    encrypt_decrypt::{self},
    verify::{self, SmimeSignatureResult, SmimeSignatureStatus},
};
use crate::vault::SecretVault;

pub use crate::security_types::{
    DecryptionStatus, MailSecurityVerdict, SecurityFormat, SignatureResult, SignatureStatus,
};

#[path = "mail_security_outgoing.rs"]
mod outgoing;
pub use outgoing::{build_smime_encrypted_mail, build_smime_signed_mail};

#[path = "mail_security_plan.rs"]
mod plan;
pub use plan::{
    OutgoingRecipients, OutgoingSecurityPlan, OutgoingSecuritySummary, PlanInput,
    RecipientKeyState, RecipientSecurity, SecurityMethod, plan_outgoing_security,
    plan_outgoing_security_with_policy, preview_outgoing_security,
};

#[path = "mail_security_envelope.rs"]
mod envelope;
pub(crate) use envelope::build_protected_wire;
pub use envelope::{EnvelopeOptions, ProtectedWireMessage, protect_envelope_with_policy};
pub(crate) use plan::{PlanPurpose, resolve_outgoing_plan};

/// Maximum nested S/MIME encryption layers opened by [`parse_secure_mail`].
pub const MAX_RECURSION_DEPTH: usize = 2;

/// Inputs for incoming processing. The trust roots and stores are injectable
/// so tests and embedders do not need a database or network service.
pub struct IncomingSecurity<'a> {
    pub pgp_store: &'a dyn PgpKeyStore,
    pub vault: &'a dyn SecretVault,
    pub cert_store: &'a dyn CertStore,
    pub trust_roots: &'a dyn TrustRoots,
    pub sender_domain_verified: bool,
    pub now: SystemTime,
}

/// A raw message plus its optional security verdict. `source` is decrypted or
/// unwrapped when possible, and remains the original bytes otherwise.
#[derive(Clone, Debug)]
pub struct SecureMail {
    pub source: Vec<u8>,
    pub verdict: Option<MailSecurityVerdict>,
}

/// Parses PGP/MIME, S/MIME and inline PGP, recursively opening at most two
/// S/MIME encryption layers.
pub fn parse_secure_mail(source: &[u8], incoming: &IncomingSecurity<'_>) -> SecureMail {
    parse_inner(source, incoming, 0)
}

fn parse_inner(source: &[u8], incoming: &IncomingSecurity<'_>, depth: usize) -> SecureMail {
    let Some(outer) = mime::parse(source) else {
        return SecureMail {
            source: source.to_vec(),
            verdict: None,
        };
    };
    let root = outer.root_part();
    let fields = outer.headers();
    let from_addr = mime::sender(fields);
    let pgp_incoming = PgpIncoming {
        store: incoming.pgp_store,
        vault: incoming.vault,
        sender_domain_verified: incoming.sender_domain_verified && depth == 0,
        now: incoming.now,
    };

    if mime::media_is(root, "multipart", "encrypted")
        && mime::param_is(root, "protocol", "application/pgp-encrypted")
    {
        return match pgp::process::decrypt_parsed_mime(&outer, &pgp_incoming, from_addr.as_deref())
        {
            Some(result) => SecureMail {
                source: result.source,
                verdict: Some(
                    MailSecurityVerdict::new(
                        SecurityFormat::PgpMime,
                        true,
                        DecryptionStatus::Ok,
                        result.signature,
                    )
                    .with_protected_subject(result.protected_subject)
                    .with_inner_mime(result.inner_mime),
                ),
            },
            None => failed(source, SecurityFormat::PgpMime, true),
        };
    }

    if mime::media_is(root, "multipart", "signed")
        && (mime::param_is(root, "protocol", "application/pkcs7-signature")
            || mime::param_is(root, "protocol", "application/x-pkcs7-signature"))
    {
        return parse_smime_multipart(&outer, incoming, from_addr.as_deref());
    }

    if mime::media_is(root, "application", "pkcs7-mime")
        || mime::media_is(root, "application", "x-pkcs7-mime")
    {
        let Some(der) = mime::payload(root) else {
            return failed(source, SecurityFormat::Smime, true);
        };
        let info = ContentInfo::from_der(der).ok();
        let oid = info.as_ref().map(|info| info.content_type);
        if oid == Some(smime::oids::ID_SIGNED_DATA)
            || (oid.is_none() && mime::param_is(root, "smime-type", "signed-data"))
        {
            return parse_smime_opaque_signed(&outer, der, incoming, from_addr.as_deref());
        }
        if matches!(
            oid,
            Some(smime::oids::ID_ENVELOPED_DATA) | Some(smime::oids::ID_AUTH_ENVELOPED_DATA)
        ) || (oid.is_none()
            && (mime::content_type(fields)
                .and_then(|ct| ct.attribute("smime-type"))
                .is_none()
                || mime::param_is(root, "smime-type", "enveloped-data")
                || mime::param_is(root, "smime-type", "authenveloped-data")))
        {
            return parse_smime_encrypted(&outer, der, incoming, from_addr.as_deref(), depth);
        }
        return failed(source, SecurityFormat::Smime, true);
    }

    if mime::media_is(root, "multipart", "signed")
        && mime::param_is(root, "protocol", "application/pgp-signature")
    {
        let keys = pgp_incoming.verification_keys(from_addr.as_deref(), fields);
        let signature =
            pgp::process::verify_pgp_multipart_signed(&outer, &keys, from_addr.as_deref());
        return SecureMail {
            source: source.to_vec(),
            verdict: Some(MailSecurityVerdict::new(
                SecurityFormat::PgpMime,
                false,
                DecryptionStatus::None,
                signature,
            )),
        };
    }

    if let Some(result) =
        pgp::process::handle_inline_message(&outer, &pgp_incoming, from_addr.as_deref())
    {
        let encrypted = mime::payload(root).and_then(inline_marker) == Some(true);
        return SecureMail {
            source: result.source,
            verdict: Some(
                MailSecurityVerdict::new(
                    SecurityFormat::Inline,
                    encrypted,
                    if encrypted {
                        DecryptionStatus::Ok
                    } else {
                        DecryptionStatus::None
                    },
                    result.signature,
                )
                .with_inner_mime(result.inner_mime),
            ),
        };
    }
    if let Some(encrypted) = mime::payload(root).and_then(inline_marker) {
        let mut verdict = MailSecurityVerdict::new(
            SecurityFormat::Inline,
            encrypted,
            if encrypted {
                DecryptionStatus::Failed
            } else {
                DecryptionStatus::None
            },
            if encrypted {
                SignatureResult::none()
            } else {
                SignatureResult::invalid()
            },
        );
        verdict.inner_mime = None;
        return SecureMail {
            source: source.to_vec(),
            verdict: Some(verdict),
        };
    }

    SecureMail {
        source: source.to_vec(),
        verdict: None,
    }
}

fn failed(source: &[u8], format: SecurityFormat, encrypted: bool) -> SecureMail {
    SecureMail {
        source: source.to_vec(),
        verdict: Some(MailSecurityVerdict::new(
            format,
            encrypted,
            if encrypted {
                DecryptionStatus::Failed
            } else {
                DecryptionStatus::None
            },
            SignatureResult::none(),
        )),
    }
}

/// Returns `Some(true)` for an inline encrypted armor block, `Some(false)` for
/// cleartext-signed armor, and `None` for ordinary body text.
fn inline_marker(body: &[u8]) -> Option<bool> {
    let text = std::str::from_utf8(body).ok()?;
    let trimmed = text.trim();
    if trimmed.starts_with("-----BEGIN PGP MESSAGE-----")
        && trimmed.ends_with("-----END PGP MESSAGE-----")
    {
        Some(true)
    } else if trimmed.starts_with("-----BEGIN PGP SIGNED MESSAGE-----")
        && trimmed.ends_with("-----END PGP SIGNATURE-----")
    {
        Some(false)
    } else {
        None
    }
}

fn parse_smime_multipart(
    message: &mail_parser::Message<'_>,
    incoming: &IncomingSecurity<'_>,
    from_addr: Option<&str>,
) -> SecureMail {
    let source = message.raw_message();
    // The one canonical root parser owns the trust-relevant shape.
    let Some(structure) = mime::parse_root_mime_structure(source) else {
        return failed(source, SecurityFormat::Smime, false);
    };
    if structure.protocol != mime::RootSignedProtocol::Pkcs7Signature {
        return failed(source, SecurityFormat::Smime, false);
    }
    let content = mime::to_crlf(structure.signed_wire);
    let verified = verify::verify_smime(
        &structure.signature_payload,
        Some(&content),
        from_addr,
        incoming.trust_roots,
        incoming.now,
    );
    remember_peer(incoming, &verified, from_addr);
    let signature = smime_signature(&verified.result);
    SecureMail {
        source: source.to_vec(),
        verdict: Some(
            MailSecurityVerdict::new(
                SecurityFormat::Smime,
                false,
                DecryptionStatus::None,
                signature,
            )
            .with_inner_mime(structure.signed_wire.to_vec()),
        ),
    }
}

fn parse_smime_opaque_signed(
    outer: &mail_parser::Message<'_>,
    der: &[u8],
    incoming: &IncomingSecurity<'_>,
    from_addr: Option<&str>,
) -> SecureMail {
    let verified = verify::verify_smime(der, None, from_addr, incoming.trust_roots, incoming.now);
    remember_peer(incoming, &verified, from_addr);
    let signature = smime_signature(&verified.result);
    let (source_bytes, inner) = match verified.content {
        Some(content) => {
            let built = mime::build_decrypted_message(outer, &content);
            (built.source, Some(content))
        }
        None => (outer.raw_message().to_vec(), None),
    };
    let mut verdict = MailSecurityVerdict::new(
        SecurityFormat::Smime,
        false,
        DecryptionStatus::None,
        signature,
    );
    verdict.inner_mime = inner;
    SecureMail {
        source: source_bytes,
        verdict: Some(verdict),
    }
}

fn parse_smime_encrypted(
    outer: &mail_parser::Message<'_>,
    der: &[u8],
    incoming: &IncomingSecurity<'_>,
    from_addr: Option<&str>,
    depth: usize,
) -> SecureMail {
    if depth >= MAX_RECURSION_DEPTH {
        return failed(outer.raw_message(), SecurityFormat::Smime, true);
    }
    let own = certstore::unlocked_own_certs(incoming.cert_store, incoming.vault);
    let Some(plain) = encrypt_decrypt::decrypt_smime(der, &own) else {
        return failed(outer.raw_message(), SecurityFormat::Smime, true);
    };
    let built = mime::build_decrypted_message(outer, &plain);
    let inner = parse_inner(&built.source, incoming, depth + 1);
    let signature = inner
        .verdict
        .as_ref()
        .map(|verdict| SignatureResult {
            status: verdict.signature,
            fingerprint: verdict.signer_fingerprint.clone(),
            address: verdict.signer_address.clone(),
        })
        .unwrap_or_else(SignatureResult::none);
    let mut verdict =
        MailSecurityVerdict::new(SecurityFormat::Smime, true, DecryptionStatus::Ok, signature);
    verdict.protected_subject = inner
        .verdict
        .as_ref()
        .and_then(|verdict| verdict.protected_subject.clone());
    verdict.inner_mime = Some(plain);
    let _ = from_addr; // The inner parse re-evaluates the authenticated From.
    SecureMail {
        source: inner.source,
        verdict: Some(verdict),
    }
}

fn smime_signature(result: &SmimeSignatureResult) -> SignatureResult {
    let status = match result.status {
        SmimeSignatureStatus::Valid => SignatureStatus::Valid,
        SmimeSignatureStatus::Invalid => SignatureStatus::Invalid,
        SmimeSignatureStatus::Untrusted => SignatureStatus::UnknownKey,
        SmimeSignatureStatus::Mismatch => SignatureStatus::Mismatch,
    };
    SignatureResult {
        status,
        fingerprint: result.fingerprint.clone(),
        address: result.addresses.first().cloned(),
    }
}

fn remember_peer(
    incoming: &IncomingSecurity<'_>,
    verified: &verify::VerifiedSmime,
    from_addr: Option<&str>,
) {
    // Peer learning consumes only the opaque proof from `verify_smime`; a
    // plain verdict struct cannot be forged into a trusted signer.
    if let (Some(from), Some(signer)) = (from_addr, verified.signer.as_ref()) {
        certstore::learn_peer_cert(incoming.cert_store, from, signer, incoming.now);
    }
}

/// Builds the outgoing message according to a plan. Plaintext is returned only
/// when policy and the composer explicitly permit it.
///
/// Recipients are resolved exactly once (inside `resolve_outgoing_plan`) and
/// the wire bytes are built from that single resolution; any `Bcc:` header is
/// stripped before signing or encrypting.
pub fn protect_with_policy(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
    now: SystemTime,
    mime_bytes: &[u8],
) -> Result<Vec<u8>, AppError> {
    let resolved = resolve_outgoing_plan(
        pgp_store,
        vault,
        cert_store,
        input,
        policy,
        now,
        PlanPurpose::Send,
    )?;
    build_protected_wire(resolved, mime_bytes, now)
}

/// Object-safe service adapter. Cryptographic work is completed before the
/// boxed future is created, so no secret material is captured by the future.
pub struct MailSecurityServiceImpl<'a> {
    pgp_store: &'a dyn PgpKeyStore,
    vault: &'a dyn SecretVault,
    cert_store: &'a dyn CertStore,
}

impl<'a> MailSecurityServiceImpl<'a> {
    pub fn new(
        pgp_store: &'a dyn PgpKeyStore,
        vault: &'a dyn SecretVault,
        cert_store: &'a dyn CertStore,
    ) -> Self {
        Self {
            pgp_store,
            vault,
            cert_store,
        }
    }
}

impl crate::MailSecurityService for MailSecurityServiceImpl<'_> {
    /// Backwards-compatible flattening: every recipient lands in To, so no
    /// Bcc privacy is claimed (`bcc_present` stays false) — exactly the
    /// historical behavior of this adapter.
    fn protect(
        &self,
        account: AccountId,
        recipients: Vec<EmailAddress>,
        mime_bytes: Vec<u8>,
    ) -> ServiceFuture<'_, Vec<u8>> {
        let envelope = OutgoingRecipients {
            to: recipients,
            cc: Vec::new(),
            bcc: Vec::new(),
        };
        let result = self
            .protect_envelope_sync(account, &envelope, &mime_bytes)
            .map(|message| message.raw_bytes);
        Box::pin(async move { result })
    }

    /// Typed-envelope variant: Bcc roles are honored, `bcc_present` is
    /// derived accurately, and the result is the immutable final wire message.
    fn plan_and_protect_envelope(
        &self,
        account: AccountId,
        recipients: &OutgoingRecipients,
        mime_without_bcc: &[u8],
    ) -> ServiceFuture<'_, ProtectedWireMessage> {
        let result = self.protect_envelope_sync(account, recipients, mime_without_bcc);
        Box::pin(async move { result })
    }
}

impl MailSecurityServiceImpl<'_> {
    /// Synchronous core: all cryptographic work completes before the boxed
    /// future is created, so no secret material is captured by the future.
    fn protect_envelope_sync(
        &self,
        account: AccountId,
        recipients: &OutgoingRecipients,
        mime_bytes: &[u8],
    ) -> Result<ProtectedWireMessage, AppError> {
        protect_envelope_with_policy(
            self.pgp_store,
            self.vault,
            self.cert_store,
            account,
            recipients,
            &EnvelopeOptions::default(),
            &ORG_CONFIG.encryption,
            SystemTime::now(),
            mime_bytes,
        )
    }
}
