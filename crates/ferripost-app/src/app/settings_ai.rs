//! Ferris: its mode, providers and models.

use std::time::Instant;

use ferripost_ai::dictation::LOCAL;
use ferripost_ai::model_test::{ModelProblem, ModelTest, test_decision_model, test_model};
use ferripost_ai::providers::local_detect::{detect_local_servers, pick_local_models};
use ferripost_ai::providers::registry::{ProfileInput, ProfilePatch, ProfileRegistry};
use ferripost_ai::providers::{ChatCompletionsProvider, ModelInfo, ResponsesProvider};
use ferripost_core::AppError;
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_db::DbHandle;
use ferripost_db::repos;
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::settings_ui::{AiAction, FerrisMode, Outcome, ProfileTest};
use crate::shell::Shell;

use super::ai_setup::apply_task_assignment;

impl Shell {
    pub(super) fn handle_ai_action(&mut self, action: AiAction, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        match action {
            AiAction::SwitchMode(mode) => {
                let registry = self.settings.read(cx).registry.clone();
                let made = match switch_ferris_mode(self.services.db(), registry.as_deref(), mode) {
                    Ok(made) => made,
                    Err(_) => {
                        self.save_failed(cx);
                        None
                    }
                };
                self.settings
                    .update(cx, |view, _| view.models.local_problem = None);
                self.hydrate_settings_panels(cx);
                self.refresh_ai_status(cx);
                if mode == FerrisMode::Local {
                    self.look_for_local_models(made, cx);
                }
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
                test,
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
                let Ok(pid) = saved_id else {
                    self.settings
                        .update(cx, |view, cx| view.profile_saved(None, cx));
                    return;
                };
                if let Some(key) = api_key
                    && reg.set_profile_key(&pid, key.as_str()).is_err()
                {
                    self.settings
                        .update(cx, |view, cx| view.profile_saved(None, cx));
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
                self.settings.update(cx, |view, cx| {
                    view.profile_saved(Some(&pid), cx);
                    // Another address has other models.
                    view.models.lists.remove(&pid);
                });
                self.hydrate_settings_panels(cx);
                self.load_provider_models(pid, test, cx);
                self.refresh_ai_status(cx);
            }

            AiAction::SaveOpenRouterKey(key) => {
                if !key.starts_with("sk-or-") || key.len() <= 14 {
                    self.toast_key(StringKey::ToastKeyInvalid, cx);
                    return;
                }
                let registry = self.settings.read(cx).registry.clone();
                let saved = registry
                    .is_some_and(|registry| registry.set_profile_key("openrouter", &key).is_ok());
                if !saved {
                    self.save_failed(cx);
                    return;
                }
                self.settings.update(cx, |view, cx| {
                    view.state.openrouter_editing = false;
                    view.api_key.clear();
                    cx.notify();
                });
                self.toast_key(StringKey::ToastKeySaved, cx);
                self.hydrate_settings_panels(cx);
                self.refresh_ai_status(cx);
                self.load_provider_models("openrouter".to_owned(), false, cx);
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

            AiAction::LoadModels { profile_id } => self.load_provider_models(profile_id, false, cx),

            AiAction::TestModel {
                slot,
                profile_id,
                model,
            } => {
                let registry = self.services.ai_registry().clone();
                let (id, name) = (profile_id.clone(), model.clone());
                let work = async move {
                    let cancel = CancellationToken::new();
                    Outcome::Text(test_model(&registry, &id, &name, &cancel).await)
                };
                self.run_model_test(slot, profile_id, model, work, cx);
            }

            AiAction::TestDecision { profile_id, model } => {
                let registry = self.services.ai_registry().clone();
                let (id, name) = (profile_id.clone(), model.clone());
                let work = async move {
                    let cancel = CancellationToken::new();
                    Outcome::Decision(test_decision_model(&registry, &id, &name, &cancel).await)
                };
                self.run_model_test("decision", profile_id, model, work, cx);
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
                    let text = self.assignment_notice(&task, &profile_id, &model, cx);
                    self.push_info_toast(text, now_ms, cx);
                } else {
                    self.save_failed(cx);
                }
                self.hydrate_settings_panels(cx);
                self.refresh_ai_status(cx);
            }

            AiAction::DownloadSpeechModel => self.fetch_speech_model(cx),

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

    /// What the toast says once a task has another provider or model.
    fn assignment_notice(
        &self,
        task: &str,
        profile_id: &str,
        model: &str,
        cx: &Context<Self>,
    ) -> String {
        let language = self.state.read(cx).language;
        if profile_id.is_empty() {
            return t(language, StringKey::ToastDecisionOff).to_owned();
        }
        if model.is_empty() {
            let profiles = &self.settings.read(cx).ai_profiles;
            let known = profiles.iter().find(|profile| profile.id == profile_id);
            let name = match known {
                Some(profile) => profile.name.as_str(),
                None if profile_id == LOCAL => t(language, StringKey::SetDictationLocal),
                None if task == "stt" => t(language, StringKey::SetDictationApple),
                None => t(language, StringKey::FmProviderApple),
            };
            return i18n::fmt(language, StringKey::ToastTaskProfile, &[("name", name)]);
        }
        let key = match task {
            "draft" => StringKey::ToastWriteModel,
            "decision" => StringKey::ToastDecisionModel,
            "stt" => StringKey::ToastSttModel,
            _ => StringKey::ToastScanModel,
        };
        // OpenRouter puts the maker in front.
        let short = model.split_once('/').map_or(model, |(_, name)| name);
        i18n::fmt(language, key, &[("model", short)])
    }

    /// Asks a provider for its models. `test` also shows how that went.
    fn load_provider_models(&mut self, id: String, test: bool, cx: &mut Context<Self>) {
        let registry = self.services.ai_registry().clone();
        let settings = self.settings.clone();
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let failed = t(self.state.read(cx).language, StringKey::KeyActionFailed).to_owned();
        let asked = id.clone();
        let work = runtime.spawn(async move {
            let start = Instant::now();
            let models = profile_models(&registry, &asked).await;
            (models, start.elapsed().as_millis())
        });
        cx.spawn(async move |_, cx| {
            let (models, ms) = work.await.unwrap_or((Err(failed), 0));
            let _ = settings.update(cx, |view, cx| {
                if test {
                    let result = match &models {
                        Ok(models) => ProfileTest::Works {
                            models: models.len(),
                            ms,
                        },
                        Err(problem) => ProfileTest::Failed(problem.clone()),
                    };
                    view.profile_tested(&id, result, cx);
                }
                view.set_models(id, models, cx);
            });
        })
        .detach();
    }

    fn run_model_test(
        &mut self,
        slot: &'static str,
        profile: String,
        model: String,
        work: impl Future<Output = Outcome> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let settings = self.settings.clone();
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let failed = t(self.state.read(cx).language, StringKey::KeyActionFailed).to_owned();
        let work = runtime.spawn(work);
        cx.spawn(async move |_, cx| {
            let outcome = work.await.unwrap_or_else(|_| {
                let problem = ModelProblem::Request(failed);
                match slot {
                    "decision" => Outcome::Decision(Err(problem)),
                    _ => Outcome::Text(ModelTest {
                        problem: Some(problem),
                        ..ModelTest::default()
                    }),
                }
            });
            let _ = settings.update(cx, |view, cx| {
                view.finish_model_test(slot, &profile, &model, outcome, cx);
            });
        })
        .detach();
    }

    /// Says so when no model on this Mac can work for Ferris. `made` is a
    /// provider that was only added on a guess: it gets the address of the
    /// server that runs.
    fn look_for_local_models(&mut self, made: Option<String>, cx: &mut Context<Self>) {
        let Some(registry) = self.settings.read(cx).registry.clone() else {
            return;
        };
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let profile = self.settings.read(cx).task_models.draft_profile.clone();
        let work = runtime.spawn(async move {
            if let Some(id) = made {
                let found = detect_local_servers(&CancellationToken::new()).await;
                let Some(server) = found.first() else {
                    return Some(StringKey::SetNoLocalServer);
                };
                let patch = ProfilePatch {
                    name: Some(server.kind.name().to_owned()),
                    base_url: Some(server.base_url.clone()),
                    ..ProfilePatch::default()
                };
                let _ = registry.update_profile(&id, &patch);
            }
            let Ok(models) = profile_models(&registry, &profile).await else {
                return Some(StringKey::SetNoLocalServer);
            };
            let names: Vec<String> = models.into_iter().map(|model| model.id).collect();
            match pick_local_models(&names) {
                Some(_) => None,
                None => Some(StringKey::SetNoLocalModel),
            }
        });
        cx.spawn(async move |shell, cx| {
            let problem = work.await.unwrap_or(Some(StringKey::SetNoLocalServer));
            let _ = shell.update(cx, |shell, cx| {
                let still = shell.settings.read(cx).state.ferris_mode == FerrisMode::Local;
                shell.settings.update(cx, |view, cx| {
                    view.models.local_problem = problem.filter(|_| still);
                    cx.notify();
                });
                shell.hydrate_settings_panels(cx);
                shell.refresh_ai_status(cx);
            });
        })
        .detach();
    }
}

/// Gives sorting and writing to the models of the chosen mode. Ferris is
/// turned on last, so that it never starts with the models of another mode.
/// Returns the id of a provider that it had to add for this Mac.
fn switch_ferris_mode(
    db: &DbHandle,
    registry: Option<&ProfileRegistry>,
    mode: FerrisMode,
) -> Result<Option<String>, AppError> {
    let mut made = None;
    if let Some(registry) = registry {
        match mode {
            FerrisMode::Off => {}
            FerrisMode::Local => {
                let local = registry.list_profiles()?.into_iter().find(|p| p.is_local);
                let profile = match local {
                    Some(profile) => profile,
                    None => {
                        let profile = registry.create_profile(&ProfileInput {
                            name: "Ollama".to_owned(),
                            base_url: "http://127.0.0.1:11434/v1".to_owned(),
                            api_style: ferripost_ai::providers::ApiStyle::Chat,
                            is_local: true,
                        })?;
                        made = Some(profile.id.clone());
                        profile
                    }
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
    Ok(made)
}

/// The models of a provider, or why it did not tell.
async fn profile_models(
    registry: &ProfileRegistry,
    profile_id: &str,
) -> Result<Vec<ModelInfo>, String> {
    let text = |error: ferripost_ai::providers::ProviderError| error.to_string();
    let missing = |error: AppError| error.to_string();
    let profile = registry
        .get_profile(profile_id)
        .and_then(|profile| profile.ok_or(AppError::InvalidInput))
        .map_err(missing)?;
    let key = registry.api_key_for(profile_id).map_err(missing)?;
    let cancel = CancellationToken::new();
    match profile.api_style {
        ferripost_ai::providers::ApiStyle::Chat => {
            ChatCompletionsProvider::new(profile, key, registry.local_only_gate())
                .map_err(text)?
                .with_ai_policy(registry.ai_policy_gate())
                .list_models(&cancel)
                .await
        }
        ferripost_ai::providers::ApiStyle::Responses => {
            ResponsesProvider::new(profile, key, registry.local_only_gate())
                .map_err(text)?
                .with_ai_policy(registry.ai_policy_gate())
                .list_models(&cancel)
                .await
        }
    }
    .map_err(text)
}
