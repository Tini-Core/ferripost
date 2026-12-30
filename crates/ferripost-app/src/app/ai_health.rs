//! Active AI profile health probing and automatic local Ollama model discovery.
//!
//! Probes only the profiles currently assigned to active tasks (`triage`,
//! `draft`, `decision`, `stt`) so an unused built-in OpenRouter profile never
//! marks local-only setups as cloud or unreachable. When a local server
//! responds and `ai.triageModel` / `ai.draftModel` are blank, installs picked
//! local models automatically.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use ferripost_db::repos;
use gpui::Context;

use crate::chrome::ai_status::{AiHealth, AiHealthState, AiProvider};
use crate::shell::Shell;

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// What the AI is doing.
#[derive(Default)]
pub(crate) struct Assistant {
    /// The last known state, shown in the top bar.
    health: Option<AiHealth>,
    probe: Option<gpui::Task<()>>,
    pub(super) answer: Option<gpui::Task<()>>,
    pub(super) writing: Option<super::ferris_writes::FerrisWriting>,
    pub(super) task_scan: Option<gpui::Task<()>>,
    /// By the key of the conversation.
    pub(super) summaries: HashMap<String, super::conversation_summary::Summary>,
    /// Counts how far the search index is.
    pub(super) index_status: Option<gpui::Task<()>>,
}

impl Shell {
    /// Pushes fresh `local_only` + health into the top bar and re-probes the
    /// actively assigned AI profiles. Called at startup and on `SettingsChanged`.
    pub(crate) fn refresh_ai_status(&mut self, cx: &mut Context<Self>) {
        let local_only = self
            .services
            .db()
            .read(|conn| repos::get_setting(conn, "privacy.localOnly"))
            .ok()
            .flatten()
            .map(|raw| raw != "0")
            .unwrap_or(true);
        let health = self.assistant.health.clone();
        self.top_bar.update(cx, |bar, cx| {
            bar.ai.local_only = local_only;
            bar.ai.health = health;
            cx.notify();
        });
        self.spawn_ai_probe(cx);
    }

    fn show_ai_health(&mut self, health: AiHealth, cx: &mut Context<Self>) {
        self.assistant.health = Some(health.clone());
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
        self.assistant.probe = Some(cx.spawn(async move |shell, cx| {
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
                            && !matches!(id.as_str(), "apple" | "local")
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
                                    repos::set_setting(tx, "ai.triageModel", &picked.triage)?;
                                }
                                if fill_draft {
                                    repos::set_setting(tx, "ai.draftModel", &picked.draft)?;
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
                    for (id, models) in discovered_local_models {
                        let models = models.into_iter().map(Into::into).collect();
                        view.models.lists.insert(id, Ok(models));
                    }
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
    let mut providers = Vec::with_capacity(profiles.len());
    let mut local_models = Vec::new();
    for profile in profiles {
        let (ok, models) = probe_one_profile(vault, profile).await;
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
    let Ok(client) = ferripost_ai::providers::ai_http_client(&url, PROBE_TIMEOUT) else {
        return (false, Vec::new());
    };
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
                ferripost_ai::providers::stream::read_json_body(response, &Default::default())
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
