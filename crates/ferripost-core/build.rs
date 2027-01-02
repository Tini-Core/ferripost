#![forbid(unsafe_code)]
#[path = "src/org_schema.rs"]
mod schema;
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    generate_string_keys()?;
    println!("cargo:rerun-if-env-changed=FERRIPOST_ORG_CONFIG");
    println!("cargo:rerun-if-changed=src/org_schema.rs");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let selected = env::var_os("FERRIPOST_ORG_CONFIG").filter(|p| !p.is_empty());
    let path = root.join(
        selected
            .as_deref()
            .unwrap_or_else(|| "build/org-config.json".as_ref()),
    );
    let mut config = if selected.is_none() && !path.try_exists()? {
        println!("cargo:rerun-if-changed=../../build");
        schema::OrgConfig::default()
    } else {
        println!("cargo:rerun-if-changed={}", path.display());
        schema::OrgConfig::parse(&fs::read_to_string(path)?)?
    };
    let clients = root.join("build/oauth-clients.json");
    println!("cargo:rerun-if-changed={}", clients.display());
    config.add_own_clients(schema::OAuth::parse(&fs::read_to_string(clients)?)?);
    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("org.json"),
        serde_json::to_vec(&config)?,
    )?;
    Ok(())
}

/// Keep a single source of truth for the enum and translation order. The
/// generated domain files contain one (StringKey::Variant, en, de) per line.
fn generate_string_keys() -> Result<(), Box<dyn std::error::Error>> {
    let domains = [
        "mail",
        "calendar",
        "invitations",
        "organizer_tools",
        "ferris",
        "onboarding",
        "settings",
        "settings_pages",
        "tech",
        "security",
        "frame",
    ];
    let mut keys = Vec::new();
    let mut tables = Vec::new();
    for domain in domains {
        let path = format!("src/i18n/domains/{domain}.rs");
        println!("cargo:rerun-if-changed={path}");
        tables.push(format!("domains::{domain}::STRINGS"));
        for line in fs::read_to_string(path)?.lines() {
            if let Some(row) = line.trim_start().strip_prefix("(StringKey::") {
                let (key, _) = row.split_once(',').ok_or("malformed i18n row")?;
                keys.push(key.to_owned());
            }
        }
    }
    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("string_keys.rs"),
        format!(
            "#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
         pub enum StringKey {{ {} }}
         impl StringKey {{ pub const COUNT: usize = {}; }}
         pub(crate) static DOMAINS: &[&[(StringKey, &str, &str)]] = &[{}];",
            keys.join(", "),
            keys.len(),
            tables.join(", ")
        ),
    )?;
    Ok(())
}
