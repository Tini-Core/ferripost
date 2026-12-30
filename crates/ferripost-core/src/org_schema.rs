use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use url::Url;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrgConfig {
    pub product_name: Option<String>,
    pub app_id: Option<String>,
    pub executable_name: Option<String>,
    pub updates: Option<Updates>,
    pub links: Option<Links>,
    pub defaults: Option<Defaults>,
    #[serde(default)]
    pub ai_profiles: Vec<AiProfile>,
    pub oauth: Option<OAuth>,
    pub hide_open_router_onboarding: Option<bool>,
    pub security: Option<Security>,
    #[serde(default)]
    pub encryption: OrgPolicy,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum Updates {
    Github { repo: String },
    Url { url: String },
    Off,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Links {
    pub homepage: Option<String>,
    pub support: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Defaults {
    pub local_only: Option<bool>,
    pub ai_enabled_for_new_accounts: Option<bool>,
    pub remote_images_default: Option<RemoteImages>,
    pub language: Option<LanguageDefault>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiProfile {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    pub is_local: bool,
    #[serde(default)]
    pub tasks: BTreeMap<AiTask, String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OAuth {
    pub google: Option<GoogleClient>,
    pub microsoft: Option<PublicClient>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicClient {
    pub client_id: String,
}

/// Google wants the "client secret" of a desktop app too, and does not treat it
/// as a secret: everybody who has the app has it.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoogleClient {
    pub client_id: String,
    pub client_secret: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Security {
    pub brands: BTreeMap<String, Vec<String>>,
    pub trusted_domains: Vec<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct OrgPolicy {
    pub encrypt_by_default: Option<bool>,
    pub autocrypt: Option<bool>,
    pub key_lookup: Option<KeyLookup>,
    pub keyserver: Option<String>,
    pub post_quantum: Option<bool>,
    pub ai_policy: Option<AiPolicy>,
    pub require_encryption: bool,
    pub enforce: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiStyle {
    Chat,
    Responses,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiTask {
    Triage,
    Draft,
    Stt,
    Decision,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteImages {
    Allow,
    Block,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguageDefault {
    Auto,
    De,
    En,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyLookup {
    Off,
    Wkd,
    #[default]
    #[serde(rename = "wkd+keyserver")]
    WkdAndKeyserver,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiPolicy {
    Local,
    Off,
    All,
}

fn valid_url(value: &str, allow_http: bool) -> bool {
    value.len() <= 500
        && Url::parse(value).is_ok_and(|url| {
            (url.scheme() == "https" || (allow_http && url.scheme() == "http"))
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
}

fn domain(value: &mut String) -> bool {
    *value = value.trim().to_ascii_lowercase();
    value.len() <= 253
        && value.contains('.')
        && value.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn slug(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl OrgConfig {
    /// Never echo raw input or deserializer diagnostics into build logs.
    pub fn parse(json: &str) -> Result<Self, &'static str> {
        let mut cfg: Self =
            serde_json::from_str(json).map_err(|_| "invalid organization schema")?;
        if let Some(name) = &mut cfg.product_name {
            *name = name.trim().to_owned();
            if !(1..=60).contains(&name.chars().count()) {
                return Err("invalid productName");
            }
        }
        if let Some(id) = &cfg.app_id
            && (id.len() > 120
                || !id.contains('.')
                || id.split('.').any(|s| {
                    s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                }))
        {
            return Err("invalid appId");
        }
        if let Some(name) = &cfg.executable_name
            && (!slug(name, 60) || !name.as_bytes()[0].is_ascii_alphanumeric())
        {
            return Err("invalid executableName");
        }
        match &cfg.updates {
            Some(Updates::Github { repo })
                if !repo
                    .split_once('/')
                    .is_some_and(|(a, b)| slug(a, 100) && slug(b, 100)) =>
            {
                return Err("invalid updates.repo");
            }
            Some(Updates::Url { url }) if !valid_url(url, false) => {
                return Err("invalid updates.url");
            }
            _ => {}
        }
        if let Some(links) = &cfg.links
            && [&links.homepage, &links.support]
                .into_iter()
                .flatten()
                .any(|url| !valid_url(url, false))
        {
            return Err("invalid links");
        }
        if let Some(oauth) = &cfg.oauth {
            let google = oauth.google.as_ref();
            let ids = [
                google.map(|client| &client.client_id),
                google.and_then(|client| client.client_secret.as_ref()),
                oauth.microsoft.as_ref().map(|client| &client.client_id),
            ];
            if ids
                .into_iter()
                .flatten()
                .any(|id| !(1..=200).contains(&id.len()))
            {
                return Err("invalid public client ID");
            }
        }
        let mut ids = HashSet::new();
        if cfg.ai_profiles.len() > 20 {
            return Err("too many aiProfiles");
        }
        for profile in &mut cfg.ai_profiles {
            profile.name = profile.name.trim().to_owned();
            for model in profile.tasks.values_mut() {
                *model = model.trim().to_owned();
            }
            if !ids.insert(&profile.id)
                || matches!(profile.id.as_str(), "apple" | "local" | "openrouter")
                || !(1..=40).contains(&profile.id.len())
                || !profile
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
                || !(1..=60).contains(&profile.name.chars().count())
                || !valid_url(&profile.base_url, true)
                || profile
                    .tasks
                    .values()
                    .any(|m| !(1..=200).contains(&m.chars().count()))
            {
                return Err("invalid aiProfiles");
            }
        }
        if let Some(security) = &mut cfg.security
            && (security.trusted_domains.len() > 200
                || !security.trusted_domains.iter_mut().all(domain)
                || security.brands.len() > 50
                || security.brands.iter_mut().any(|(brand, domains)| {
                    !(3..=30).contains(&brand.len())
                        || !brand
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                        || !(1..=20).contains(&domains.len())
                        || !domains.iter_mut().all(domain)
                }))
        {
            return Err("invalid security domains");
        }
        if cfg
            .encryption
            .keyserver
            .as_mut()
            .is_some_and(|s| !domain(s))
        {
            return Err("invalid keyserver");
        }
        if cfg.encryption.require_encryption {
            cfg.encryption.encrypt_by_default = Some(true);
        }
        Ok(cfg)
    }
}
