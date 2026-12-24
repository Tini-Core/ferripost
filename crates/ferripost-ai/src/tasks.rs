//! Which provider and model run an AI task right now.
//!
//! The one place that reads the task assignment (`ai.<task>Profile`,
//! `ai.<task>Model`). A blocked task stays blocked: nothing here ever falls
//! back from a local model to an external provider.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use ferripost_core::{
    AppError, DispatchContext, ProtectedMailClass, ServiceFuture, is_loopback_host,
};
use ferripost_db::DbHandle;
use ferripost_db::repos::{get_setting, set_setting};
use tokio_util::sync::CancellationToken;

use crate::budget;
use crate::providers::local_detect::{is_decision_model_name, only_decides, pick_local_models};
use crate::providers::registry::ProfileRegistry;
use crate::providers::systemone::SystemOneClient;
use crate::providers::{AiProfile, ApiStyle, LlmRequest, LlmResult, LlmUsage, ProfilePreset};
use crate::resource_gate::{LOCAL_LLM_POLICY, Lane, TwoLaneResourceGate};
use crate::triage::ChatComplete;

/// A task of the assistant with its own provider and model setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiTask {
    /// Sorting, summaries, task and event extraction.
    Triage,
    /// Drafts and the chat with Ferris.
    Draft,
    /// Typed decisions by a System One model (optional).
    Decision,
    /// Writing down what the user says. Without a provider the speech model on
    /// this device does it, see [`crate::dictation`].
    Dictate,
}

impl AiTask {
    pub fn profile_key(self) -> &'static str {
        match self {
            Self::Triage => "ai.triageProfile",
            Self::Draft => "ai.draftProfile",
            Self::Decision => "ai.decisionProfile",
            Self::Dictate => "ai.sttProfile",
        }
    }

    pub fn model_key(self) -> &'static str {
        match self {
            Self::Triage => "ai.triageModel",
            Self::Draft => "ai.draftModel",
            Self::Decision => "ai.decisionModel",
            Self::Dictate => "ai.sttModel",
        }
    }

    /// OpenRouter works without a chosen model; every other server needs one.
    pub fn openrouter_default(self) -> Option<&'static str> {
        match self {
            Self::Triage => Some("deepseek/deepseek-v4-flash"),
            Self::Draft => Some("anthropic/claude-opus-4.8"),
            Self::Decision => None,
            Self::Dictate => Some("openai/gpt-audio-mini"),
        }
    }
}

/// Why a task cannot run right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// The assistant is switched off.
    Off,
    /// "Local only" is on and the task uses an external provider.
    LocalOnly,
    /// OpenRouter without a key.
    NoKey,
    /// The assigned provider does not exist (or none is assigned).
    NoProfile,
    /// No model is chosen for the task.
    NoModel,
}

/// A text model that is ready for requests.
#[derive(Clone)]
pub struct ResolvedTask {
    pub profile: AiProfile,
    pub model: String,
    pub client: Arc<dyn ChatComplete>,
}

impl std::fmt::Debug for ResolvedTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedTask")
            .field("profile", &self.profile.id)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl ResolvedTask {
    /// The dispatch context for content of this protection class.
    pub fn context(&self, class: ProtectedMailClass) -> DispatchContext {
        DispatchContext::from_is_local(class, is_on_device(&self.profile))
    }

    /// Counts tokens of unpriced providers. Priced ones are booked by the
    /// budget when the request is reconciled.
    pub fn log_usage(&self, db: &DbHandle, usage: LlmUsage) -> Result<(), AppError> {
        if budget::is_priced_external(&self.profile) {
            return Ok(());
        }
        log_local_usage(db, &self.model, usage.input_tokens, usage.output_tokens)
    }
}

/// Counts the tokens of a request that costs nothing.
pub fn log_local_usage(
    db: &DbHandle,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> Result<(), AppError> {
    let day = budget::today_key(chrono::Local::now());
    db.write(|tx| {
        ferripost_db::repos::log_ai_usage(
            tx,
            &day,
            model,
            input_tokens as i64,
            output_tokens as i64,
            0.0,
        )
    })
    .map_err(|_| AppError::Unavailable)
}

pub(crate) fn is_on_device(profile: &AiProfile) -> bool {
    profile.is_local
        && server_of(&profile.base_url).is_some_and(|(host, _)| is_loopback_host(&host))
}

fn server_of(base_url: &str) -> Option<(String, u16)> {
    let url = url::Url::parse(base_url).ok()?;
    Some((url.host_str()?.to_owned(), url.port_or_known_default()?))
}

/// One gate per local server, shared by every client in the process. That is
/// what keeps background work behind the user's own requests.
pub fn local_gate(profile: &AiProfile) -> Option<Arc<TwoLaneResourceGate>> {
    type Gates = HashMap<(String, u16), Arc<TwoLaneResourceGate>>;
    static GATES: LazyLock<Mutex<Gates>> = LazyLock::new(Mutex::default);
    if !profile.is_local || profile.preset == ProfilePreset::Openrouter {
        return None;
    }
    let (host, port) = server_of(&profile.base_url)?;
    let host = if is_loopback_host(&host) {
        "localhost".to_owned()
    } else {
        host
    };
    let mut gates = GATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Some(Arc::clone(gates.entry((host, port)).or_insert_with(|| {
        Arc::new(TwoLaneResourceGate::new(LOCAL_LLM_POLICY))
    })))
}

/// A client of a local server: every request waits for a slot in its lane.
struct GatedChat {
    inner: Arc<dyn ChatComplete>,
    gate: Arc<TwoLaneResourceGate>,
    lane: Lane,
}

impl ChatComplete for GatedChat {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            let _permit = self.gate.acquire_lane(self.lane, cancel).await?;
            self.inner.complete(req, ctx, cancel).await
        })
    }

    fn stream<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            let _permit = self.gate.acquire_lane(self.lane, cancel).await?;
            self.inner.stream(req, ctx, on_delta, cancel).await
        })
    }
}

pub(crate) fn settings<const N: usize>(
    registry: &ProfileRegistry,
    keys: [&str; N],
) -> Result<[String; N], AppError> {
    registry
        .db()
        .read(|conn| {
            let mut values = std::array::from_fn(|_| String::new());
            for (value, key) in values.iter_mut().zip(keys) {
                if let Some(stored) = get_setting(conn, key)? {
                    *value = stored.trim().to_owned();
                }
            }
            Ok(values)
        })
        .map_err(|_| AppError::Unavailable)
}

/// Is sorting assigned to Apple's on-device model?
pub fn triage_uses_apple(registry: &ProfileRegistry) -> Result<bool, AppError> {
    let [enabled, provider] = settings(registry, ["ai.enabled", "ai.triageProvider"])?;
    Ok(enabled != "0" && provider == "apple")
}

pub(crate) fn assignment(
    registry: &ProfileRegistry,
    task: AiTask,
) -> Result<Result<(AiProfile, String), BlockReason>, AppError> {
    let [enabled, profile_id, model] = settings(
        registry,
        ["ai.enabled", task.profile_key(), task.model_key()],
    )?;
    // Dictation is typing without a keyboard, so it works without Ferris too.
    if enabled == "0" && task != AiTask::Dictate {
        return Ok(Err(BlockReason::Off));
    }
    let Some(profile) = registry.get_profile(&profile_id)? else {
        return Ok(Err(BlockReason::NoProfile));
    };
    if registry.local_only() && !is_on_device(&profile) {
        return Ok(Err(BlockReason::LocalOnly));
    }
    let openrouter = profile.preset == ProfilePreset::Openrouter;
    if openrouter && registry.api_key_for(&profile.id)?.is_none() {
        return Ok(Err(BlockReason::NoKey));
    }
    // An older version chose decision models that it did not know for chat.
    let model = if task != AiTask::Decision && profile.is_local && is_decision_model_name(&model) {
        String::new()
    } else {
        model
    };
    let model = match (model.is_empty(), openrouter) {
        (false, _) => model,
        (true, true) => task.openrouter_default().unwrap_or_default().to_owned(),
        (true, false) => String::new(),
    };
    if model.is_empty() {
        return Ok(Err(BlockReason::NoModel));
    }
    Ok(Ok((profile, model)))
}

/// Why a task cannot run right now, for the settings page.
pub fn task_block(
    registry: &ProfileRegistry,
    task: AiTask,
) -> Result<Option<BlockReason>, AppError> {
    Ok(assignment(registry, task)?.err())
}

/// Client, model and profile of a text task, or why it cannot run.
pub fn resolve_task(
    registry: &ProfileRegistry,
    task: AiTask,
    lane: Lane,
) -> Result<Result<ResolvedTask, BlockReason>, AppError> {
    let (profile, model) = match assignment(registry, task)? {
        Ok(assigned) => assigned,
        Err(reason) => return Ok(Err(reason)),
    };
    let client: Arc<dyn ChatComplete> = match profile.api_style {
        ApiStyle::Chat => Arc::new(registry.chat_client(&profile.id, &model)?),
        ApiStyle::Responses => Arc::new(registry.responses_client(&profile.id, &model)?),
    };
    let client = match local_gate(&profile) {
        Some(gate) => Arc::new(GatedChat {
            inner: client,
            gate,
            lane,
        }),
        None => client,
    };
    Ok(Ok(ResolvedTask {
        profile,
        model,
        client,
    }))
}

/// A decision model that is ready for requests.
#[derive(Clone, Debug)]
pub struct ResolvedDecision {
    pub client: Arc<SystemOneClient>,
    profile: AiProfile,
}

impl ResolvedDecision {
    pub fn new(client: SystemOneClient, profile: AiProfile) -> Self {
        Self {
            client: Arc::new(client),
            profile,
        }
    }

    pub fn context(&self, class: ProtectedMailClass) -> DispatchContext {
        DispatchContext::from_is_local(class, is_on_device(&self.profile))
    }
}

/// The decision model, or `None` when it is not set up or cannot run.
/// OpenRouter has no System One API.
pub fn resolve_decision(
    registry: &ProfileRegistry,
    lane: Lane,
) -> Result<Option<ResolvedDecision>, AppError> {
    let Ok((profile, model)) = assignment(registry, AiTask::Decision)? else {
        return Ok(None);
    };
    if profile.preset == ProfilePreset::Openrouter {
        return Ok(None);
    }
    let client = SystemOneClient::new(
        &profile.base_url,
        registry.api_key_for(&profile.id)?,
        &model,
        registry.local_only_gate(),
        false,
    )?
    .with_ai_policy(registry.ai_policy_gate())
    .with_lane(lane)
    .with_gate(local_gate(&profile));
    Ok(Some(ResolvedDecision::new(client, profile)))
}

/// Chooses installed models for local tasks that have none yet, so a fresh
/// install works as soon as a local server runs. Returns whether a setting
/// changed.
pub async fn choose_missing_local_models(
    registry: &ProfileRegistry,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let mut changed = false;
    for task in [AiTask::Triage, AiTask::Draft] {
        if !matches!(assignment(registry, task)?, Err(BlockReason::NoModel)) {
            continue;
        }
        let [profile_id] = settings(registry, [task.profile_key()])?;
        let Some(profile) = registry.get_profile(&profile_id)?.filter(is_on_device) else {
            continue;
        };
        let models = match profile.api_style {
            ApiStyle::Chat => {
                let client = registry.chat_client(&profile.id, "")?;
                client.list_models(cancel).await
            }
            ApiStyle::Responses => {
                let client = registry.responses_client(&profile.id, "")?;
                client.list_models(cancel).await
            }
        };
        let models = match models {
            Ok(models) => models,
            // This server is not running; the other task may use another one.
            Err(_) => continue,
        };
        let mut names: Vec<String> = models.into_iter().map(|model| model.id).collect();
        let model = loop {
            let Some(picked) = pick_local_models(&names) else {
                break None;
            };
            let model = match task {
                AiTask::Draft => picked.draft,
                _ => picked.triage,
            };
            if !only_decides(&profile.base_url, &model, cancel).await {
                break Some(model);
            }
            names.retain(|name| *name != model);
        };
        let Some(model) = model else {
            continue;
        };
        registry
            .db()
            .write(|tx| set_setting(tx, task.model_key(), &model))
            .map_err(|_| AppError::Unavailable)?;
        changed = true;
    }
    Ok(changed)
}
