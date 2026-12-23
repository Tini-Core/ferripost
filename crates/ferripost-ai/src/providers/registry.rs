//! Profile registry: CRUD over the `ai_profiles` table, keys in the vault

//!
//! Require HTTPS for every non-loopback profile on create and update. - **P0 #03
//! — endpoint-generation-bound keys**: every secret label carries an immutable
//! endpoint generation derived from `sha256(base_url)`
//! (`ai.profile.<id>.g<gen>.apiKey`). A `base_url` change therefore orphans the
//! old key under a different label — a stale profile snapshot, a failed vault
//! delete or a concurrent read can NEVER pair a key with the wrong endpoint.
//! Factories resolve the authoritative profile by ID at dispatch time; a failed
//! vault read DENIES dispatch (never silently treated as absent). - The
//! `local_only` kill-switch is applied when building clients.

use ferripost_core::{AiPolicy, AiPolicyGate, AppError, is_loopback_host};
use ferripost_db::DbHandle;
use ferripost_db::vault::{Secret, SecretVault};
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroizing;

use super::{
    ApiKey, ApiStyle, ChatCompletionsProvider, ProfilePreset, ResponsesProvider, validate_base_url,
};
use crate::budget::BudgetEnforcer;

/// Input for creating/updating a profile.
#[derive(Clone, Debug)]
pub struct ProfileInput {
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    pub is_local: bool,
}

/// Patch for [`ProfileRegistry::update_profile`]; `None` keeps the current value.
#[derive(Clone, Debug, Default)]
pub struct ProfilePatch {
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub api_style: Option<ApiStyle>,
    pub is_local: Option<bool>,
}

/// The immutable endpoint generation of a base URL: the first 16 hex chars
/// of its SHA-256. Bound into every secret label so a URL change orphans
/// the previous generation's key (P0 #03).
pub fn endpoint_generation(base_url: &str) -> String {
    let digest = Sha256::digest(base_url.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Vault label of a profile's API key, bound to the endpoint generation.
///
/// P0 #03: the label includes `g<sha256(base_url)[:16]>` so the key is
/// cryptographically bound to the exact endpoint it was entered for.
pub fn profile_secret_key(profile: &AiProfileLike) -> String {
    let generation = endpoint_generation(&profile.base_url);
    if profile.preset == ProfilePreset::Openrouter {
        format!("openrouter.g{}.apiKey", generation)
    } else {
        format!("ai.profile.{}.g{}.apiKey", profile.id, generation)
    }
}

/// The fields of a profile that determine its vault label.
pub struct AiProfileLike {
    pub id: String,
    pub preset: ProfilePreset,
    pub base_url: String,
}

impl From<&super::AiProfile> for AiProfileLike {
    fn from(p: &super::AiProfile) -> Self {
        Self {
            id: p.id.clone(),
            preset: p.preset,
            base_url: p.base_url.clone(),
        }
    }
}

/// Profile registry backed by the database and the secret vault.
pub struct ProfileRegistry {
    db: Arc<DbHandle>,
    vault: Arc<dyn SecretVault>,
    /// `local_only` kill-switch (live flag, e.g. driven by settings).
    local_only: Arc<AtomicBool>,
    /// Live AI privacy gate shared with every client built by this registry.
    ai_policy: AiPolicyGate,
    /// Transactional budget enforcer wired into every billable client built by
    /// this registry (P1-10).
    budget: Arc<BudgetEnforcer>,
}

impl ProfileRegistry {
    pub fn new(
        db: Arc<DbHandle>,
        vault: Arc<dyn SecretVault>,
        local_only: Arc<AtomicBool>,
    ) -> Self {
        let initial_policy = db
            .read(|conn| Ok(crate::triage::pgp_ai_policy(conn)))
            .unwrap_or(AiPolicy::Local);
        let budget = Arc::new(BudgetEnforcer::new(Arc::clone(&db)));
        Self {
            db,
            vault,
            local_only,
            ai_policy: AiPolicyGate::new(initial_policy),
            budget,
        }
    }

    pub fn with_ai_policy(mut self, ai_policy: AiPolicyGate) -> Self {
        self.ai_policy = ai_policy;
        self
    }

    pub fn with_budget(mut self, budget: Arc<BudgetEnforcer>) -> Self {
        self.budget = budget;
        self
    }

    pub fn ai_policy_gate(&self) -> AiPolicyGate {
        self.ai_policy.clone()
    }

    pub fn set_ai_policy(&self, policy: AiPolicy) {
        self.ai_policy.set(policy);
    }

    pub fn budget_enforcer(&self) -> Arc<BudgetEnforcer> {
        Arc::clone(&self.budget)
    }

    /// Retries any previously failed vault key deletions recorded in
    /// `vault_pending_deletes`. Returns the number of labels successfully swept.
    pub fn sweep_pending_vault_deletes(&self) -> Result<usize, AppError> {
        self.db
            .write_err::<_, ferripost_db::DbError>(|tx| {
                ferripost_db::repos::sweep_pending_vault_deletes(tx, self.vault.as_ref())
            })
            .map_err(Self::map_err)
    }

    /// Removes `label` from the vault; if the vault is transiently unavailable,
    /// persists a retryable cleanup entry in `vault_pending_deletes` so the key
    /// is never silently orphaned.
    fn remove_or_queue_vault_key(&self, label: &str) -> Result<(), AppError> {
        let _ = self.sweep_pending_vault_deletes();
        if self.vault.remove(label).is_ok() {
            return Ok(());
        }
        self.db
            .write_err::<_, ferripost_db::DbError>(|tx| {
                ferripost_db::repos::record_pending_vault_delete(tx, label)
            })
            .map_err(Self::map_err)
    }

    /// The database that holds the profiles and task settings.
    pub fn db(&self) -> &Arc<DbHandle> {
        &self.db
    }

    pub fn local_only(&self) -> bool {
        self.local_only.load(Ordering::SeqCst)
    }

    pub fn set_local_only(&self, value: bool) {
        self.local_only.store(value, Ordering::SeqCst);
    }

    fn map_err<E: std::fmt::Display>(error: E) -> AppError {
        let _ = error;
        AppError::Unavailable
    }

    /// All profiles, in sort order.
    pub fn list_profiles(&self) -> Result<Vec<super::AiProfile>, AppError> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, name, base_url, api_style, is_local, preset, managed
                     FROM ai_profiles ORDER BY sort_order, created_at",
                )?;
                let rows = stmt.query_map([], row_to_profile)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .map_err(Self::map_err)
    }

    pub fn get_profile(&self, id: &str) -> Result<Option<super::AiProfile>, AppError> {
        self.db
            .read(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT id, name, base_url, api_style, is_local, preset, managed
                     FROM ai_profiles WHERE id = ?1",
                        params![id],
                        row_to_profile,
                    )
                    .optional()?)
            })
            .map_err(Self::map_err)
    }

    /// Creates a custom profile. The base URL is validated (HTTPS-only except
    /// loopback) BEFORE anything is stored.
    pub fn create_profile(&self, input: &ProfileInput) -> Result<super::AiProfile, AppError> {
        let base_url = super::normalize_base_url(&input.base_url);
        validate_base_url(&base_url, self.local_only()).map_err(AppError::from)?;
        let id = format!("p_{}", random_hex(10)?);
        let name = clean_name(&input.name);
        self.db
            .write(|tx| {
                let sort_order: i64 = tx.query_row(
                    "SELECT coalesce(max(sort_order), 0) + 1 FROM ai_profiles",
                    [],
                    |r| r.get(0),
                )?;
                tx.execute(
                    "INSERT INTO ai_profiles
                       (id, name, base_url, api_style, is_local, preset, sort_order, created_at, managed)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'custom', ?6, ?7, 0)",
                    params![
                        id,
                        name,
                        base_url,
                        input.api_style.as_str(),
                        if input.is_local { 1 } else { 0 },
                        sort_order,
                        now_millis(),
                    ],
                )?;
                Ok(())
            })
            .map_err(Self::map_err)?;
        self.get_profile(&id)?.ok_or(AppError::Unavailable)
    }

    /// Updates a profile. Managed profiles are fully locked; the OpenRouter
    /// preset keeps its URL/style/local flag. **A changed base URL orphans
    /// the stored API key under its old endpoint generation** (P0 #03: the
    /// generation-bound label changes with the URL, so the old key can never
    /// be resolved for the new endpoint — best-effort vault cleanup removes
    /// the orphaned label).
    pub fn update_profile(
        &self,
        id: &str,
        patch: &ProfilePatch,
    ) -> Result<super::AiProfile, AppError> {
        let current = self.get_profile(id)?.ok_or(AppError::InvalidInput)?;
        if current.managed {
            return Ok(current);
        }
        let builtin = current.preset == ProfilePreset::Openrouter;
        let next = super::AiProfile {
            id: current.id.clone(),
            name: patch
                .name
                .as_deref()
                .map(clean_name)
                .unwrap_or_else(|| current.name.clone()),
            base_url: if !builtin {
                patch
                    .base_url
                    .as_deref()
                    .map(super::normalize_base_url)
                    .unwrap_or_else(|| current.base_url.clone())
            } else {
                current.base_url.clone()
            },
            api_style: if !builtin {
                patch.api_style.unwrap_or(current.api_style)
            } else {
                current.api_style
            },
            is_local: if !builtin {
                patch.is_local.unwrap_or(current.is_local)
            } else {
                current.is_local
            },
            preset: current.preset,
            managed: current.managed,
        };
        if next.base_url != current.base_url {
            validate_base_url(&next.base_url, self.local_only()).map_err(AppError::from)?;
        }
        let url_changed = next.base_url != current.base_url;
        // P0 #03: the OLD generation's label (computed from the OLD base_url).
        let old_secret_key = profile_secret_key(&AiProfileLike::from(&current));
        let had_key = self.has_key(&old_secret_key);
        self.db
            .write(|tx| {
                tx.execute(
                    "UPDATE ai_profiles SET name = ?1, base_url = ?2, api_style = ?3, is_local = ?4
                     WHERE id = ?5",
                    params![
                        next.name,
                        next.base_url,
                        next.api_style.as_str(),
                        if next.is_local { 1 } else { 0 },
                        id,
                    ],
                )?;
                Ok(())
            })
            .map_err(Self::map_err)?;
        // P0 #03 / P1-10: reclaim the orphaned old-generation key. If vault
        // removal fails transiently, durably queue it in `vault_pending_deletes`
        // so it is never silently orphaned.
        if url_changed && had_key {
            self.remove_or_queue_vault_key(&old_secret_key)?;
        }
        self.get_profile(id)?.ok_or(AppError::Unavailable)
    }

    /// Deletes a custom profile with its key. The OpenRouter preset and
    /// managed profiles cannot be deleted.
    pub fn delete_profile(&self, id: &str) -> Result<(), AppError> {
        let current = self.get_profile(id)?.ok_or(AppError::InvalidInput)?;
        if current.preset == ProfilePreset::Openrouter || current.managed {
            return Err(AppError::PolicyDenied);
        }
        let secret_key = profile_secret_key(&AiProfileLike::from(&current));
        self.db
            .write(|tx| {
                tx.execute("DELETE FROM ai_profiles WHERE id = ?1", params![id])?;
                Ok(())
            })
            .map_err(Self::map_err)?;
        self.remove_or_queue_vault_key(&secret_key)?;
        Ok(())
    }

    /// Stores a profile's API key in the vault under its CURRENT endpoint
    /// generation label (zeroized buffer). The key is bound to the exact
    /// `base_url` the profile has right now (P0 #03).
    pub fn set_profile_key(&self, id: &str, key: &str) -> Result<(), AppError> {
        let profile = self.get_profile(id)?.ok_or(AppError::InvalidInput)?;
        if key.is_empty() {
            return Err(AppError::InvalidInput);
        }
        let secret_key = profile_secret_key(&AiProfileLike::from(&profile));
        let secret: Secret = Zeroizing::new(key.as_bytes().to_vec());
        self.vault.put(&secret_key, secret).map_err(Self::map_err)
    }

    pub fn clear_profile_key(&self, id: &str) -> Result<(), AppError> {
        let profile = self.get_profile(id)?.ok_or(AppError::InvalidInput)?;
        let secret_key = profile_secret_key(&AiProfileLike::from(&profile));
        self.vault.remove(&secret_key).map_err(Self::map_err)
    }

    fn has_key(&self, secret_key: &str) -> bool {
        self.vault
            .get(secret_key)
            .map(|k| k.is_some())
            .unwrap_or(false)
    }

    /// Reads a profile's API key from the vault into a zeroizing wrapper.
    ///
    /// P0 #03: resolves the AUTHORITATIVE profile by ID (never a caller
    /// snapshot) and reads the key under the CURRENT endpoint generation
    /// label. A vault READ FAILURE denies the lookup (returns `Err`) — it is
    /// never silently treated as "no key", which could downgrade an
    /// authenticated dispatch to an unauthenticated one against the wrong
    /// endpoint.
    pub fn api_key_for(&self, profile_id: &str) -> Result<Option<ApiKey>, AppError> {
        let profile = self
            .get_profile(profile_id)?
            .ok_or(AppError::InvalidInput)?;
        let secret_key = profile_secret_key(&AiProfileLike::from(&profile));
        // Vault read failure DENIES — never map to Ok(None).
        let secret = self.vault.get(&secret_key).map_err(Self::map_err)?;
        Ok(secret.map(|s| ApiKey::new(String::from_utf8_lossy(&s).into_owned())))
    }

    /// Resolves the authoritative profile and its current-generation API key
    /// for dispatch. P0 #03: both come from the same fresh DB read, so a
    /// concurrent `base_url` edit cannot pair a stale key with a new endpoint
    /// (or vice versa). A missing profile, a vault read failure, or a
    /// generation mismatch all deny dispatch.
    fn resolve_for_dispatch(
        &self,
        profile_id: &str,
    ) -> Result<(super::AiProfile, Option<ApiKey>), AppError> {
        let profile = self
            .get_profile(profile_id)?
            .ok_or(AppError::InvalidInput)?;
        let secret_key = profile_secret_key(&AiProfileLike::from(&profile));
        // Vault read failure DENIES authenticated dispatch (P0 #03).
        let secret = self.vault.get(&secret_key).map_err(Self::map_err)?;
        let key = secret.map(|s| ApiKey::new(String::from_utf8_lossy(&s).into_owned()));
        Ok((profile, key))
    }

    /// Builds the chat-style client for a profile, resolving the
    /// authoritative profile + current-generation key by ID at dispatch time
    /// (P0 #03: never accepts a stale caller snapshot). The client gets a
    /// LIVE [`LocalOnlyGate`] (P0 #04), not a snapshotted bool.
    pub fn chat_client(
        &self,
        profile_id: &str,
        model: &str,
    ) -> Result<ChatCompletionsProvider, AppError> {
        let (profile, key) = self.resolve_for_dispatch(profile_id)?;
        ChatCompletionsProvider::new(profile, key, self.local_only_gate())
            .map(|c| {
                c.with_default_model(model)
                    .with_ai_policy(self.ai_policy_gate())
                    .with_budget(Arc::clone(&self.budget))
            })
            .map_err(AppError::from)
    }

    /// Builds the Responses-style client for a profile, resolving the
    /// authoritative profile + current-generation key by ID at dispatch time.
    pub fn responses_client(
        &self,
        profile_id: &str,
        model: &str,
    ) -> Result<ResponsesProvider, AppError> {
        let (profile, key) = self.resolve_for_dispatch(profile_id)?;
        ResponsesProvider::new(profile, key, self.local_only_gate())
            .map(|c| {
                c.with_default_model(model)
                    .with_ai_policy(self.ai_policy_gate())
                    .with_budget(Arc::clone(&self.budget))
            })
            .map_err(AppError::from)
    }

    /// The live local_only gate shared with all clients built by this
    /// registry (P0 #04).
    pub fn local_only_gate(&self) -> super::LocalOnlyGate {
        super::LocalOnlyGate::new(Arc::clone(&self.local_only))
    }
}

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<super::AiProfile> {
    let api_style: String = row.get("api_style")?;
    let preset: String = row.get("preset")?;
    Ok(super::AiProfile {
        id: row.get("id")?,
        name: row.get("name")?,
        base_url: row.get("base_url")?,
        api_style: ApiStyle::parse(&api_style).unwrap_or(ApiStyle::Chat),
        is_local: row.get::<_, i64>("is_local")? != 0,
        preset: ProfilePreset::parse(&preset).unwrap_or(ProfilePreset::Custom),
        managed: row.get::<_, i64>("managed").unwrap_or(0) != 0,
    })
}

/// Display name cleaned to a single line, capped at 80 chars.
fn clean_name(raw: &str) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(80).collect()
}

/// Milliseconds since the Unix epoch (created_at columns are ms).
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Random hex id fragment from the OS CSPRNG (fails closed if OS entropy is
/// unavailable — never falls back to weak timestamps).
fn random_hex(len: usize) -> Result<String, AppError> {
    let mut bytes = vec![0u8; len.div_ceil(2)];
    getrandom::getrandom(&mut bytes).map_err(|_| AppError::Unavailable)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()[..len].to_owned())
}

/// Loopback helper re-exported for call sites that pre-validate URLs.
pub fn is_loopback_url(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| is_loopback_host(&h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_db::vault::MemoryVault;
    use std::sync::atomic::AtomicBool;

    fn fixture() -> (
        tempfile::TempDir,
        Arc<DbHandle>,
        Arc<MemoryVault>,
        ProfileRegistry,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.db");
        let db = Arc::new(DbHandle::open(&path, Default::default()).expect("db"));
        let vault = Arc::new(MemoryVault::default());
        let registry = ProfileRegistry::new(
            Arc::clone(&db),
            vault.clone(),
            Arc::new(AtomicBool::new(false)),
        );
        (dir, db, vault, registry)
    }

    #[test]
    fn create_validates_base_url_scheme() {
        let (_dir, _db, _vault, registry) = fixture();
        // Plain HTTP on a non-loopback host is refused (SEC upgrade).
        let evil = ProfileInput {
            name: "Evil".to_owned(),
            base_url: "http://example.com/v1".to_owned(),
            api_style: ApiStyle::Chat,
            is_local: false,
        };
        assert!(registry.create_profile(&evil).is_err());
        // Loopback HTTP is allowed (local Ollama).
        let local = ProfileInput {
            name: "Local".to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            api_style: ApiStyle::Chat,
            is_local: true,
        };
        assert!(registry.create_profile(&local).is_ok());
        // HTTPS anywhere is allowed.
        let cloud = ProfileInput {
            name: "Cloud".to_owned(),
            base_url: "https://api.example.com/v1".to_owned(),
            api_style: ApiStyle::Responses,
            is_local: false,
        };
        assert!(registry.create_profile(&cloud).is_ok());
    }

    #[test]
    fn base_url_change_orphans_the_vault_key() {
        let (_dir, _db, vault, registry) = fixture();
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Cloud".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: false,
            })
            .expect("create");
        registry
            .set_profile_key(&profile.id, "sk-secret-key")
            .expect("set key");
        let old_secret_key = profile_secret_key(&AiProfileLike::from(&profile));
        assert!(vault.get(&old_secret_key).expect("vault").is_some());

        // Changing only the name keeps the key (same generation).
        let updated = registry
            .update_profile(
                &profile.id,
                &ProfilePatch {
                    name: Some("Renamed".to_owned()),
                    ..ProfilePatch::default()
                },
            )
            .expect("update name");
        assert_eq!(updated.name, "Renamed");
        assert!(vault.get(&old_secret_key).expect("vault").is_some());

        // Changing the base URL orphans the key under the OLD generation
        // label (P0 #03). The new generation has no key.
        let updated = registry
            .update_profile(
                &profile.id,
                &ProfilePatch {
                    base_url: Some("https://other.example.com/v1".to_owned()),
                    ..ProfilePatch::default()
                },
            )
            .expect("update url");
        assert_eq!(updated.base_url, "https://other.example.com/v1");
        let new_secret_key = profile_secret_key(&AiProfileLike::from(&updated));
        assert_ne!(
            old_secret_key, new_secret_key,
            "generation must change with URL"
        );
        assert!(
            vault.get(&new_secret_key).expect("vault").is_none(),
            "new generation must have no key (P0 #03)"
        );
    }

    #[test]
    fn stale_profile_snapshot_cannot_resolve_new_generation_key() {
        // P0 #03: a caller holding a STALE profile snapshot (old base_url)
        // must not be able to resolve the key stored under the NEW generation.
        let (_dir, _db, vault, registry) = fixture();
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Cloud".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: false,
            })
            .expect("create");
        registry
            .set_profile_key(&profile.id, "sk-old-endpoint-key")
            .expect("set key");

        // Simulate a stale snapshot taken BEFORE a base_url change.
        let stale_snapshot = profile.clone();

        // Change the base URL and set a NEW key for the new endpoint.
        let updated = registry
            .update_profile(
                &profile.id,
                &ProfilePatch {
                    base_url: Some("https://other.example.com/v1".to_owned()),
                    ..ProfilePatch::default()
                },
            )
            .expect("update url");
        registry
            .set_profile_key(&profile.id, "sk-new-endpoint-key")
            .expect("set new key");

        // The stale snapshot computes the OLD generation label.
        let stale_label = profile_secret_key(&AiProfileLike::from(&stale_snapshot));
        let current_label = profile_secret_key(&AiProfileLike::from(&updated));
        assert_ne!(stale_label, current_label);

        // The old label no longer holds a key (orphaned + cleaned up).
        assert!(vault.get(&stale_label).expect("vault").is_none());
        // The new label holds the new key.
        assert!(vault.get(&current_label).expect("vault").is_some());

        // api_key_for resolves by ID → gets the CURRENT generation's key.
        let key = registry.api_key_for(&profile.id).expect("api_key_for");
        assert!(key.is_some());
        assert_eq!(key.expect("key").exposure(), "sk-new-endpoint-key");
    }

    #[test]
    fn failed_vault_read_denies_dispatch() {
        // P0 #03: a vault read failure must DENY, never silently return None.
        struct FailingVault;
        impl ferripost_db::vault::SecretVault for FailingVault {
            fn get(
                &self,
                _label: &str,
            ) -> Result<Option<ferripost_db::vault::Secret>, ferripost_db::vault::VaultError>
            {
                Err(ferripost_db::vault::VaultError)
            }
            fn put(
                &self,
                _label: &str,
                _value: ferripost_db::vault::Secret,
            ) -> Result<(), ferripost_db::vault::VaultError> {
                Err(ferripost_db::vault::VaultError)
            }
            fn remove(&self, _label: &str) -> Result<(), ferripost_db::vault::VaultError> {
                Err(ferripost_db::vault::VaultError)
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.db");
        let db = Arc::new(DbHandle::open(&path, Default::default()).expect("db"));
        let registry = ProfileRegistry::new(
            Arc::clone(&db),
            Arc::new(FailingVault),
            Arc::new(AtomicBool::new(false)),
        );
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Cloud".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: false,
            })
            .expect("create");
        // api_key_for must ERR (deny), not return Ok(None).
        assert!(registry.api_key_for(&profile.id).is_err());
        // chat_client must also deny.
        assert!(registry.chat_client(&profile.id, "m").is_err());
    }

    #[test]
    fn update_to_insecure_url_is_refused_and_keeps_key() {
        let (_dir, _db, vault, registry) = fixture();
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Cloud".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: false,
            })
            .expect("create");
        registry
            .set_profile_key(&profile.id, "sk-secret-key")
            .expect("set key");
        let result = registry.update_profile(
            &profile.id,
            &ProfilePatch {
                base_url: Some("http://attacker.example.com/v1".to_owned()),
                ..ProfilePatch::default()
            },
        );
        assert!(result.is_err());
        // The profile and its key are untouched.
        let current = registry
            .get_profile(&profile.id)
            .expect("get")
            .expect("profile");
        assert_eq!(current.base_url, "https://api.example.com/v1");
        let secret_key = profile_secret_key(&AiProfileLike::from(&current));
        assert!(vault.get(&secret_key).expect("vault").is_some());
    }

    #[test]
    fn openrouter_preset_cannot_be_deleted_or_repointed() {
        let (_dir, _db, _vault, registry) = fixture();
        let openrouter = registry
            .get_profile("openrouter")
            .expect("get")
            .expect("builtin openrouter profile");
        assert_eq!(openrouter.preset, ProfilePreset::Openrouter);
        assert!(registry.delete_profile("openrouter").is_err());
        // URL/style changes on the builtin are ignored.
        let updated = registry
            .update_profile(
                "openrouter",
                &ProfilePatch {
                    base_url: Some("https://evil.example.com/v1".to_owned()),
                    ..ProfilePatch::default()
                },
            )
            .expect("update");
        assert_eq!(updated.base_url, crate::providers::OPENROUTER_BASE_URL);
    }

    #[test]
    fn local_only_kill_switch_blocks_client_building() {
        let (_dir, _db, _vault, registry) = fixture();
        let profile = registry
            .create_profile(&ProfileInput {
                name: "Cloud".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: false,
            })
            .expect("create");
        assert!(registry.chat_client(&profile.id, "m").is_ok());
        registry.set_local_only(true);
        let result = registry.chat_client(&profile.id, "m");
        assert!(matches!(result, Err(AppError::PolicyDenied)));
        // Loopback profiles still work under local_only.
        let local = registry
            .create_profile(&ProfileInput {
                name: "Local".to_owned(),
                base_url: "http://127.0.0.1:11434/v1".to_owned(),
                api_style: ApiStyle::Chat,
                is_local: true,
            })
            .expect("create local");
        assert!(registry.chat_client(&local.id, "m").is_ok());
    }

    #[test]
    fn secret_labels_are_generation_bound() {
        // P0 #03: labels carry the endpoint generation derived from base_url.
        let openrouter = super::super::AiProfile {
            id: "openrouter".to_owned(),
            name: "OpenRouter".to_owned(),
            base_url: crate::providers::OPENROUTER_BASE_URL.to_owned(),
            api_style: ApiStyle::Chat,
            is_local: false,
            preset: ProfilePreset::Openrouter,
            managed: false,
        };
        let label = profile_secret_key(&AiProfileLike::from(&openrouter));
        assert!(label.starts_with("openrouter.g"));
        assert!(label.ends_with(".apiKey"));

        let custom = super::super::AiProfile {
            id: "p_abc123".to_owned(),
            preset: ProfilePreset::Custom,
            ..openrouter.clone()
        };
        let label = profile_secret_key(&AiProfileLike::from(&custom));
        assert!(label.starts_with("ai.profile.p_abc123.g"));
        assert!(label.ends_with(".apiKey"));

        // A different base_url produces a different generation label.
        let other_url = super::super::AiProfile {
            base_url: "https://other.example.com/v1".to_owned(),
            ..custom.clone()
        };
        assert_ne!(
            profile_secret_key(&AiProfileLike::from(&custom)),
            profile_secret_key(&AiProfileLike::from(&other_url)),
            "different base_url must produce different generation label"
        );
    }

    #[test]
    fn loopback_url_helper() {
        assert!(is_loopback_url("http://127.0.0.1:11434/v1"));
        assert!(is_loopback_url("http://localhost:1234/v1"));
        assert!(!is_loopback_url("https://example.com/v1"));
        assert!(!is_loopback_url("not a url"));
    }
}
