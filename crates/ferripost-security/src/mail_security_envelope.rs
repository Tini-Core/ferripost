//! Outgoing envelope protection: typed To/Cc/Bcc roles, one resolution, one
//! immutable wire result (review findings 02 and P2 #2).
//!
//! The flow is strictly: strip any `Bcc:` header → resolve sender and
//! recipient key material exactly once into a [`ResolvedOutgoingPlan`] →
//! build the final wire bytes from that resolution. The returned
//! [`ProtectedWireMessage`] is ready for direct SMTP delivery; no string
//! re-assembly happens after protection.

use std::time::SystemTime;

use ferripost_core::{AccountId, AppError, OrgPolicy};

use super::plan::{
    OutgoingRecipients, OutgoingSecuritySummary, PlanInput, PlanPurpose, ResolvedOutgoingPlan,
    SecurityMethod, resolve_outgoing_plan,
};
use super::{build_smime_encrypted_mail, build_smime_signed_mail, outgoing::push_header};
use crate::mime;
use crate::pgp::{self, keystore::PgpKeyStore};
use crate::smime::{certstore::CertStore, encrypt_decrypt::OutgoingCipher, sign};
use crate::vault::SecretVault;

/// Composer choices for one envelope, defaulting to the historical
/// `PlanInput::new` values.
#[derive(Clone, Debug)]
pub struct EnvelopeOptions {
    pub encrypt: Option<bool>,
    pub imip: bool,
    pub smime_sign: bool,
    pub autocrypt: bool,
    pub smime_cipher: OutgoingCipher,
}

impl Default for EnvelopeOptions {
    fn default() -> Self {
        Self {
            encrypt: None,
            imip: false,
            smime_sign: true,
            autocrypt: true,
            smime_cipher: OutgoingCipher::AuthEnvelopedAes256Gcm,
        }
    }
}

/// An immutable protected wire message, ready for direct SMTP delivery.
/// `Debug` is redacted so raw email content never reaches logs/diagnostics.
#[derive(Clone)]
pub struct ProtectedWireMessage {
    /// The exact final wire bytes — signed/encrypted as planned, with any
    /// `Bcc:` header stripped and Bcc recipient identifiers hidden.
    pub raw_bytes: Vec<u8>,
    /// The non-secret projection of the decision that produced these bytes.
    pub plan_summary: OutgoingSecuritySummary,
}

impl std::fmt::Debug for ProtectedWireMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProtectedWireMessage")
            .field("raw_bytes_len", &self.raw_bytes.len())
            .field("plan_summary", &self.plan_summary)
            .finish()
    }
}

/// Strips any `Bcc:` header, resolves recipients exactly once and protects
/// the message according to policy. `bcc_present` is derived accurately from
/// `recipients.bcc`, so OpenPGP wildcard PKESK packets hide Bcc key IDs.
///
/// The sender address is taken from the message's `From` header. Returns
/// [`AppError::InvalidInput`] when the header block does not parse or the
/// sender is missing, and [`AppError::PolicyDenied`] when required
/// encryption cannot be satisfied.
// The argument list mirrors `protect_with_policy` plus the typed envelope
// roles; grouping the injectable stores would only add a pass-through type.
#[allow(clippy::too_many_arguments)]
pub fn protect_envelope_with_policy(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    account: AccountId,
    recipients: &OutgoingRecipients,
    options: &EnvelopeOptions,
    policy: &OrgPolicy,
    now: SystemTime,
    mime_bytes: &[u8],
) -> Result<ProtectedWireMessage, AppError> {
    // Fail closed on an unparseable header block before anything is signed.
    let stripped = mime::strip_bcc_header(mime_bytes).ok_or(AppError::InvalidInput)?;
    let (headers, _) = mime::headers_and_body(&stripped);
    let from = mime::sender(&headers).ok_or(AppError::InvalidInput)?;
    let input = PlanInput {
        account_id: account,
        from_address: from,
        recipients: recipients.all_addresses(),
        encrypt: options.encrypt,
        imip: options.imip,
        smime_sign: options.smime_sign,
        autocrypt: options.autocrypt,
        bcc_present: recipients.bcc_present(),
        smime_cipher: options.smime_cipher,
    };
    let resolved = resolve_outgoing_plan(
        pgp_store,
        vault,
        cert_store,
        &input,
        policy,
        now,
        PlanPurpose::Send,
    )?;
    let plan_summary = resolved.summary.clone();
    let raw_bytes = build_protected_wire(resolved, &stripped, now)?;
    if !mime::has_strict_crlf(&raw_bytes) {
        return Err(AppError::InvalidInput);
    }
    Ok(ProtectedWireMessage {
        raw_bytes,
        plan_summary,
    })
}

/// Builds the final wire bytes from an already-resolved plan. Consumes the
/// plan (it holds private key material); the caller keeps the cloned summary.
///
/// Any `Bcc:` header is stripped again defensively — Bcc must never reach
/// signed or encrypted wire bytes, on any path into this function.
pub(crate) fn build_protected_wire(
    plan: ResolvedOutgoingPlan,
    mime_bytes: &[u8],
    now: SystemTime,
) -> Result<Vec<u8>, AppError> {
    let stripped = mime::strip_bcc_header(mime_bytes).ok_or(AppError::InvalidInput)?;
    let mime_bytes = stripped.as_slice();
    let summary = plan.summary.clone();
    if summary.encrypt && summary.method == Some(SecurityMethod::Pgp) {
        let (secret, passphrase) = plan.pgp_sender.ok_or(AppError::PolicyDenied)?;
        // Recipient keys were resolved once into the plan; refuse rather
        // than re-resolve or encrypt to a subset.
        let mut keys = Vec::with_capacity(plan.pgp_keys.len() + 1);
        for key in plan.pgp_keys {
            keys.push(key.ok_or(AppError::PolicyDenied)?);
        }
        keys.push(secret.to_public_key());
        return pgp::outgoing::build_encrypted_mail(
            mime_bytes,
            &keys,
            &secret,
            &passphrase,
            summary.bcc_present,
            plan.autocrypt.as_deref(),
        );
    }
    if summary.encrypt && summary.method == Some(SecurityMethod::Smime) {
        let (cert, chain, private) = plan.smime_sender.ok_or(AppError::PolicyDenied)?;
        let signer = sign::signer_from_parts(cert.clone(), chain, private)?;
        let mut recipients = Vec::with_capacity(plan.smime_keys.len() + 1);
        for cert in plan.smime_keys {
            recipients.push(cert.ok_or(AppError::PolicyDenied)?);
        }
        recipients.push(cert);
        return build_smime_encrypted_mail(
            mime_bytes,
            &signer,
            &recipients,
            plan.input.smime_cipher,
            now,
            plan.autocrypt.as_deref(),
        );
    }
    if summary.sign_only_smime {
        let (cert, chain, private) = plan.smime_sender.ok_or(AppError::PolicyDenied)?;
        let signer = sign::signer_from_parts(cert, chain, private)?;
        return build_smime_signed_mail(mime_bytes, &signer, now, plan.autocrypt.as_deref());
    }
    let mut out = Vec::with_capacity(mime_bytes.len());
    if let Some(autocrypt) = plan.autocrypt.as_deref() {
        push_header(&mut out, "Autocrypt", autocrypt);
    }
    out.extend_from_slice(&mime::to_crlf(mime_bytes));
    Ok(out)
}
