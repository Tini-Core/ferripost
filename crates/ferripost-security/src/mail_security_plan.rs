//! Outgoing security policy and sender/recipient key resolution.

use std::time::SystemTime;

use ::pgp::composed::{SignedPublicKey, SignedSecretKey};
use ferripost_core::{AccountId, AppError, EmailAddress, ORG_CONFIG, OrgPolicy};
use zeroize::Zeroizing;

use crate::pgp::keystore::{self, PgpKeyStore};
use crate::smime::{
    certstore::{self, CertStore},
    encrypt_decrypt::OutgoingCipher,
    keys::PrivateKey,
    x509,
};
use crate::vault::SecretVault;

/// Recipient key state shown by the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipientKeyState {
    Key,
    Missing,
}

/// Which encryption format a plan selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityMethod {
    Pgp,
    Smime,
}

#[derive(Clone, Debug)]
pub struct RecipientSecurity {
    pub address: String,
    pub state: RecipientKeyState,
    pub key_changed_at: Option<SystemTime>,
}

/// Typed recipient roles for one outgoing message (review finding 02).
///
/// Bcc recipients are resolved for encryption like everyone else, but their
/// addresses never appear in the wire headers and their OpenPGP key IDs are
/// hidden (wildcard PKESK packets) whenever this list is non-empty.
#[derive(Clone, Default)]
pub struct OutgoingRecipients {
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
}

impl std::fmt::Debug for OutgoingRecipients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Addresses are personal data: print counts, not values.
        f.debug_struct("OutgoingRecipients")
            .field("to", &self.to.len())
            .field("cc", &self.cc.len())
            .field("bcc", &self.bcc.len())
            .finish()
    }
}

impl OutgoingRecipients {
    /// All unique lower-cased addresses across To, Cc and Bcc, in order.
    pub fn all_addresses(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for address in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            let lower = address.as_str().trim().to_ascii_lowercase();
            if !lower.is_empty() && !out.contains(&lower) {
                out.push(lower);
            }
        }
        out
    }

    /// Whether any Bcc recipient exists — drives recipient-identifier hiding.
    pub fn bcc_present(&self) -> bool {
        !self.bcc.is_empty()
    }
}

/// Composer-supplied outgoing choices. `imip` is the calendar iMIP exception
/// to an organization's require-encryption rule.
#[derive(Clone, Debug)]
pub struct PlanInput {
    pub account_id: AccountId,
    pub from_address: String,
    pub recipients: Vec<String>,
    pub encrypt: Option<bool>,
    pub imip: bool,
    pub smime_sign: bool,
    pub autocrypt: bool,
    pub bcc_present: bool,
    pub smime_cipher: OutgoingCipher,
}

impl PlanInput {
    pub fn new(account_id: AccountId, from_address: String, recipients: Vec<String>) -> Self {
        Self {
            account_id,
            from_address,
            recipients,
            encrypt: None,
            imip: false,
            smime_sign: true,
            autocrypt: true,
            bcc_present: false,
            smime_cipher: OutgoingCipher::AuthEnvelopedAes256Gcm,
        }
    }
}

/// The non-secret UI projection of an outgoing security decision (review
/// finding P2 #2): everything the composer needs to show, no key material.
#[derive(Clone, Debug)]
pub struct OutgoingSecuritySummary {
    pub possible: bool,
    pub encrypt: bool,
    pub required: bool,
    pub missing_own_key: bool,
    pub method: Option<SecurityMethod>,
    pub recipients: Vec<RecipientSecurity>,
    pub sign_only_smime: bool,
    /// Accurately derived from the typed recipient roles.
    pub bcc_present: bool,
}

/// Backwards-compatible name for the policy decision projection.
pub type OutgoingSecurityPlan = OutgoingSecuritySummary;

/// Sender key material, resolved once per plan.
pub(crate) type PgpSender = (SignedSecretKey, Zeroizing<String>);
pub(crate) type SmimeSender = (Vec<u8>, Vec<Vec<u8>>, PrivateKey);

/// A fully resolved outgoing plan: recipient keys and certificates are
/// resolved exactly ONCE into stable references held here, alongside the
/// separate non-secret [`OutgoingSecuritySummary`] projection (review
/// finding P2 #2). The build step consumes this without re-querying stores.
pub(crate) struct ResolvedOutgoingPlan {
    pub input: PlanInput,
    pub summary: OutgoingSecuritySummary,
    pub pgp_sender: Option<PgpSender>,
    /// One entry per unique recipient, in `summary.recipients` order.
    pub pgp_keys: Vec<Option<SignedPublicKey>>,
    pub smime_sender: Option<SmimeSender>,
    pub smime_keys: Vec<Option<Vec<u8>>>,
    /// Precomputed Autocrypt header value for the PGP encrypt path.
    pub autocrypt: Option<String>,
}

/// Plans with the process-wide organization configuration.
pub fn plan_outgoing_security(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    input: &PlanInput,
    now: SystemTime,
) -> Result<OutgoingSecurityPlan, AppError> {
    plan_outgoing_security_with_policy(
        pgp_store,
        vault,
        cert_store,
        input,
        &ORG_CONFIG.encryption,
        now,
    )
}

/// Injectable-policy variant used by deterministic tests and embedded clients.
pub fn plan_outgoing_security_with_policy(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
    now: SystemTime,
) -> Result<OutgoingSecurityPlan, AppError> {
    let purpose = PlanPurpose::Send;
    Ok(resolve_outgoing_plan(pgp_store, vault, cert_store, input, policy, now, purpose)?.summary)
}

/// What a resolved plan is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlanPurpose {
    /// Building a mail: refuses when required encryption is impossible.
    Send,
    /// Showing the plan in the composer.
    Preview,
}

/// The plan for display. Unlike the send path it does not fail when a key is
/// missing, but reports `possible: false` with the missing recipients.
pub fn preview_outgoing_security(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
    now: SystemTime,
) -> Result<OutgoingSecuritySummary, AppError> {
    let purpose = PlanPurpose::Preview;
    Ok(resolve_outgoing_plan(pgp_store, vault, cert_store, input, policy, now, purpose)?.summary)
}

/// Resolves the outgoing plan exactly once: sender keys, recipient keys and
/// certificates are fetched against one consistent snapshot per store and
/// held in the returned [`ResolvedOutgoingPlan`]; the UI projection is
/// derived from the same resolution, so planning and protection can never
/// disagree about a recipient (review findings 02 and P2 #2).
pub(crate) fn resolve_outgoing_plan(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    cert_store: &dyn CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
    now: SystemTime,
    purpose: PlanPurpose,
) -> Result<ResolvedOutgoingPlan, AppError> {
    let recipients = unique_recipients(&input.recipients);
    let from_address = input.from_address.to_ascii_lowercase();
    // One snapshot per store for the whole resolution.
    let pgp_peers = pgp_store.list_peers();
    let pgp_own = pgp_store.list_own();
    let cert_peers = cert_store.list_peers();

    let pgp_sender = pgp_sender_for_input(pgp_store, vault, input.account_id, &from_address, now);
    let pgp_keys: Vec<Option<SignedPublicKey>> = recipients
        .iter()
        .map(|address| keystore::encryption_key_in(&pgp_peers, &pgp_own, address, now))
        .collect();
    let pgp_possible =
        pgp_sender.is_some() && !recipients.is_empty() && pgp_keys.iter().all(Option::is_some);

    let smime_sender =
        smime_sender_for_input(cert_store, vault, input.account_id, &from_address, now);
    let smime_keys: Vec<Option<Vec<u8>>> = recipients
        .iter()
        .map(|address| {
            certstore::peer_cert_in(&cert_peers, address, now)
                .filter(|cert| certificate_allows(cert, x509::CertUse::Encrypt))
        })
        .collect();
    let smime_possible =
        smime_sender.is_some() && !recipients.is_empty() && smime_keys.iter().all(Option::is_some);

    let (method, possible) = if pgp_possible {
        (Some(SecurityMethod::Pgp), true)
    } else if smime_possible {
        (Some(SecurityMethod::Smime), true)
    } else {
        (None, false)
    };
    let required = policy.require_encryption && !input.imip;
    let wanted = required
        || input
            .encrypt
            .unwrap_or(policy.encrypt_by_default.unwrap_or(true));
    let encrypt = possible && wanted;
    // A preview shows why encryption is missing. Everything else must stop
    // here, so that no mail leaves in plain text against the user's choice.
    if purpose == PlanPurpose::Send && (required || input.encrypt == Some(true)) && !encrypt {
        return Err(AppError::PolicyDenied);
    }

    let recipient_rows = recipients
        .iter()
        .enumerate()
        .map(|(index, address)| {
            let (state, changed) = match method {
                Some(SecurityMethod::Pgp) => (
                    if pgp_keys.get(index).is_some_and(Option::is_some) {
                        RecipientKeyState::Key
                    } else {
                        RecipientKeyState::Missing
                    },
                    pgp_keys
                        .get(index)
                        .and_then(Option::as_ref)
                        .and_then(|key| {
                            keystore::recent_key_change_in(
                                &pgp_peers,
                                address,
                                &keystore::fingerprint_hex(key),
                                now,
                            )
                        }),
                ),
                Some(SecurityMethod::Smime) => (
                    if smime_keys.get(index).is_some_and(Option::is_some) {
                        RecipientKeyState::Key
                    } else {
                        RecipientKeyState::Missing
                    },
                    None,
                ),
                None => (
                    if pgp_keys.get(index).is_some_and(Option::is_some)
                        || smime_keys.get(index).is_some_and(Option::is_some)
                    {
                        RecipientKeyState::Key
                    } else {
                        RecipientKeyState::Missing
                    },
                    None,
                ),
            };
            RecipientSecurity {
                address: address.clone(),
                state,
                key_changed_at: changed,
            }
        })
        .collect();

    let summary = OutgoingSecuritySummary {
        possible,
        encrypt,
        required,
        missing_own_key: pgp_sender.is_none() && smime_sender.is_none(),
        method,
        recipients: recipient_rows,
        sign_only_smime: !encrypt && input.smime_sign && smime_sender.is_some(),
        bcc_present: input.bcc_present,
    };

    // Precompute the Autocrypt header so the build step needs no policy
    // access. Unencrypted mail carries it too: that is how the other side
    // learns the key.
    let smime_encrypted = encrypt && method == Some(SecurityMethod::Smime);
    let autocrypt = match pgp_sender.as_ref() {
        Some((secret, _))
            if input.autocrypt && policy.autocrypt != Some(false) && !smime_encrypted =>
        {
            Some(crate::pgp::outgoing::autocrypt_header(
                &input.from_address,
                &secret.to_public_key(),
                policy.encrypt_by_default.unwrap_or(true),
            )?)
        }
        _ => None,
    };

    Ok(ResolvedOutgoingPlan {
        input: input.clone(),
        summary,
        pgp_sender,
        pgp_keys,
        smime_sender,
        smime_keys,
        autocrypt,
    })
}

pub(crate) fn unique_recipients(recipients: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for address in recipients {
        let lower = address.trim().to_ascii_lowercase();
        if !lower.is_empty() && !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

fn certificate_allows(cert_der: &[u8], usage: x509::CertUse) -> bool {
    x509::parse_certificate(cert_der).is_ok_and(|cert| x509::certificate_allows(&cert, usage))
}

fn certificate_names(cert_der: &[u8], address: &str) -> bool {
    x509::parse_certificate(cert_der).is_ok_and(|cert| {
        x509::certificate_addresses(&cert).contains(&address.to_ascii_lowercase())
    })
}

pub(crate) fn pgp_sender_for_input(
    store: &dyn PgpKeyStore,
    vault: &dyn SecretVault,
    account_id: AccountId,
    from_address: &str,
    now: SystemTime,
) -> Option<PgpSender> {
    keystore::sending_key_for(store, vault, account_id, now).filter(|(key, _)| {
        let public = key.to_public_key();
        keystore::key_addresses(&public).contains(&from_address.to_ascii_lowercase())
    })
}

pub(crate) fn smime_sender_for_input(
    store: &dyn CertStore,
    vault: &dyn SecretVault,
    account_id: AccountId,
    from_address: &str,
    now: SystemTime,
) -> Option<SmimeSender> {
    certstore::signing_cert_for(store, vault, account_id, now).filter(|(cert, _, _)| {
        certificate_allows(cert, x509::CertUse::Sign) && certificate_names(cert, from_address)
    })
}
