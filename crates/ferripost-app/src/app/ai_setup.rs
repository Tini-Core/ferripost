//! Onboarding probes use the same transport and live privacy gates as Ferris.
//! Style analysis stays on device. Only aggregate features are persisted.
use crate::{
    shell::Shell,
    views::{
        EndpointKind, OnboardingWizard,
        onboarding_wizard::{DetectedServerOption, DictationChoice},
    },
};
use ferripost_ai::providers::{
    AiProfile, ApiKey, ApiStyle, ChatCompletionsProvider, ProfilePreset, ProfileRegistry,
    ResponsesProvider,
    local_detect::{LocalServerKind, detect_local_servers, is_decision_model_name},
    registry::{ProfileInput, is_loopback_url},
};
use ferripost_core::AppError;
use ferripost_db::{DbHandle, repos};
use gpui::Context;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

fn valid_endpoint(base: &str, local: bool) -> bool {
    url::Url::parse(base).is_ok_and(|url| {
        url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && (if local {
                is_loopback_url(base)
            } else {
                url.scheme() == "https"
            })
    })
}

struct ProbeModels {
    models: Vec<String>,
    decision_models: Vec<String>,
}

async fn probe(
    registry: &ProfileRegistry,
    base: String,
    key: Zeroizing<String>,
    local: bool,
    api_style: ApiStyle,
) -> Option<ProbeModels> {
    if !valid_endpoint(&base, local) {
        return None;
    }
    let profile = AiProfile {
        id: String::new(),
        name: String::new(),
        base_url: base,
        api_style,
        is_local: local,
        preset: ProfilePreset::Custom,
        managed: false,
    };
    let key_opt = (!key.trim().is_empty()).then_some(ApiKey(key));
    let cancel = CancellationToken::new();
    let raw_models = match api_style {
        ApiStyle::Chat => {
            let client = ChatCompletionsProvider::new(profile, key_opt, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await.ok()?
        }
        ApiStyle::Responses => {
            let client = ResponsesProvider::new(profile, key_opt, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await.ok()?
        }
    };
    let mut models = Vec::new();
    let mut decision_models = Vec::new();
    for m in raw_models {
        let name = m.id;
        let lower = name.to_ascii_lowercase();
        if name.is_empty()
            || name.len() > 80
            || name.contains(char::is_whitespace)
            || name.contains(char::is_control)
            || ["embed", "whisper", "tts", "moderation", "dall-e", "rerank"]
                .iter()
                .any(|s| lower.contains(s))
        {
            continue;
        }
        if is_decision_model_name(&name) {
            decision_models.push(name);
        } else {
            models.push(name);
        }
    }
    if models.is_empty() && decision_models.is_empty() {
        return None;
    }
    Some(ProbeModels {
        models,
        decision_models,
    })
}

/// Persists a single task assignment (`triage`, `draft`, `decision`, `stt`) in
/// one SQLite transaction (shared by Settings › Ferris and Onboarding).
pub(super) fn apply_task_assignment(
    registry: &ProfileRegistry,
    db: &DbHandle,
    task: &str,
    profile_id: &str,
    model: &str,
) -> Result<(), AppError> {
    let writes = task_assignment_writes(registry, task, profile_id, model)?;
    db.write(|tx| match &writes {
        TaskWrites::Set(pairs) => {
            for (k, v) in pairs {
                repos::set_setting(tx, k, v).map_err(ferripost_db::DbError::into_rusqlite)?;
            }
            Ok(())
        }
        TaskWrites::Delete(keys) => {
            for k in keys {
                tx.execute("DELETE FROM settings WHERE key = ?1", [k])?;
            }
            Ok(())
        }
    })
    .map_err(|_| AppError::Unavailable)
}

/// A task assignment writes the protected profile and model settings together.
enum TaskWrites {
    /// Upsert these key/value pairs.
    Set(Vec<(String, String)>),
    /// Delete these keys (`decision` turned off).
    Delete(Vec<String>),
}

fn task_assignment_writes(
    registry: &ProfileRegistry,
    task: &str,
    profile_id: &str,
    model: &str,
) -> Result<TaskWrites, AppError> {
    let profile_key = format!("ai.{task}Profile");
    let model_key = format!("ai.{task}Model");
    if task == "decision" {
        if profile_id.is_empty() {
            return Ok(TaskWrites::Delete(vec![profile_key, model_key]));
        }
        let target = registry
            .get_profile(profile_id)
            .map_err(|_| AppError::Unavailable)?
            .ok_or(AppError::InvalidInput)?;
        if target.preset == ProfilePreset::Openrouter {
            // Decision models only run on local Ollama servers.
            return Err(AppError::PolicyDenied);
        }
        return Ok(TaskWrites::Set(vec![
            (profile_key, profile_id.to_owned()),
            (model_key, model.trim().to_owned()),
        ]));
    }
    if profile_id != "apple" && registry.get_profile(profile_id).ok().flatten().is_none() {
        return Err(AppError::InvalidInput);
    }
    if profile_id == "apple" && task == "draft" {
        // Apple on-device is only available for sorting and dictation.
        return Err(AppError::PolicyDenied);
    }
    let mut writes = Vec::new();
    if task == "triage" {
        writes.push((
            "ai.triageProvider".to_owned(),
            if profile_id == "apple" {
                "apple"
            } else {
                "openrouter"
            }
            .to_owned(),
        ));
    }
    if profile_id != "apple" {
        writes.push((profile_key, profile_id.to_owned()));
        writes.push((model_key, model.trim().to_owned()));
    } else if task == "stt" {
        writes.push((profile_key, "apple".to_owned()));
    }
    Ok(TaskWrites::Set(writes))
}

/// Commits the step-3 AI choice: the endpoint profile (local/custom), the
/// `ai:tasks:set` assignments for every choice (OpenRouter, Apple, Local,
/// Custom; Skip writes none) and `privacy.localOnly` — all settings writes
/// in one transaction so a failure cannot leave a half-assigned setup.
pub(super) fn commit_ai(
    wizard: &OnboardingWizard,
    registry: Option<&ProfileRegistry>,
    db: &DbHandle,
    stored: &str,
) -> Result<(), AppError> {
    use crate::views::{AiChoice, CloudKind};
    // The shell owns writes to `privacy.localOnly`. Validate the value here.
    if !matches!(stored, "0" | "1") {
        return Err(AppError::InvalidInput);
    }
    let registry = registry.ok_or(AppError::Unavailable)?;
    let choice = wizard.ai_choice();
    let state = wizard.ai_state().clone();
    // The endpoint profile first (its own registry write); a later failure
    // removes it again — no orphaned profile without its assignment.
    let needs_endpoint = match choice {
        AiChoice::Local => true,
        AiChoice::Cloud => state.cloud_kind == CloudKind::Custom,
        _ => false,
    };
    let created = if needs_endpoint {
        save_endpoint(wizard, Some(registry))?
    } else {
        None
    };
    // Collect every assignment write up front: validation failures abort
    // before anything is written.
    let mut writes: Vec<(String, String)> = Vec::new();
    let mut deletes: Vec<String> = Vec::new();
    let mut collect = |task: &str, profile_id: &str, model: &str| -> Result<(), AppError> {
        match task_assignment_writes(registry, task, profile_id, model)? {
            TaskWrites::Set(mut set) => writes.append(&mut set),
            TaskWrites::Delete(mut keys) => deletes.append(&mut keys),
        }
        Ok(())
    };
    match choice {
        AiChoice::Skip => {}
        AiChoice::Apple => collect("triage", "apple", "")?,
        AiChoice::Local => {
            let id = created.clone().ok_or(AppError::InvalidInput)?;
            collect("triage", &id, &state.local_triage_model)?;
            collect("draft", &id, &state.local_draft_model)?;
            let decision = wizard.local_decision_model().trim();
            if !decision.is_empty() {
                collect("decision", &id, decision)?;
            }
            match wizard.dictation_choice() {
                DictationChoice::Apple => collect("stt", "apple", "")?,
                DictationChoice::Whisper => {
                    let (w_url, w_model) = wizard.whisper_endpoint();
                    if valid_endpoint(w_url, is_loopback_url(w_url))
                        && let Ok(w_prof) = registry.create_profile(&ProfileInput {
                            name: "Whisper".into(),
                            base_url: w_url.into(),
                            api_style: ApiStyle::Chat,
                            is_local: is_loopback_url(w_url),
                        })
                    {
                        let _ = collect("stt", &w_prof.id, w_model);
                    }
                }
                DictationChoice::None => {}
            }
        }
        AiChoice::Cloud => match state.cloud_kind {
            CloudKind::OpenRouter => {
                collect("triage", "openrouter", "")?;
                collect("draft", "openrouter", "")?;
            }
            CloudKind::Custom => {
                let id = created.clone().ok_or(AppError::InvalidInput)?;
                collect("triage", &id, &state.custom_triage_model)?;
                collect("draft", &id, &state.custom_draft_model)?;
            }
        },
    }
    writes.push(("privacy.localOnly".to_owned(), stored.to_owned()));
    let result = db.write(|tx| {
        for key in &deletes {
            tx.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        }
        for (key, value) in &writes {
            repos::set_setting(tx, key, value).map_err(ferripost_db::DbError::into_rusqlite)?;
        }
        Ok(())
    });
    if result.is_err()
        && let Some(id) = created
    {
        let _ = registry.delete_profile(&id);
    }
    result.map_err(|_| AppError::Unavailable)
}

fn save_endpoint(
    wizard: &OnboardingWizard,
    registry: Option<&ProfileRegistry>,
) -> Result<Option<String>, AppError> {
    let Some((base, key, model)) = wizard.selected_endpoint() else {
        return Ok(None);
    };
    let registry = registry.ok_or(AppError::Unavailable)?;
    let local = is_loopback_url(base);
    if !valid_endpoint(base, local) || (!local && (wizard.local_only() || key.trim().is_empty())) {
        return Err(AppError::InvalidInput);
    }
    let api_style = if local {
        ApiStyle::Chat
    } else {
        wizard.custom_api_style()
    };
    let profile = registry.create_profile(&ProfileInput {
        name: model.into(),
        base_url: base.into(),
        api_style,
        is_local: local,
    })?;
    if !key.trim().is_empty()
        && let Err(error) = registry.set_profile_key(&profile.id, key.trim())
    {
        registry.delete_profile(&profile.id)?;
        return Err(error);
    }
    Ok(Some(profile.id))
}

impl Shell {
    pub(super) fn detect_local_ai(&self, cx: &mut Context<Self>) {
        let wizard = self.onboarding.clone();
        let Some(runtime) = self.services.tokio() else {
            wizard.update(cx, |w, cx| w.set_detected_local_servers(Vec::new(), cx));
            return;
        };
        let work =
            runtime.spawn(async move { detect_local_servers(&CancellationToken::new()).await });
        cx.spawn(async move |_, cx| {
            let found = work.await.unwrap_or_default();
            let options: Vec<DetectedServerOption> = found
                .into_iter()
                .map(|s| {
                    let label = match s.kind {
                        LocalServerKind::Ollama => "Ollama",
                        LocalServerKind::LmStudio => "LM Studio",
                        LocalServerKind::LlamaCpp => "llama.cpp",
                        LocalServerKind::LocalAi => "LocalAI",
                    };
                    DetectedServerOption {
                        label: label.to_owned(),
                        base_url: s.base_url,
                        models: s.models,
                        decision_models: s.decision_models,
                    }
                })
                .collect();
            let _ = wizard.update(cx, |w, cx| w.set_detected_local_servers(options, cx));
        })
        .detach();
    }

    pub(super) fn test_endpoint(
        &self,
        kind: EndpointKind,
        url: String,
        key: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        let wizard = self.onboarding.clone();
        let revision = wizard.read(cx).endpoint_revision;
        let local = kind == EndpointKind::Local;
        let api_style = if local {
            ApiStyle::Chat
        } else {
            wizard.read(cx).custom_api_style()
        };
        let allowed = local || !wizard.read(cx).local_only();
        let work = self
            .services
            .tokio()
            .zip(self.settings.read(cx).registry.clone())
            .filter(|_| allowed)
            .map(|(runtime, registry)| {
                runtime.spawn(async move {
                    probe(&registry, url.trim().to_owned(), key, local, api_style).await
                })
            });
        cx.spawn(async move |_, cx| {
            let result = match work {
                Some(work) => work.await.ok().flatten(),
                None => None,
            };
            let _ = wizard.update(cx, |w, cx| {
                if revision != w.endpoint_revision {
                    return;
                }
                if let Some(found) = result {
                    if local {
                        w.set_local_models(found.models, found.decision_models, cx);
                    } else {
                        w.set_custom_models(found.models, cx);
                    }
                } else {
                    let error = w.env().label(
                        "Keine passenden Modelle gefunden. URL, Schlüssel und Datenschutz prüfen.",
                        "No suitable models found. Check the URL, key and privacy settings.",
                    );
                    w.set_endpoint_error(error, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn train_style(&self, id: i64, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let wizard = self.onboarding.clone();
        wizard.update(cx, |w, cx| w.set_train_progress(id, 10, cx));
        let work = cx
            .background_executor()
            .spawn(async move { train(&db, id) });
        cx.spawn(async move |_, cx| {
            let count = work.await;
            let _ = wizard.update(cx, |w, cx| {
                if let Some(n) = count {
                    let label = w.env().label(
                        "gesendete Nachrichten lokal analysiert",
                        "sent messages analyzed locally",
                    );
                    w.mark_train_done(id, &format!("{n} {label}"), cx);
                } else {
                    w.mark_train_failed(id, cx)
                }
            });
        })
        .detach();
    }
}

fn features(samples: &[String]) -> serde_json::Value {
    let words = samples
        .iter()
        .map(|s| s.split_whitespace().count())
        .sum::<usize>()
        / samples.len();
    let common = |options: &[&'static str]| {
        options
            .iter()
            .copied()
            .filter(|phrase| {
                samples
                    .iter()
                    .filter(|sample| {
                        sample.lines().any(|line| {
                            line.trim()
                                .strip_prefix(phrase)
                                .is_some_and(|s| s.is_empty() || s.starts_with([' ', ',', '!']))
                        })
                    })
                    .count()
                    * 3
                    >= samples.len()
            })
            .take(6)
            .collect::<Vec<_>>()
    };
    let greetings = common(&[
        "Hallo",
        "Hi",
        "Hello",
        "Dear",
        "Guten Tag",
        "Sehr geehrte",
        "Hey",
    ]);
    let closings = common(&[
        "Viele Grüße",
        "Beste Grüße",
        "Mit freundlichen Grüßen",
        "Best regards",
        "Thanks",
        "Best",
        "Cheers",
    ]);
    let formality = ferripost_ai::drafts::detect_formality(samples).as_str();
    let mut languages = Vec::new();
    if formality != "unknown" || greetings.contains(&"Hallo") {
        languages.push("de");
    }
    if greetings.contains(&"Hello")
        || greetings.contains(&"Dear")
        || closings.contains(&"Best regards")
    {
        languages.push("en");
    }
    serde_json::json!({"languages":languages,"formality":formality,"greetings":greetings,"closings":closings,"style_notes":[format!("Average reply length: {words} words.")]})
}

pub(super) fn train_account_style(db: &DbHandle, id: i64) -> Option<usize> {
    train(db, id)
}

fn train(db: &DbHandle, id: i64) -> Option<usize> {
    let samples=db.read(|conn|{
        let mut stmt=conn.prepare("SELECT substr(b.text_plain,1,4000) FROM messages m
          JOIN folders f ON m.folder_id=f.id JOIN message_bodies b ON m.id=b.message_id
          JOIN accounts a ON m.account_id=a.id WHERE a.id=?1 AND a.ai_enabled=1 AND f.special_use='\\Sent'
          AND length(b.text_plain)>40 AND NOT EXISTS(SELECT 1 FROM message_security s WHERE s.message_id=m.id AND s.encrypted=1)
          ORDER BY m.date DESC LIMIT 50")?;
        stmt.query_map([id],|row|row.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()
    }).ok()?.into_iter().map(|body|crate::reader::split_text_quote(&body).0).filter(|s|s.split_whitespace().count()>=5).collect::<Vec<_>>();
    if samples.is_empty() {
        return None;
    }
    let count = samples.len();
    let profile = features(&samples).to_string();
    let meta =
        serde_json::json!({"replies":count,"updatedAt":chrono::Local::now().timestamp_millis()})
            .to_string();
    db.write(|tx| {
        if !tx.query_row("SELECT ai_enabled FROM accounts WHERE id=?1", [id], |r| {
            r.get::<_, bool>(0)
        })? {
            return Err(rusqlite::Error::InvalidQuery);
        }
        repos::set_setting(tx, &format!("ai.styleProfile.{id}"), &profile)
            .map_err(ferripost_db::DbError::into_rusqlite)?;
        repos::set_setting(tx, &format!("ai.styleMeta.{id}"), &meta)
            .map_err(ferripost_db::DbError::into_rusqlite)
    })
    .ok()?;
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_probe_rejects_remote_or_ambiguous_urls() {
        assert!(valid_endpoint("http://127.0.0.1:11434/v1", true));
        assert!(!valid_endpoint("https://example.test", true));
        assert!(!valid_endpoint("https://example.test/?q=1", false));
        assert!(!valid_endpoint("http://example.test", false));
    }
    #[test]
    fn features_keep_only_aggregate_data() {
        let profile =
            features(&["Hallo Example,\nwie geht es dir heute?\nViele Grüße\nExample".into()]);
        assert_eq!(profile["formality"], "du");
        assert_eq!(profile["greetings"][0], "Hallo");
        assert!(!profile.to_string().contains("Example"));
    }
}

#[cfg(test)]
mod commit_tests {
    //! The step-3 commit writes the `ai:tasks:set` assignments of every
    //! choice (port of `useOnboardingAi.commit`).
    use super::*;
    use crate::composer::ComposerEnv;
    use crate::theme::{Mode, Theme};
    use crate::views::{AiChoice, CloudKind, OnboardingWizard};
    use ferripost_core::Language;
    use ferripost_db::vault::MemoryVault;
    use std::sync::{Arc, atomic::AtomicBool};

    struct Harness {
        db: Arc<DbHandle>,
        registry: ProfileRegistry,
    }

    fn harness() -> Harness {
        let db = Arc::new(DbHandle::open_in_memory().expect("in-memory db"));
        let registry = ProfileRegistry::new(
            db.clone(),
            Arc::new(MemoryVault::default()),
            Arc::new(AtomicBool::new(false)),
        );
        Harness { db, registry }
    }

    fn setting(db: &DbHandle, key: &str) -> Option<String> {
        db.read(|conn| repos::get_setting(conn, key).map_err(ferripost_db::DbError::into_rusqlite))
            .ok()
            .flatten()
    }

    #[gpui::test]
    fn commit_openrouter_assigns_triage_and_draft(cx: &mut gpui::TestAppContext) {
        let h = harness();
        let (wizard, cx) = cx.add_window_view(|_, cx| {
            OnboardingWizard::new(
                ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En),
                Vec::new(),
                cx,
            )
        });
        wizard.update(cx, |w, cx| {
            w.set_ai_choice(AiChoice::Cloud, cx);
            w.set_cloud_kind(CloudKind::OpenRouter, cx);
        });
        let ok = wizard.read_with(cx, |w, _| {
            commit_ai(w, Some(&h.registry), &h.db, "0").is_ok()
        });
        assert!(ok, "openrouter commit must succeed");
        assert_eq!(
            setting(&h.db, "ai.triageProfile").as_deref(),
            Some("openrouter")
        );
        assert_eq!(
            setting(&h.db, "ai.draftProfile").as_deref(),
            Some("openrouter")
        );
        assert_eq!(setting(&h.db, "ai.triageModel").as_deref(), Some(""));
        assert_eq!(setting(&h.db, "ai.draftModel").as_deref(), Some(""));
        assert_eq!(
            setting(&h.db, "ai.triageProvider").as_deref(),
            Some("openrouter")
        );
        assert_eq!(setting(&h.db, "privacy.localOnly").as_deref(), Some("0"));
    }

    #[gpui::test]
    fn commit_apple_assigns_triage_only(cx: &mut gpui::TestAppContext) {
        let h = harness();
        // Migration 026 seeds default task assignments; Apple triage writes
        // only the provider key and must leave the profile keys untouched.
        let before_triage = setting(&h.db, "ai.triageProfile");
        let before_draft = setting(&h.db, "ai.draftProfile");
        let (wizard, cx) = cx.add_window_view(|_, cx| {
            OnboardingWizard::new(
                ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En),
                Vec::new(),
                cx,
            )
        });
        wizard.update(cx, |w, cx| w.set_ai_choice(AiChoice::Apple, cx));
        assert!(wizard.read_with(cx, |w, _| {
            commit_ai(w, Some(&h.registry), &h.db, "1").is_ok()
        }));
        assert_eq!(
            setting(&h.db, "ai.triageProvider").as_deref(),
            Some("apple")
        );
        assert_eq!(setting(&h.db, "ai.triageProfile"), before_triage);
        assert_eq!(setting(&h.db, "ai.draftProfile"), before_draft);
        assert_eq!(setting(&h.db, "privacy.localOnly").as_deref(), Some("1"));
    }

    #[gpui::test]
    fn commit_skip_writes_no_task_assignment(cx: &mut gpui::TestAppContext) {
        let h = harness();
        let before: Vec<Option<String>> =
            ["ai.triageProfile", "ai.draftProfile", "ai.triageProvider"]
                .iter()
                .map(|key| setting(&h.db, key))
                .collect();
        let (wizard, cx) = cx.add_window_view(|_, cx| {
            OnboardingWizard::new(
                ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En),
                Vec::new(),
                cx,
            )
        });
        wizard.update(cx, |w, cx| w.set_ai_choice(AiChoice::Skip, cx));
        assert!(wizard.read_with(cx, |w, _| {
            commit_ai(w, Some(&h.registry), &h.db, "0").is_ok()
        }));
        let after: Vec<Option<String>> =
            ["ai.triageProfile", "ai.draftProfile", "ai.triageProvider"]
                .iter()
                .map(|key| setting(&h.db, key))
                .collect();
        assert_eq!(after, before, "Skip must not touch any task assignment");
        assert_eq!(setting(&h.db, "privacy.localOnly").as_deref(), Some("0"));
    }

    #[gpui::test]
    fn commit_local_creates_profile_and_assigns_both_models(cx: &mut gpui::TestAppContext) {
        let h = harness();
        let (wizard, cx) = cx.add_window_view(|_, cx| {
            OnboardingWizard::new(
                ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En),
                Vec::new(),
                cx,
            )
        });
        wizard.update(cx, |w, cx| {
            w.set_ai_choice(AiChoice::Local, cx);
            w.set_local_url("http://127.0.0.1:11434/v1", cx);
            w.set_local_profile("qwen3", "qwen3", cx);
        });
        assert!(wizard.read_with(cx, |w, _| {
            commit_ai(w, Some(&h.registry), &h.db, "1").is_ok()
        }));
        let profile_id = setting(&h.db, "ai.triageProfile").expect("triage profile");
        assert_ne!(profile_id, "openrouter");
        assert_eq!(
            setting(&h.db, "ai.draftProfile").as_deref(),
            Some(profile_id.as_str())
        );
        assert_eq!(setting(&h.db, "ai.triageModel").as_deref(), Some("qwen3"));
        assert_eq!(setting(&h.db, "ai.draftModel").as_deref(), Some("qwen3"));
        // The created profile is a real local registry profile.
        let profile = h
            .registry
            .get_profile(&profile_id)
            .expect("profile read")
            .expect("profile exists");
        assert!(profile.is_local);
        assert_eq!(profile.base_url, "http://127.0.0.1:11434/v1");
    }

    #[gpui::test]
    fn commit_custom_cloud_assigns_custom_models(cx: &mut gpui::TestAppContext) {
        let h = harness();
        let (wizard, cx) = cx.add_window_view(|_, cx| {
            OnboardingWizard::new(
                ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En),
                Vec::new(),
                cx,
            )
        });
        wizard.update(cx, |w, cx| {
            w.set_ai_choice(AiChoice::Cloud, cx);
            w.set_cloud_kind(CloudKind::Custom, cx);
            w.set_custom_url("https://api.example.com/v1", cx);
            w.set_custom_key("sk-example-key-12345", cx);
            w.set_custom_profile("triage-model", "draft-model", cx);
        });
        assert!(wizard.read_with(cx, |w, _| {
            commit_ai(w, Some(&h.registry), &h.db, "0").is_ok()
        }));
        let profile_id = setting(&h.db, "ai.triageProfile").expect("triage profile");
        assert_eq!(
            setting(&h.db, "ai.draftProfile").as_deref(),
            Some(profile_id.as_str())
        );
        assert_eq!(
            setting(&h.db, "ai.triageModel").as_deref(),
            Some("triage-model")
        );
        assert_eq!(
            setting(&h.db, "ai.draftModel").as_deref(),
            Some("draft-model")
        );
    }

    #[test]
    fn validates_task_assignments() {
        let h = harness();
        // Apple cannot draft.
        assert!(matches!(
            task_assignment_writes(&h.registry, "draft", "apple", ""),
            Err(AppError::PolicyDenied)
        ));
        // Decision models never run through OpenRouter.
        assert!(matches!(
            task_assignment_writes(&h.registry, "decision", "openrouter", "m"),
            Err(AppError::PolicyDenied)
        ));
        // Unknown profiles are rejected.
        assert!(matches!(
            task_assignment_writes(&h.registry, "triage", "no-such-profile", ""),
            Err(AppError::InvalidInput)
        ));
        // Decision off deletes both keys.
        match task_assignment_writes(&h.registry, "decision", "", "").expect("decision off") {
            TaskWrites::Delete(keys) => {
                assert_eq!(keys, vec!["ai.decisionProfile", "ai.decisionModel"])
            }
            TaskWrites::Set(_) => panic!("decision off must delete"),
        }
        // Apple stt writes only the profile key.
        match task_assignment_writes(&h.registry, "stt", "apple", "").expect("apple stt") {
            TaskWrites::Set(writes) => {
                assert_eq!(
                    writes,
                    vec![("ai.sttProfile".to_owned(), "apple".to_owned())]
                )
            }
            TaskWrites::Delete(_) => panic!("apple stt must set"),
        }
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services};
    #[test]
    fn style_requires_opted_in_sent_bodies() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let (_, _, db) = test_services(&dir).expect("test services");
        let (id, folder, message) = seed_mail(&db).expect("seed mailbox");
        db.write(|tx| {
            tx.execute(
                "INSERT INTO message_bodies(message_id,text_plain) VALUES(?1,?2)",
                rusqlite::params![message, "Hallo Example, wie geht es dir heute? Viele Grüße"],
            )
        })
        .expect("seed body");
        assert_eq!(train(&db, id), None);
        db.write(|tx| {
            tx.execute(
                "UPDATE folders SET special_use='\\Sent' WHERE id=?1",
                [folder],
            )
        })
        .expect("mark as sent");
        assert_eq!(train(&db, id), Some(1));
        db.write(|tx| tx.execute("UPDATE accounts SET ai_enabled=0 WHERE id=?1", [id]))
            .expect("disable AI");
        assert_eq!(train(&db, id), None);
    }

    #[tokio::test]
    async fn catalog_probe_uses_loopback_and_skips_embedding_models() {
        use std::sync::{Arc, atomic::AtomicBool};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().expect("temporary directory");
        let (services, _, db) = test_services(&dir).expect("test services");
        let registry = ProfileRegistry::new(
            db,
            services.vault().clone(),
            Arc::new(AtomicBool::new(true)),
        );
        let server = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}/v1", server.local_addr().expect("address"));
        let reply = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.expect("accept");
            let mut first = [0; 14];
            socket.read_exact(&mut first).await.expect("request");
            assert_eq!(&first, b"GET /v1/models");
            let body = r#"{"data":[{"id":"embed-small"},{"id":"chat-small"}]}"#;
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.expect("response");
        });
        assert_eq!(
            probe(&registry, url, Zeroizing::default(), true, ApiStyle::Chat)
                .await
                .and_then(|p| p.models.into_iter().next())
                .as_deref(),
            Some("chat-small")
        );
        reply.await.expect("mock catalog");
    }
}
