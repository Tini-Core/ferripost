//! AI access policy for end-to-end encrypted mail.
//!
//! All core policy types and the canonical gate live in `ferripost-core` and are
//! re-exported here so there is a single source of truth across crates.

use ferripost_core::AiProfile;
pub use ferripost_core::{
    AiPolicy, AiPolicyGate, DispatchContext, ProtectedMailClass, TargetLocality,
    TargetLocality as AiTargetLocality, check_ai_dispatch, is_ai_dispatch_allowed, parse_ai_policy,
};

/// Whether one AI profile may receive encrypted content.
pub fn profile_allowed(policy: AiPolicy, profile_is_local: bool) -> bool {
    let target = if profile_is_local {
        TargetLocality::Local
    } else {
        TargetLocality::Remote
    };
    is_ai_dispatch_allowed(policy, ProtectedMailClass::Encrypted, target)
}

/// Whether all selected profiles may receive encrypted content. An unknown
/// profile is not local and therefore fails closed under the default policy.
pub fn encrypted_mail_ai_allowed(
    policy: AiPolicy,
    profiles: &[AiProfile],
    selected_ids: &[&str],
) -> bool {
    selected_ids.iter().all(|id| {
        let is_local = profiles
            .iter()
            .find(|profile| profile.id == *id)
            .is_some_and(|profile| profile.is_local);
        profile_allowed(policy, is_local)
    })
}

/// Localized explanation suitable for a UI when encrypted content is blocked.
pub fn blocked_message() -> ferripost_core::UserFacingError {
    ferripost_core::UserFacingError {
        de: "Diese Unterhaltung ist Ende-zu-Ende-verschlüsselt und geht nur an lokale KI"
            .to_owned(),
        en: "This conversation is end-to-end encrypted and only goes to local AI".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_allowed_matches_the_canonical_gate() {
        assert!(profile_allowed(AiPolicy::All, false));
        assert!(!profile_allowed(AiPolicy::Off, true));
        assert!(profile_allowed(AiPolicy::Local, true));
        assert!(!profile_allowed(AiPolicy::Local, false));
    }
}
