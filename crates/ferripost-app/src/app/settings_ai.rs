//! Ferris: its mode, providers and models.

use std::time::Instant;

use ferripost_ai::providers::registry::{ProfileInput, ProfilePatch, ProfileRegistry};
use ferripost_ai::providers::{ChatCompletionsProvider, ResponsesProvider};
use ferripost_core::AppError;
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_db::DbHandle;
use ferripost_db::repos;
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::settings_ui::{AiAction, FerrisMode};
use crate::shell::Shell;

use super::ai_setup::apply_task_assignment;

impl Shell {
    pub(super) fn handle_ai_action(&mut self, action: AiAction, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        match action {
            AiAction::SwitchMode(mode) => {
                let registry = self.settings.read(cx).registry.clone();
                if switch_ferris_mode(self.services.db(), registry.as_deref(), mode).is_err() {
                    self.save_failed(cx);
                }
                self.hydrate_settings_panels(cx);
                self.refresh_ai_status(cx);
            }

            AiAction::TestHealth => {
                self.refresh_ai_status(cx);
            }

            AiAction::SaveProfile {
                id,
                name,
                base_url,
                api_style,
                is_local,
                api_key,
            } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                let saved_id = match id {
                    Some(existing) => reg
                        .update_profile(
                            &existing,
                            &ProfilePatch {
                                name: Some(name.clone()),
                                base_url: Some(base_url),
                                api_style: Some(api_style),
                                is_local: Some(is_local),
                            },
                        )
                        .map(|p| p.id),
                    None => reg
                        .create_profile(&ProfileInput {
                            name: name.clone(),
                            base_url,
                            api_style,
                            is_local,
                        })
                        .map(|p| p.id),
                };
                if let Ok(pid) = saved_id {
                    if let Some(key) = api_key
                        && reg.set_profile_key(&pid, key.as_str()).is_err()
                    {
                        self.save_failed(cx);
                        self.hydrate_settings_panels(cx);
                        return;
                    }
                    let msg = i18n::fmt(
                        self.state.read(cx).language,
                        StringKey::ToastProfileSaved,
                        &[("name", &name)],
                    );
                    self.push_info_toast(msg, now_ms, cx);
                    self.hydrate_settings_panels(cx);
                } else {
                    self.save_failed(cx);
                }
            }

            AiAction::DeleteProfile { id } => {
                if let Some(reg) = self.settings.read(cx).registry.clone() {
                    if reg.delete_profile(&id).is_err() {
                        self.save_failed(cx);
                    }
                    self.hydrate_settings_panels(cx);
                }
            }

            AiAction::ClearProfileKey { id } => {
                if let Some(reg) = self.settings.read(cx).registry.clone() {
                    if reg.clear_profile_key(&id).is_err() {
                        self.save_failed(cx);
                    }
                    self.hydrate_settings_panels(cx);
                }
            }

            AiAction::LoadModels { profile_id } => {
                let registry = self.services.ai_registry().clone();
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let settings = self.settings.clone();
                let id = profile_id.clone();
                let work = runtime.spawn(async move { profile_models(&registry, &id).await });
                cx.spawn(async move |_, cx| {
                    if let Ok(Some(models)) = work.await {
                        let _ = settings.update(cx, |view, cx| {
                            view.profile_models.insert(profile_id, models);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }

            AiAction::TestProfile { id } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                let Some(rt) = self.services.tokio() else {
                    return;
                };
                let settings = self.settings.clone();
                let pid = id.clone();
                let work = rt.spawn(async move { test_profile_connection(&reg, &pid).await });
                cx.spawn(async move |_, cx| {
                    let res = work.await.ok().flatten();
                    let _ = settings.update(cx, |v, cx| {
                        let lang = v.state.language;
                        if let Some(p) = v.ai_profiles.iter_mut().find(|p| p.id == id) {
                            p.test_status = Some(match res {
                                Some((count, ms)) => i18n::fmt(
                                    lang,
                                    StringKey::ProfileTestOk,
                                    &[("n", &count.to_string()), ("ms", &ms.to_string())],
                                ),
                                None => t(lang, StringKey::SyncFailed).into(),
                            });
                        }
                        cx.notify();
                    });
                })
                .detach();
            }

            AiAction::SetTaskModel {
                task,
                profile_id,
                model,
            } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                if apply_task_assignment(&reg, self.services.db(), &task, &profile_id, &model)
                    .is_ok()
                {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            AiAction::DownloadSearchModel => {
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let services = self.services.clone();
                let work = runtime.spawn(async move {
                    super::background::search_index::fetch_model(&services).await
                });
                cx.spawn(async move |shell, cx| {
                    // The line beside the button tells about a failure.
                    if let Ok(Ok(())) = work.await {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toast_key(StringKey::ToastEmbedReady, cx);
                        });
                    }
                })
                .detach();
            }
        }
    }
}

/// Gives sorting and writing to the models of the chosen mode. Ferris is
/// turned on last, so that it never starts with the models of another mode.
fn switch_ferris_mode(
    db: &DbHandle,
    registry: Option<&ProfileRegistry>,
    mode: FerrisMode,
) -> Result<(), AppError> {
    if let Some(registry) = registry {
        match mode {
            FerrisMode::Off => {}
            FerrisMode::Local => {
                let local = registry.list_profiles()?.into_iter().find(|p| p.is_local);
                let profile = match local {
                    Some(profile) => profile,
                    None => registry.create_profile(&ProfileInput {
                        name: "Ollama".to_owned(),
                        base_url: "http://127.0.0.1:11434/v1".to_owned(),
                        api_style: ferripost_ai::providers::ApiStyle::Chat,
                        is_local: true,
                    })?,
                };
                for (task, key) in [("triage", "ai.triageModel"), ("draft", "ai.draftModel")] {
                    let model = db.read_err(|conn| repos::get_setting(conn, key))?;
                    let model = model.unwrap_or_default();
                    apply_task_assignment(registry, db, task, &profile.id, &model)?;
                }
            }
            FerrisMode::Cloud => {
                apply_task_assignment(registry, db, "triage", "openrouter", "")?;
                apply_task_assignment(registry, db, "draft", "openrouter", "")?;
            }
        }
    }
    let enabled = if mode == FerrisMode::Off { "0" } else { "1" };
    db.write_err(|tx| repos::set_setting(tx, "ai.enabled", enabled))?;
    Ok(())
}

/// Counts the models of a provider and how long the answer took.
async fn test_profile_connection(
    registry: &ProfileRegistry,
    profile_id: &str,
) -> Option<(usize, u128)> {
    let t0 = Instant::now();
    let models = profile_models(registry, profile_id).await?;
    Some((models.len(), t0.elapsed().as_millis()))
}

async fn profile_models(registry: &ProfileRegistry, profile_id: &str) -> Option<Vec<String>> {
    let profile = registry.get_profile(profile_id).ok()??;
    let key = registry.api_key_for(profile_id).ok()?;
    let cancel = CancellationToken::new();
    let models = match profile.api_style {
        ferripost_ai::providers::ApiStyle::Chat => {
            let client = ChatCompletionsProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await
        }
        ferripost_ai::providers::ApiStyle::Responses => {
            let client = ResponsesProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await
        }
    };
    Some(models.ok()?.into_iter().map(|model| model.id).collect())
}
