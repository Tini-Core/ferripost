//! Canonical AI privacy gate for protected (PGP / S/MIME) mail.
//!
//! Single source of truth across `ferripost-core`, `ferripost-security`, `ferripost-ai`
//! and `ferripost-app`. Every AI dispatch carries a required [`DispatchContext`]
//! naming the most restrictive [`ProtectedMailClass`] in the prompt and the
//! actual [`TargetLocality`] of the destination endpoint.
//!
//! Policy rules (fail closed):
//! - `local_only == true` denies every [`TargetLocality::Remote`] dispatch.
//! - [`ProtectedMailClass::Plain`] is unrestricted by `AiPolicy`.
//! - [`ProtectedMailClass::Encrypted`], [`ProtectedMailClass::SignedOnly`] and
//!   [`ProtectedMailClass::Unknown`] are governed by [`AiPolicy`]:
//!   - [`AiPolicy::Off`]: denied for all targets (local and remote).
//!   - [`AiPolicy::Local`]: allowed only for [`TargetLocality::Local`].
//!   - [`AiPolicy::All`]: allowed for local and remote targets (still subject
//!     to `local_only`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::{AiPolicy, AppError};

/// How protected a piece of mail content bound for AI dispatch is.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ProtectedMailClass {
    /// Ordinary mail with no end-to-end protection.
    Plain,
    /// Digitally signed mail (PGP or S/MIME), not encrypted.
    SignedOnly,
    /// Decrypted end-to-end encrypted mail (PGP or S/MIME).
    Encrypted,
    /// Provenance unknown: fails closed under `AiPolicy` just like `Encrypted`.
    Unknown,
}

impl ProtectedMailClass {
    /// Returns the more restrictive of two protection classes.
    ///
    /// Ordering: `Encrypted` > `Unknown` > `SignedOnly` > `Plain`.
    pub fn most_restrictive(a: Self, b: Self) -> Self {
        use ProtectedMailClass::*;
        match (a, b) {
            (Encrypted, _) | (_, Encrypted) => Encrypted,
            (Unknown, _) | (_, Unknown) => Unknown,
            (SignedOnly, _) | (_, SignedOnly) => SignedOnly,
            (Plain, Plain) => Plain,
        }
    }

    /// Folds a slice of mail classes into the most restrictive member.
    ///
    /// An empty slice returns [`Self::Unknown`] (fail closed). Callers whose
    /// prompt contains no mail content should pass [`Self::Plain`] explicitly.
    pub fn most_restrictive_of(classes: &[Self]) -> Self {
        classes
            .iter()
            .copied()
            .reduce(Self::most_restrictive)
            .unwrap_or(Self::Unknown)
    }

    /// True when the content carries end-to-end protection or unknown provenance.
    pub fn is_protected(self) -> bool {
        !matches!(self, Self::Plain)
    }
}

/// Where an AI dispatch target executes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TargetLocality {
    /// On-device model (loopback HTTP server, local ONNX, Apple FM).
    Local,
    /// Remote network endpoint: content leaves the machine.
    Remote,
}

/// Required dispatch context attached to every AI completion, stream,
/// embedding, triage, draft, or chat call.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DispatchContext {
    pub class: ProtectedMailClass,
    pub locality: TargetLocality,
}

impl DispatchContext {
    pub const fn new(class: ProtectedMailClass, locality: TargetLocality) -> Self {
        Self { class, locality }
    }

    /// Convenience constructor for non-mail or verified-plain mail prompts.
    pub const fn plain(locality: TargetLocality) -> Self {
        Self {
            class: ProtectedMailClass::Plain,
            locality,
        }
    }

    /// Derives [`TargetLocality`] from whether the resolved endpoint is local.
    pub const fn from_is_local(class: ProtectedMailClass, is_local: bool) -> Self {
        Self {
            class,
            locality: if is_local {
                TargetLocality::Local
            } else {
                TargetLocality::Remote
            },
        }
    }

    /// Returns a copy with the target locality overridden to the actual
    /// transport destination (e.g. derived from the resolved URL host).
    pub const fn with_locality(self, locality: TargetLocality) -> Self {
        Self {
            class: self.class,
            locality,
        }
    }
}

/// Canonical policy gate: may content of `class` be dispatched to a target of
/// `locality` under `policy`?
pub fn is_ai_dispatch_allowed(
    policy: AiPolicy,
    class: ProtectedMailClass,
    locality: TargetLocality,
) -> bool {
    if !class.is_protected() {
        return true;
    }
    let org = &crate::ORG_CONFIG.encryption;
    let managed = org.ai_policy.filter(|_| org.enforce);
    permits_target(policy, locality) && managed.is_none_or(|limit| permits_target(limit, locality))
}

fn permits_target(policy: AiPolicy, locality: TargetLocality) -> bool {
    match policy {
        AiPolicy::Off => false,
        AiPolicy::All => true,
        AiPolicy::Local => locality == TargetLocality::Local,
    }
}

/// Evaluates both the live `local_only` kill-switch and [`AiPolicy`] for a
/// [`DispatchContext`]. Returns [`AppError::PolicyDenied`] on any denial.
pub fn check_ai_dispatch(
    policy: AiPolicy,
    local_only: bool,
    ctx: DispatchContext,
) -> Result<(), AppError> {
    if local_only && ctx.locality == TargetLocality::Remote {
        return Err(AppError::PolicyDenied);
    }
    if !is_ai_dispatch_allowed(policy, ctx.class, ctx.locality) {
        return Err(AppError::PolicyDenied);
    }
    Ok(())
}

/// Parses a persisted `pgp.aiPolicy` setting. Unknown or missing values fail
/// closed to [`AiPolicy::Local`].
pub fn parse_ai_policy(value: Option<&str>) -> AiPolicy {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("all") => AiPolicy::All,
        Some("off") => AiPolicy::Off,
        _ => AiPolicy::Local,
    }
}

/// Live atomic [`AiPolicy`] gate shared by providers so settings changes take
/// effect immediately on the very next dispatch without rebuilding clients.
#[derive(Clone, Debug)]
pub struct AiPolicyGate {
    encoded: Arc<AtomicU8>,
}

impl Default for AiPolicyGate {
    fn default() -> Self {
        Self::new(AiPolicy::Local)
    }
}

impl AiPolicyGate {
    const LOCAL: u8 = 0;
    const OFF: u8 = 1;
    const ALL: u8 = 2;

    pub fn new(initial: AiPolicy) -> Self {
        Self {
            encoded: Arc::new(AtomicU8::new(Self::encode(initial))),
        }
    }

    fn encode(policy: AiPolicy) -> u8 {
        match policy {
            AiPolicy::Local => Self::LOCAL,
            AiPolicy::Off => Self::OFF,
            AiPolicy::All => Self::ALL,
        }
    }

    fn decode(raw: u8) -> AiPolicy {
        match raw {
            Self::OFF => AiPolicy::Off,
            Self::ALL => AiPolicy::All,
            _ => AiPolicy::Local,
        }
    }

    pub fn get(&self) -> AiPolicy {
        Self::decode(self.encoded.load(Ordering::SeqCst))
    }

    pub fn current(&self) -> AiPolicy {
        self.get()
    }

    pub fn set(&self, policy: AiPolicy) {
        self.encoded.store(Self::encode(policy), Ordering::SeqCst);
    }

    pub fn check(&self, local_only: bool, ctx: DispatchContext) -> Result<(), AppError> {
        check_ai_dispatch(self.get(), local_only, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_gate_matrix() {
        use ProtectedMailClass::*;
        use TargetLocality::*;

        for policy in [AiPolicy::Off, AiPolicy::Local, AiPolicy::All] {
            assert!(is_ai_dispatch_allowed(policy, Plain, Local));
            assert!(is_ai_dispatch_allowed(policy, Plain, Remote));
        }

        for class in [Encrypted, SignedOnly, Unknown] {
            assert!(!is_ai_dispatch_allowed(AiPolicy::Off, class, Local));
            assert!(!is_ai_dispatch_allowed(AiPolicy::Off, class, Remote));
            assert!(is_ai_dispatch_allowed(AiPolicy::Local, class, Local));
            assert!(!is_ai_dispatch_allowed(AiPolicy::Local, class, Remote));
            assert!(is_ai_dispatch_allowed(AiPolicy::All, class, Local));
            assert!(is_ai_dispatch_allowed(AiPolicy::All, class, Remote));
        }
    }

    #[test]
    fn most_restrictive_dominance_and_empty_fail_closed() {
        use ProtectedMailClass::*;
        assert_eq!(most_restrictive_of(&[]), Unknown);
        assert_eq!(most_restrictive_of(&[Plain, Plain]), Plain);
        assert_eq!(most_restrictive_of(&[Plain, SignedOnly]), SignedOnly);
        assert_eq!(most_restrictive_of(&[Plain, Unknown, SignedOnly]), Unknown);
        assert_eq!(
            most_restrictive_of(&[Plain, SignedOnly, Unknown, Encrypted]),
            Encrypted
        );
    }

    #[test]
    fn live_gate_reflects_updates_and_local_only() {
        let gate = AiPolicyGate::new(AiPolicy::All);
        let remote_enc =
            DispatchContext::new(ProtectedMailClass::Encrypted, TargetLocality::Remote);
        assert!(gate.check(false, remote_enc).is_ok());
        assert!(gate.check(true, remote_enc).is_err());

        gate.set(AiPolicy::Local);
        assert!(gate.check(false, remote_enc).is_err());
        let local_enc = DispatchContext::new(ProtectedMailClass::Encrypted, TargetLocality::Local);
        assert!(gate.check(false, local_enc).is_ok());

        gate.set(AiPolicy::Off);
        assert!(gate.check(false, local_enc).is_err());
    }

    fn most_restrictive_of(classes: &[ProtectedMailClass]) -> ProtectedMailClass {
        ProtectedMailClass::most_restrictive_of(classes)
    }
}
