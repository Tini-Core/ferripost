#[path = "org_schema.rs"]
mod schema;
use crate::{SettingsKey, SettingsValue};
pub use schema::*;
use std::sync::LazyLock;

pub static ORG_CONFIG: LazyLock<OrgConfig> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/org.json")))
        .expect("build.rs serialized this exact schema")
});

impl OrgPolicy {
    pub fn presets(&self) -> impl Iterator<Item = SettingsValue> {
        [
            self.encrypt_by_default.map(SettingsValue::EncryptDefault),
            self.autocrypt.map(SettingsValue::Autocrypt),
            self.key_lookup.map(SettingsValue::KeyLookup),
            self.post_quantum.map(SettingsValue::PostQuantum),
            self.ai_policy.map(SettingsValue::AiPolicy),
        ]
        .into_iter()
        .flatten()
    }
    pub fn manages(&self, key: SettingsKey) -> bool {
        self.enforce && self.presets().any(|v| v.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_policy_and_locks_only_configured_settings() {
        let _ = &*ORG_CONFIG;
        let config = OrgConfig::parse(
            r#"{"encryption":{"enforce":true,"requireEncryption":true,"encryptByDefault":false}}"#,
        )
        .expect("valid policy");
        assert_eq!(config.encryption.encrypt_by_default, Some(true));
        assert!(config.encryption.manages(SettingsKey::EncryptDefault));
        assert!(!config.encryption.manages(SettingsKey::Autocrypt));
        for json in [
            r#"{"unknown":true}"#,
            r#"{"encryption":{"enforc":true}}"#,
            r#"{"updates":{"mode":"url","url":"http://example.invalid"}}"#,
            r#"{"security":{"trustedDomains":["-invalid"]}}"#,
        ] {
            assert!(OrgConfig::parse(json).is_err());
        }
    }
}
