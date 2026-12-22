//! Active AI profile health probing and automatic local Ollama model discovery.
//!
//! Probes only the profiles currently assigned to active tasks (`triage`,
//! `draft`, `decision`, `stt`) so an unused built-in OpenRouter profile never
//! marks local-only setups as cloud or unreachable. When a local server
//! responds and `ai.triageModel` / `ai.draftModel` are blank, installs picked
//! local models automatically.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use ferripost_db::DbError;
use ferripost_db::repos;
use gpui::Context;

use crate::chrome::ai_status::{AiHealth, AiHealthState, AiProvider};
use crate::shell::Shell;

impl Shell {
    /// Pushes fresh `local_only` + health into the top bar and re-probes the
    /// actively assigned AI profiles. Called at startup and on `SettingsChanged`.
    pub(crate) fn refresh_ai_status(&mut self, cx: &mut Context<Self>) {
        let local_only = self
            .services
            .db()
            .read(|conn| {
                repos::get_setting(conn, "privacy.localOnly").map_err(DbError::into_rusqlite)
            })
            .ok()
            .flatten()
            .map(|raw| raw != "0")
            .unwrap_or(true);
        let health = self.ai_health.clone();
        self.top_bar.update(cx, |bar, cx| {
            bar.ai.local_only = local_only;
            bar.ai.health = health;
            cx.notify();
        });
        self.spawn_ai_probe(cx);
    }

    fn show_ai_health(&mut self, health: AiHealth, cx: &mut Context<Self>) {
        self.ai_health = Some(health.clone());
        self.settings.update(cx, |view, cx| {
            view.state.ferris_testing = false;
            view.state.ferris_health = Some(health.clone());
            cx.notify();
        });
        self.top_bar.update(cx, |bar, cx| {
            bar.ai.health = Some(health);
            cx.notify();
        });
        cx.notify();
    }

    /// Probes only the AI profiles currently assigned to active tasks on the
    /// shared Tokio runtime. When a local server (e.g. Ollama) responds and no
    /// triage/draft models have been selected yet, picks installed local models
    /// automatically.
    fn spawn_ai_probe(&mut self, cx: &mut Context<Self>) {
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let registry = self.settings.read(cx).registry.clone();
        let vault = self.services.vault().clone();
        let db = self.services.db().clone();
        self.ai_probe_task = Some(cx.spawn(async move |shell, cx| {
            let (ai_enabled, assigned_ids, missing_models) = db
                .read(|conn| {
                    let get = |k: &str| repos::get_setting(conn, k).ok().flatten();
                    let enabled = get("ai.enabled").is_none_or(|v| v != "0");
                    let mut ids = BTreeSet::new();
                    for k in [
                        "ai.triageProfile",
                        "ai.draftProfile",
                        "ai.decisionProfile",
                        "ai.sttProfile",
                    ] {
                        if let Some(id) = get(k)
                            && !id.is_empty()
                            && id != "apple"
                        {
                            ids.insert(id);
                        }
                    }
                    let triage_prof = get("ai.triageProfile").unwrap_or_default();
                    let draft_prof = get("ai.draftProfile").unwrap_or_default();
                    let triage_empty = get("ai.triageModel").is_none_or(|v| v.trim().is_empty());
                    let draft_empty = get("ai.draftModel").is_none_or(|v| v.trim().is_empty());
                    Ok((
                        enabled,
                        ids,
                        (triage_prof, draft_prof, triage_empty, draft_empty),
                    ))
                })
                .unwrap_or_else(|_| (true, BTreeSet::new(), Default::default()));

            if !ai_enabled {
                let off = AiHealth {
                    state: AiHealthState::Off,
                    remote: false,
                    providers: Vec::new(),
                };
                let _ = shell.update(cx, |shell, cx| {
                    shell.show_ai_health(off, cx);
                });
                return;
            }

            let all_profiles = registry
                .as_ref()
                .and_then(|registry| registry.list_profiles().ok())
                .unwrap_or_default();
            let profiles: Vec<_> = all_profiles
                .into_iter()
                .filter(|p| assigned_ids.contains(&p.id))
                .collect();
            let worker =
                runtime.spawn(async move { probe_profiles_and_models(&vault, &profiles).await });
            let Ok((health, discovered_local_models)) = worker.await else {
                return;
            };

            let (triage_prof, draft_prof, triage_empty, draft_empty) = missing_models;
            let mut auto_filled = false;
            if triage_empty || draft_empty {
                for (pid, models) in &discovered_local_models {
                    if let Some(picked) =
                        ferripost_ai::providers::local_detect::pick_local_models(models)
                    {
                        let fill_triage = triage_empty && *pid == triage_prof;
                        let fill_draft = draft_empty && *pid == draft_prof;
                        if fill_triage || fill_draft {
                            let _ = db.write(|tx| {
                                if fill_triage {
                                    repos::set_setting(tx, "ai.triageModel", &picked.triage)
                                        .map_err(DbError::into_rusqlite)?;
                                }
                                if fill_draft {
                                    repos::set_setting(tx, "ai.draftModel", &picked.draft)
                                        .map_err(DbError::into_rusqlite)?;
                                }
                                Ok(())
                            });
                            auto_filled = true;
                        }
                    }
                }
            }

            let _ = shell.update(cx, |shell, cx| {
                shell.settings.update(cx, |view, _| {
                    view.profile_models.extend(discovered_local_models);
                });
                shell.show_ai_health(health, cx);
                if auto_filled {
                    shell.hydrate_settings_panels(cx);
                }
                cx.notify();
            });
        }));
    }
}

/// Probes every active profile's `GET {base}/models` and returns both the
/// health summary and any model IDs discovered on healthy local servers.
async fn probe_profiles_and_models(
    vault: &Arc<dyn ferripost_db::vault::SecretVault>,
    profiles: &[ferripost_ai::providers::AiProfile],
) -> (AiHealth, Vec<(String, Vec<String>)>) {
    if profiles.is_empty() {
        return (
            AiHealth {
                state: AiHealthState::Off,
                remote: false,
                providers: Vec::new(),
            },
            Vec::new(),
        );
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build();
    let Ok(client) = client else {
        return (
            AiHealth {
                state: AiHealthState::Unreachable,
                remote: profiles.iter().any(|profile| !profile.is_local),
                providers: profiles
                    .iter()
                    .map(|profile| AiProvider {
                        name: profile.name.clone(),
                        local: profile.is_local,
                        ok: false,
                    })
                    .collect(),
            },
            Vec::new(),
        );
    };
    let mut providers = Vec::with_capacity(profiles.len());
    let mut local_models = Vec::new();
    for profile in profiles {
        let (ok, models) = probe_one_profile(&client, vault, profile).await;
        if ok && profile.is_local && !models.is_empty() {
            local_models.push((profile.id.clone(), models));
        }
        providers.push(AiProvider {
            name: profile.name.clone(),
            local: profile.is_local,
            ok,
        });
    }
    let remote = providers.iter().any(|provider| !provider.local);
    let state = if providers.iter().all(|provider| provider.ok) {
        AiHealthState::Ok
    } else {
        AiHealthState::Unreachable
    };
    (
        AiHealth {
            state,
            remote,
            providers,
        },
        local_models,
    )
}

async fn probe_one_profile(
    client: &reqwest::Client,
    vault: &Arc<dyn ferripost_db::vault::SecretVault>,
    profile: &ferripost_ai::providers::AiProfile,
) -> (bool, Vec<String>) {
    let Ok(base) = url::Url::parse(&profile.base_url) else {
        return (false, Vec::new());
    };
    let host = base.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = base.scheme() == "https"
        || (base.scheme() == "http" && ferripost_core::is_loopback_host(&host));
    if !allowed {
        return (false, Vec::new());
    }
    let url = format!("{}/models", base.as_str().trim_end_matches('/'));
    let mut request = client.get(&url).header("Accept", "application/json");
    if !profile.is_local {
        // A remote profile without its stored key cannot answer honestly.
        let key_name = ferripost_ai::providers::registry::profile_secret_key(
            &ferripost_ai::providers::registry::AiProfileLike::from(profile),
        );
        let Ok(Some(key)) = vault.get(&key_name) else {
            return (false, Vec::new());
        };
        let Ok(key) = std::str::from_utf8(key.as_slice()) else {
            return (false, Vec::new());
        };
        request = request.bearer_auth(key);
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => {
            let models = if profile.is_local {
                response
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .and_then(|v| {
                        v.get("data").and_then(|d| d.as_array()).map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    item.get("id").and_then(|id| id.as_str()).map(str::to_owned)
                                })
                                .collect()
                        })
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            (true, models)
        }
        _ => (false, Vec::new()),
    }
}
