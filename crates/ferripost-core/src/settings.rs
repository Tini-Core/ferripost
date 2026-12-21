//! Typed settings allowlist and validation.
//!
//! Allowlist of setting keys the renderer may reach via settings:get /
//! settings:set. Everything else is strictly main-process internal (OAuth
//! client config, budgets, notification thresholds, `images.allow.*`).
//! Dynamic families (per account) follow strict patterns; the account ID is
//! always a positive integer without a leading zero. Enum-shaped settings
//! check the value too, not only the key. The dead `SECRET_EXACT` pathway of
//! the original implementation is deliberately not ported.

use std::borrow::Cow;

use crate::util::{https_address, parse_meeting_rooms};
use crate::{
    AiPolicy, AppError, KeyLookup, Language, ORG_CONFIG, RemoteImages, SettingsKey, SettingsValue,
    UserFacingError,
};

/// Whether the renderer may write a key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Writable,
    Readonly,
}

/// Value validation rule of a setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueRule {
    /// '0' | '1'.
    Bool,
    /// One of a fixed set of strings.
    Enum(&'static [&'static str]),
    /// followup.waitDays: 1..=90, no leading zeros.
    WaitDays,
    /// Bounded plain JSON object (not an array, not null).
    JsonObject { max_bytes: usize },
    /// Empty or an already-normalised https address (meetings.jitsiServer).
    HttpsAddressOrEmpty,
    /// meetings.rooms: a valid JSON list of meeting rooms.
    MeetingRooms,
    /// Bound free text in UTF-16 code units.
    Text { max_utf16_units: usize },
}

/// Typed description of one renderer-reachable setting key.
#[derive(Clone, Debug)]
pub struct SettingDescriptor {
    /// The exact key, or the full dynamic key for pattern families.
    pub key: Cow<'static, str>,
    pub access: Access,
    /// `None` for readonly keys (their values are never renderer-written).
    pub rule: Option<ValueRule>,
    /// The domain key an organization policy can lock.
    pub policy: Option<SettingsKey>,
}

impl SettingDescriptor {
    const fn writable(key: &'static str, rule: ValueRule) -> Self {
        Self {
            key: Cow::Borrowed(key),
            access: Access::Writable,
            rule: Some(rule),
            policy: None,
        }
    }

    const fn managed(key: &'static str, rule: ValueRule, policy: SettingsKey) -> Self {
        Self {
            key: Cow::Borrowed(key),
            access: Access::Writable,
            rule: Some(rule),
            policy: Some(policy),
        }
    }

    const fn readonly(key: &'static str) -> Self {
        Self {
            key: Cow::Borrowed(key),
            access: Access::Readonly,
            rule: None,
            policy: None,
        }
    }
}

const BOOL: ValueRule = ValueRule::Bool;

/// Bound for free-text model IDs (ai.*Model), in UTF-16 code units.
const MAX_MODEL_ID_UNITS: usize = 512;
/// Compose draft JSON limit in UTF-16 code units.
const MAX_COMPOSE_DRAFT_UNITS: usize = 100_000;
/// Bound for per-account signatures (sig.<id>) in UTF-16 code units. Allows
/// image signatures (data URIs up to ~85,000 chars).
const MAX_SIGNATURE_UNITS: usize = 100_000;
/// Bound for per-account AI style instructions in UTF-16 code units.
const MAX_STYLE_INSTRUCTIONS_UNITS: usize = 20_000;

/// All exact keys the renderer may reach: 43 writable + 11 readonly.
/// Writable keys the organization can lock carry their domain `SettingsKey`.
pub static SETTINGS: &[SettingDescriptor] = &[
    SettingDescriptor::writable("ui.showList", BOOL),
    SettingDescriptor::writable("ui.showRail", BOOL),
    SettingDescriptor::writable("ui.language", ValueRule::Enum(&["de", "en"])),
    SettingDescriptor::writable("keyboard.singleKeys", BOOL),
    SettingDescriptor::writable(
        "ui.colorTheme",
        ValueRule::Enum(&["ferripost", "paper", "nord", "catppuccin", "contrast"]),
    ),
    SettingDescriptor::writable(
        "ui.colorMode",
        ValueRule::Enum(&["light", "dark", "system"]),
    ),
    SettingDescriptor::writable("ui.density", ValueRule::Enum(&["comfortable", "compact"])),
    SettingDescriptor::writable("ui.sidebarOpen", BOOL),
    SettingDescriptor::writable(
        "ui.textSize",
        ValueRule::Enum(&["default", "large", "larger"]),
    ),
    SettingDescriptor::writable("ui.paneWidths", ValueRule::JsonObject { max_bytes: 512 }),
    SettingDescriptor::writable("ui.railByView", ValueRule::JsonObject { max_bytes: 512 }),
    SettingDescriptor::writable("mail.showFolders", BOOL),
    SettingDescriptor::writable("ferripost.onboarded", BOOL),
    SettingDescriptor::writable("ferripost.onboardingStarted", BOOL),
    SettingDescriptor::writable("mail.remoteImagesDefault", BOOL),
    SettingDescriptor::writable("mail.remoteImagesVerifiedOnly", BOOL),
    SettingDescriptor::writable("privacy.stripLinkTracking", BOOL),
    SettingDescriptor::managed(
        "pgp.aiPolicy",
        ValueRule::Enum(&["local", "all", "off"]),
        SettingsKey::AiPolicy,
    ),
    SettingDescriptor::managed("pgp.autocrypt", BOOL, SettingsKey::Autocrypt),
    SettingDescriptor::managed("pgp.encryptDefault", BOOL, SettingsKey::EncryptDefault),
    SettingDescriptor::managed(
        "pgp.keyLookup",
        ValueRule::Enum(&["wkd+keyserver", "wkd", "off"]),
        SettingsKey::KeyLookup,
    ),
    SettingDescriptor::managed("pgp.postQuantum", BOOL, SettingsKey::PostQuantum),
    SettingDescriptor::writable("smime.sign", BOOL),
    SettingDescriptor::writable("ai.zdrOnly", BOOL),
    SettingDescriptor::writable(
        "ai.triageModel",
        ValueRule::Text {
            max_utf16_units: MAX_MODEL_ID_UNITS,
        },
    ),
    SettingDescriptor::writable(
        "ai.draftModel",
        ValueRule::Text {
            max_utf16_units: MAX_MODEL_ID_UNITS,
        },
    ),
    SettingDescriptor::writable(
        "ai.sttModel",
        ValueRule::Text {
            max_utf16_units: MAX_MODEL_ID_UNITS,
        },
    ),
    SettingDescriptor::writable(
        "ai.triageProvider",
        ValueRule::Enum(&["apple", "openrouter"]),
    ),
    SettingDescriptor::writable("followup.waitDays", ValueRule::WaitDays),
    SettingDescriptor::writable("tasks.autoCreate", BOOL),
    SettingDescriptor::writable("ai.draftUseCalendar", BOOL),
    SettingDescriptor::writable("ai.localThinking", ValueRule::Enum(&["off", "writing"])),
    SettingDescriptor::writable(
        "compose.draft",
        ValueRule::Text {
            max_utf16_units: MAX_COMPOSE_DRAFT_UNITS,
        },
    ),
    SettingDescriptor::writable("notifications.hideContent", BOOL),
    SettingDescriptor::writable("security.autoJunk", BOOL),
    SettingDescriptor::writable("calendar.guestUpdates", ValueRule::Enum(&["ask", "auto"])),
    SettingDescriptor::writable("calendar.showDeclined", BOOL),
    SettingDescriptor::writable("meetings.jitsiServer", ValueRule::HttpsAddressOrEmpty),
    SettingDescriptor::writable("meetings.rooms", ValueRule::MeetingRooms),
    SettingDescriptor::writable("updates.autoCheck", BOOL),
    SettingDescriptor::writable("ui.expertSettings", BOOL),
    SettingDescriptor::writable("ai.enabled", BOOL),
    SettingDescriptor::writable("followup.enabled", BOOL),
    // Readonly: written only by main via its own channels.
    SettingDescriptor::readonly("ai.styleProfile"),
    SettingDescriptor::readonly("ai.styleMeta"),
    SettingDescriptor::readonly("ai.triageProfile"),
    SettingDescriptor::readonly("ai.draftProfile"),
    SettingDescriptor::readonly("ai.sttProfile"),
    SettingDescriptor::readonly("ai.decisionProfile"),
    SettingDescriptor::readonly("privacy.localOnly"),
    SettingDescriptor::readonly("security.appLock"),
    SettingDescriptor::readonly("security.appLockMinutes"),
    SettingDescriptor::readonly("ui.layout"),
    SettingDescriptor::readonly("ui.theme"),
];

/// Dynamic key families (per account). The ID is `[1-9][0-9]{0,9}`: a
/// positive integer without a leading zero, at most 10 digits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyPattern {
    /// sig.<id> — per-account signature.
    Signature,
    /// ai.styleInstructions.<id> — per-account AI style instructions.
    StyleInstructions,
    /// ai.style.learn.<id> — per-account style learning switch ('0'|'1').
    StyleLearn,
    /// ai.styleProfile.<id> — readonly, computed by main.
    StyleProfile,
    /// ai.styleMeta.<id> — readonly, computed by main.
    StyleMeta,
}

impl KeyPattern {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Signature => "sig.",
            Self::StyleInstructions => "ai.styleInstructions.",
            Self::StyleLearn => "ai.style.learn.",
            Self::StyleProfile => "ai.styleProfile.",
            Self::StyleMeta => "ai.styleMeta.",
        }
    }

    pub fn access(self) -> Access {
        match self {
            Self::Signature | Self::StyleInstructions | Self::StyleLearn => Access::Writable,
            Self::StyleProfile | Self::StyleMeta => Access::Readonly,
        }
    }

    pub fn rule(self) -> Option<ValueRule> {
        match self {
            Self::Signature => Some(ValueRule::Text {
                max_utf16_units: MAX_SIGNATURE_UNITS,
            }),
            Self::StyleInstructions => Some(ValueRule::Text {
                max_utf16_units: MAX_STYLE_INSTRUCTIONS_UNITS,
            }),
            Self::StyleLearn => Some(BOOL),
            Self::StyleProfile | Self::StyleMeta => None,
        }
    }
}

const ALL_PATTERNS: [KeyPattern; 5] = [
    KeyPattern::Signature,
    KeyPattern::StyleInstructions,
    KeyPattern::StyleLearn,
    KeyPattern::StyleProfile,
    KeyPattern::StyleMeta,
];

fn valid_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 10
        && id.bytes().all(|b| b.is_ascii_digit())
        && !id.starts_with('0')
}

/// The pattern family a dynamic key belongs to, if any.
pub fn match_pattern(key: &str) -> Option<KeyPattern> {
    ALL_PATTERNS
        .into_iter()
        .find(|p| key.strip_prefix(p.prefix()).is_some_and(valid_account_id))
}

/// The descriptor for any renderer-reachable key, exact or patterned.
pub fn describe(key: &str) -> Option<SettingDescriptor> {
    if let Some(d) = SETTINGS.iter().find(|d| d.key == key) {
        return Some(d.clone());
    }
    let pattern = match_pattern(key)?;
    Some(SettingDescriptor {
        key: Cow::Owned(key.to_owned()),
        access: pattern.access(),
        rule: pattern.rule(),
        policy: None,
    })
}

/// Keys the renderer may read (writable + readonly).
pub fn is_readable(key: &str) -> bool {
    describe(key).is_some()
}

/// Keys the renderer may read AND write.
pub fn is_writable(key: &str) -> bool {
    describe(key).is_some_and(|d| d.access == Access::Writable)
}

fn rule_allows(rule: &ValueRule, value: &str) -> bool {
    match rule {
        ValueRule::Bool => matches!(value, "0" | "1"),
        ValueRule::Enum(options) => options.contains(&value),
        ValueRule::WaitDays => valid_wait_days(value),
        ValueRule::JsonObject { max_bytes } => {
            value.len() <= *max_bytes
                && serde_json::from_str::<serde_json::Value>(value).is_ok_and(|v| v.is_object())
        }
        ValueRule::HttpsAddressOrEmpty => {
            value.is_empty() || https_address(Some(value)).as_deref() == Some(value)
        }
        ValueRule::MeetingRooms => parse_meeting_rooms(Some(value)).is_some(),
        ValueRule::Text { max_utf16_units } => value.encode_utf16().count() <= *max_utf16_units,
    }
}

fn valid_wait_days(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 1 || bytes.len() == 2)
        && bytes[0] != b'0'
        && bytes.iter().all(|b| b.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|n| (1..=90).contains(&n))
}

/// Value check for a known key, like `assertSettingValue`: keys without a
/// rule accept anything.
pub fn validate_value(key: &str, value: &str) -> Result<(), AppError> {
    let Some(descriptor) = describe(key) else {
        return Err(forbidden_key_error());
    };
    if let Some(rule) = descriptor.rule
        && !rule_allows(&rule, value)
    {
        return Err(forbidden_key_error());
    }
    Ok(())
}

/// Short bilingual error for a rejected key or value — the IPC layer returns
/// only this message.
fn forbidden_key_error() -> AppError {
    AppError::User(UserFacingError {
        de: "Zugriff auf diesen Einstellungs-Schlüssel ist nicht erlaubt".to_owned(),
        en: "Access to this setting key is not allowed".to_owned(),
    })
}

/// Whether an organization policy locks this key against user mutation.
pub fn policy_locked(key: &str) -> bool {
    describe(key)
        .and_then(|d| d.policy)
        .is_some_and(|k| ORG_CONFIG.encryption.manages(k))
}

/// Validate the key, check organization policy and validate the value, in order.
pub fn check_set(key: &str, value: &str) -> Result<(), AppError> {
    if !is_writable(key) {
        return Err(forbidden_key_error());
    }
    if policy_locked(key) {
        return Err(AppError::PolicyDenied);
    }
    validate_value(key, value)
}

/// The settings:get pipeline: readable keys only.
pub fn check_get(key: &str) -> Result<(), AppError> {
    if is_readable(key) {
        Ok(())
    } else {
        Err(forbidden_key_error())
    }
}

// ---------------------------------------------------------------------------
// Bridge to the typed domain settings (domain.rs)
// ---------------------------------------------------------------------------

impl SettingsKey {
    /// The renderer-facing string key of this typed setting.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Language => "ui.language",
            Self::SidebarOpen => "ui.sidebarOpen",
            Self::ShowList => "ui.showList",
            Self::ShowRail => "ui.showRail",
            Self::LocalOnly => "privacy.localOnly",
            Self::RemoteImagesDefault => "mail.remoteImagesDefault",
            Self::EncryptDefault => "pgp.encryptDefault",
            Self::Autocrypt => "pgp.autocrypt",
            Self::KeyLookup => "pgp.keyLookup",
            Self::PostQuantum => "pgp.postQuantum",
            Self::AiPolicy => "pgp.aiPolicy",
        }
    }

    /// The typed setting behind a renderer-facing string key.
    pub fn from_key_str(key: &str) -> Option<Self> {
        Some(match key {
            "ui.language" => Self::Language,
            "ui.sidebarOpen" => Self::SidebarOpen,
            "ui.showList" => Self::ShowList,
            "ui.showRail" => Self::ShowRail,
            "privacy.localOnly" => Self::LocalOnly,
            "mail.remoteImagesDefault" => Self::RemoteImagesDefault,
            "pgp.encryptDefault" => Self::EncryptDefault,
            "pgp.autocrypt" => Self::Autocrypt,
            "pgp.keyLookup" => Self::KeyLookup,
            "pgp.postQuantum" => Self::PostQuantum,
            "pgp.aiPolicy" => Self::AiPolicy,
            _ => return None,
        })
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

impl SettingsValue {
    /// Parses a stored string value into the typed value of `key`.
    pub fn parse(key: SettingsKey, raw: &str) -> Option<Self> {
        Some(match key {
            SettingsKey::Language => match raw {
                "de" => Self::Language(Some(Language::De)),
                "en" => Self::Language(Some(Language::En)),
                _ => return None,
            },
            SettingsKey::SidebarOpen => Self::SidebarOpen(parse_bool(raw)?),
            SettingsKey::ShowList => Self::ShowList(parse_bool(raw)?),
            SettingsKey::ShowRail => Self::ShowRail(parse_bool(raw)?),
            SettingsKey::LocalOnly => Self::LocalOnly(parse_bool(raw)?),
            // '1' allows remote images and '0' blocks them.
            SettingsKey::RemoteImagesDefault => Self::RemoteImagesDefault(match raw {
                "1" => RemoteImages::Allow,
                "0" => RemoteImages::Block,
                _ => return None,
            }),
            SettingsKey::EncryptDefault => Self::EncryptDefault(parse_bool(raw)?),
            SettingsKey::Autocrypt => Self::Autocrypt(parse_bool(raw)?),
            SettingsKey::KeyLookup => Self::KeyLookup(match raw {
                "wkd+keyserver" => KeyLookup::WkdAndKeyserver,
                "wkd" => KeyLookup::Wkd,
                "off" => KeyLookup::Off,
                _ => return None,
            }),
            SettingsKey::PostQuantum => Self::PostQuantum(parse_bool(raw)?),
            SettingsKey::AiPolicy => Self::AiPolicy(match raw {
                "local" => AiPolicy::Local,
                "all" => AiPolicy::All,
                "off" => AiPolicy::Off,
                _ => return None,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_covers_exact_and_pattern_keys() {
        // 43 writable + 11 readonly exact keys.
        assert_eq!(
            SETTINGS
                .iter()
                .filter(|d| d.access == Access::Writable)
                .count(),
            43
        );
        assert_eq!(
            SETTINGS
                .iter()
                .filter(|d| d.access == Access::Readonly)
                .count(),
            11
        );
        assert!(is_writable("ui.showList"));
        assert!(is_writable("meetings.rooms"));
        assert!(is_readable("privacy.localOnly"));
        assert!(!is_writable("privacy.localOnly"));
        assert!(!is_readable("google.clientSecret"));
        assert!(!is_readable("openrouter.apiKey")); // SECRET_EXACT dropped
        // Patterns: valid IDs only.
        assert!(is_writable("sig.1"));
        assert!(is_writable("sig.1234567890"));
        assert!(!is_writable("sig.0"));
        assert!(!is_writable("sig.01"));
        assert!(!is_writable("sig.12345678901"));
        assert!(!is_writable("sig."));
        assert!(!is_writable("sig.abc"));
        assert_eq!(
            match_pattern("ai.style.learn.7"),
            Some(KeyPattern::StyleLearn)
        );
        assert!(is_writable("ai.styleInstructions.3"));
        assert!(is_readable("ai.styleProfile.3"));
        assert!(!is_writable("ai.styleProfile.3"));
        assert!(is_readable("ai.styleMeta.9"));
    }

    #[test]
    fn validates_setting_values() {
        // Booleans.
        assert!(validate_value("ui.showList", "0").is_ok());
        assert!(validate_value("ui.showList", "1").is_ok());
        assert!(validate_value("ui.showList", "true").is_err());
        assert!(validate_value("ui.showList", "2").is_err());
        // Enums.
        assert!(validate_value("ui.language", "de").is_ok());
        assert!(validate_value("ui.language", "fr").is_err());
        assert!(validate_value("ui.colorTheme", "paper").is_ok());
        assert!(validate_value("ui.colorTheme", "dracula").is_err());
        assert!(validate_value("pgp.keyLookup", "wkd+keyserver").is_ok());
        assert!(validate_value("pgp.keyLookup", "keyserver").is_err());
        // waitDays: 1..=90, no leading zeros, at most two digits.
        for ok in ["1", "9", "10", "90"] {
            assert!(validate_value("followup.waitDays", ok).is_ok(), "{ok}");
        }
        for bad in ["0", "91", "100", "01", " 5", "5 "] {
            assert!(validate_value("followup.waitDays", bad).is_err(), "{bad}");
        }
        // Bounded plain JSON objects.
        assert!(validate_value("ui.paneWidths", r#"{"list":300,"rail":64}"#).is_ok());
        assert!(validate_value("ui.paneWidths", "[1,2]").is_err());
        assert!(validate_value("ui.paneWidths", "null").is_err());
        assert!(validate_value("ui.paneWidths", "not json").is_err());
        assert!(
            validate_value(
                "ui.paneWidths",
                &format!("{{\"a\":\"{}\"}}", "x".repeat(600))
            )
            .is_err()
        );
        // Jitsi server: empty or an already-normalised https address (the
        // normalised form of a bare host carries the trailing slash).
        assert!(validate_value("meetings.jitsiServer", "").is_ok());
        assert!(validate_value("meetings.jitsiServer", "https://meet.jit.si/").is_ok());
        assert!(validate_value("meetings.jitsiServer", "https://meet.jit.si").is_err());
        assert!(validate_value("meetings.jitsiServer", "http://meet.jit.si/").is_err());
        // Meeting rooms.
        assert!(validate_value("meetings.rooms", "").is_ok());
        assert!(
            validate_value(
                "meetings.rooms",
                r#"[{"name":"Standup","url":"https://meet.jit.si/x"}]"#
            )
            .is_ok()
        );
        assert!(validate_value("meetings.rooms", "{}").is_err());
        // Pattern values.
        assert!(validate_value("ai.style.learn.4", "1").is_ok());
        assert!(validate_value("ai.style.learn.4", "yes").is_err());
        assert!(validate_value("sig.4", &"x".repeat(100_001)).is_err());
        assert!(validate_value("sig.4", "Best regards").is_ok());
        // Unknown keys are rejected.
        assert!(validate_value("unknown.key", "1").is_err());
    }

    #[test]
    fn enforces_utf16_unit_limits() {
        // An 85,000-char image signature (data URI) must be accepted.
        let image_sig = format!("<img src=\"data:image/png;base64,{}\">", "A".repeat(85_000));
        assert!(
            validate_value("sig.1", &image_sig).is_ok(),
            "85k-char image signature rejected"
        );
        // A signature over 100,000 UTF-16 units is rejected.
        let too_long_sig = "x".repeat(100_001);
        assert!(validate_value("sig.1", &too_long_sig).is_err());
        // Exactly 100,000 UTF-16 units is accepted.
        let exact_sig = "x".repeat(100_000);
        assert!(validate_value("sig.1", &exact_sig).is_ok());

        // A multibyte (umlaut/CJK) compose draft of >50k chars must be accepted.
        // Each CJK char is 1 UTF-16 unit but 3 UTF-8 bytes; each umlaut is 1 unit, 2 bytes.
        let cjk_draft = "こんにちは世界".repeat(10_000); // 70,000 chars = 70,000 UTF-16 units
        assert!(
            validate_value("compose.draft", &cjk_draft).is_ok(),
            "70k-char CJK compose draft rejected (was measured in UTF-8 bytes before)"
        );
        let umlaut_draft = "Grüße".repeat(20_000); // 100,000 chars = 100,000 UTF-16 units
        assert!(
            validate_value("compose.draft", &umlaut_draft).is_ok(),
            "100k-char umlaut compose draft rejected"
        );
        // Over 100,000 UTF-16 units is rejected.
        let too_long_draft = "あ".repeat(100_001);
        assert!(validate_value("compose.draft", &too_long_draft).is_err());

        // AI style instructions: 20,000 UTF-16 units max.
        let style_ok = "Stil".repeat(5_000); // 20,000 chars = 20,000 UTF-16 units
        assert!(validate_value("ai.styleInstructions.1", &style_ok).is_ok());
        let style_too_long = "Stil".repeat(5_001); // 20,004 UTF-16 units
        assert!(validate_value("ai.styleInstructions.1", &style_too_long).is_err());

        // Model IDs still bounded (512 UTF-16 units).
        assert!(validate_value("ai.triageModel", &"m".repeat(512)).is_ok());
        assert!(validate_value("ai.triageModel", &"m".repeat(513)).is_err());
    }

    #[test]
    fn check_set_enforces_allowlist_policy_and_values() {
        // Unknown and readonly keys are forbidden.
        assert!(check_set("google.clientId", "x").is_err());
        assert!(check_set("privacy.localOnly", "1").is_err());
        assert!(check_get("privacy.localOnly").is_ok());
        assert!(check_get("google.clientId").is_err());
        // Invalid values are forbidden even on writable keys.
        assert!(check_set("ui.language", "fr").is_err());
        assert!(check_set("ui.language", "de").is_ok());
        // The default org config locks nothing.
        assert!(!policy_locked("pgp.encryptDefault"));
        assert!(check_set("pgp.encryptDefault", "1").is_ok());
        // A locking org config denies mutation with PolicyDenied.
        let config = crate::OrgConfig::parse(
            r#"{"encryption":{"enforce":true,"encryptByDefault":true,"autocrypt":false}}"#,
        )
        .expect("valid policy");
        assert!(config.encryption.manages(SettingsKey::EncryptDefault));
        assert!(config.encryption.manages(SettingsKey::Autocrypt));
        assert!(!config.encryption.manages(SettingsKey::PostQuantum));
    }

    #[test]
    fn typed_bridge_round_trips() {
        assert_eq!(SettingsKey::Language.as_str(), "ui.language");
        assert_eq!(
            SettingsKey::from_key_str("pgp.keyLookup"),
            Some(SettingsKey::KeyLookup)
        );
        assert_eq!(SettingsKey::from_key_str("unknown"), None);
        assert_eq!(
            SettingsValue::parse(SettingsKey::Language, "de"),
            Some(SettingsValue::Language(Some(Language::De)))
        );
        assert_eq!(
            SettingsValue::parse(SettingsKey::RemoteImagesDefault, "1"),
            Some(SettingsValue::RemoteImagesDefault(RemoteImages::Allow))
        );
        assert_eq!(
            SettingsValue::parse(SettingsKey::KeyLookup, "wkd+keyserver"),
            Some(SettingsValue::KeyLookup(KeyLookup::WkdAndKeyserver))
        );
        assert_eq!(
            SettingsValue::parse(SettingsKey::AiPolicy, "off"),
            Some(SettingsValue::AiPolicy(AiPolicy::Off))
        );
        assert_eq!(SettingsValue::parse(SettingsKey::ShowList, "yes"), None);
        // Every typed key maps to a descriptor in the allowlist.
        for key in [
            SettingsKey::Language,
            SettingsKey::SidebarOpen,
            SettingsKey::ShowList,
            SettingsKey::ShowRail,
            SettingsKey::LocalOnly,
            SettingsKey::RemoteImagesDefault,
            SettingsKey::EncryptDefault,
            SettingsKey::Autocrypt,
            SettingsKey::KeyLookup,
            SettingsKey::PostQuantum,
            SettingsKey::AiPolicy,
        ] {
            assert!(describe(key.as_str()).is_some(), "{} missing", key.as_str());
        }
    }
}
