//! OpenAI Chat Completions provider.
//!
//! - OpenRouter preset: ZDR routing (`provider: { data_collection: "deny" }`),
//!   attribution headers and priced usage.
//! - SSE streaming with [`CancellationToken`] abort (mid-stream abort stops
//!   the request immediately).
//! - Local servers default to `reasoning_effort: "none"`; a server that
//!   rejects the field with HTTP 400 gets one retry without it, and a local
//!   model that only produced reasoning gets one retry with `"none"`.
//! - P0 #04: the `local_only` kill-switch is a LIVE [`LocalOnlyGate`]
//!   checked before every request, retry and fallback — never a snapshot.
//! - P0 #10: SSE streams use the shared [`BoundedSseDecoder`] with strict
//!   `[DONE]` completion proof; unexpected EOF returns
//!   [`ProviderError::IncompleteStream`]. Error bodies are bounded and
//!   redacted.

use std::borrow::Cow;
use std::sync::Arc;

use base64::Engine as _;
use ferripost_core::ServiceFuture;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::catalog::parse_model_list;
use super::local_detect::always_thinks;
use super::stream::{BoundedSseDecoder, StreamProtocol, http_error_safe};
use super::{
    AiPolicy, AiPolicyGate, AiProfile, ApiKey, CATALOG_TIMEOUT, COMPLETION_TIMEOUT,
    DispatchContext, LOCAL_STREAM_TIMEOUT, LlmRequest, LlmResult, LlmUsage, LocalOnlyGate,
    ModelInfo, OPENROUTER_BASE_URL, ProfilePreset, ProtectedMailClass, ProviderError,
    ReasoningEffort, TargetLocality, ai_http_client, bearer_header, map_reqwest_error,
    secure_endpoint,
};
use crate::budget::{BudgetEnforcer, reserve_dispatch, today_key};

/// OpenRouter attribution headers (only for the OpenRouter preset).
const OPENROUTER_HEADERS: [(&str, &str); 2] = [
    ("HTTP-Referer", "https://github.com/Tini-Core/ferripost"),
    ("X-Title", "Ferripost"),
];

/// OpenAI-compatible Chat Completions client for one profile.
pub struct ChatCompletionsProvider {
    profile: AiProfile,
    api_key: Option<ApiKey>,
    /// P0 #04: LIVE gate, checked before every request — never a snapshot.
    local_only: LocalOnlyGate,
    /// P0-1: LIVE AI privacy gate checked on every request via `secure_endpoint`.
    ai_policy: AiPolicyGate,
    /// P1-10: transactional budget enforcer for billable OpenRouter requests.
    budget: Option<Arc<BudgetEnforcer>>,
    /// Model used by the [`crate::AiProvider`] impl; task call sites pass the
    /// model per request instead.
    default_model: String,
    client: reqwest::Client,
    catalog_client: reqwest::Client,
}

const TRANSCRIBE_PROMPT: &str = "Transcribe this voice recording word for word in its original \
    language. Output ONLY the transcript: no quotation marks, no comments, no translation. If \
    there is no speech or none that can be understood, output exactly [EMPTY].";

/// Beside the answer, for a model that cannot stop thinking.
const SHORT_THINKING_TOKENS: u32 = 2_000;

impl std::fmt::Debug for ChatCompletionsProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatCompletionsProvider")
            .field("profile", &self.profile.id)
            .field("api_key", &self.api_key)
            .field("local_only", &self.local_only.is_active())
            .field("ai_policy", &self.ai_policy.current())
            .finish_non_exhaustive()
    }
}

impl ChatCompletionsProvider {
    pub fn new(
        profile: AiProfile,
        api_key: Option<ApiKey>,
        local_only: LocalOnlyGate,
    ) -> Result<Self, ProviderError> {
        // SEC: validate the base URL up front, before any client exists.
        super::validate_base_url(&Self::base_of(&profile), local_only.is_active())?;
        let client = ai_http_client(&Self::base_of(&profile), COMPLETION_TIMEOUT)?;
        let catalog_client = ai_http_client(&Self::base_of(&profile), CATALOG_TIMEOUT)?;
        Ok(Self {
            profile,
            api_key,
            local_only,
            ai_policy: AiPolicyGate::new(AiPolicy::Local),
            budget: None,
            default_model: String::new(),
            client,
            catalog_client,
        })
    }

    /// Sets the model used by the [`crate::AiProvider`] impl.
    pub fn with_default_model(mut self, model: &str) -> Self {
        self.default_model = model.to_owned();
        self
    }

    /// Attaches a live [`AiPolicyGate`] evaluated before every HTTP request.
    pub fn with_ai_policy(mut self, ai_policy: AiPolicyGate) -> Self {
        self.ai_policy = ai_policy;
        self
    }

    /// Attaches a [`BudgetEnforcer`] so billable OpenRouter requests reserve
    /// spend before dispatch and reconcile actual usage on completion.
    pub fn with_budget(mut self, budget: Arc<BudgetEnforcer>) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn profile(&self) -> &AiProfile {
        &self.profile
    }

    fn base_of(profile: &AiProfile) -> String {
        if profile.base_url.is_empty() && profile.preset == ProfilePreset::Openrouter {
            OPENROUTER_BASE_URL.to_owned()
        } else {
            profile.base_url.clone()
        }
    }

    fn base_url(&self) -> String {
        Self::base_of(&self.profile)
    }

    fn openrouter(&self) -> bool {
        self.profile.preset == ProfilePreset::Openrouter
    }

    /// Default reasoning effort: off for local non-OpenRouter profiles.
    fn default_effort(&self) -> Option<ReasoningEffort> {
        (self.profile.is_local && !self.openrouter()).then_some(ReasoningEffort::None)
    }

    fn effort_for(&self, req: &LlmRequest) -> Option<ReasoningEffort> {
        req.reasoning_effort
            .or_else(|| self.default_effort().filter(|_| !req.allow_thinking))
    }

    /// A model that cannot stop thinking gets the shortest level instead, and
    /// room for it beside the answer.
    async fn fit_effort<'a>(
        &self,
        req: &'a LlmRequest,
        effort: Option<ReasoningEffort>,
        cancel: &CancellationToken,
    ) -> (Cow<'a, LlmRequest>, Option<ReasoningEffort>) {
        if effort != Some(ReasoningEffort::None)
            || !self.profile.is_local
            || self.openrouter()
            || !always_thinks(&self.base_url(), &req.model, cancel).await
        {
            return (Cow::Borrowed(req), effort);
        }
        let mut req = req.clone();
        req.max_tokens = req.max_tokens.map(|answer| answer + SHORT_THINKING_TOKENS);
        (Cow::Owned(req), Some(ReasoningEffort::Low))
    }

    /// P0 #04: checks the LIVE local_only gate against this profile's
    /// target locality immediately before dispatch.
    fn check_live_gate(&self) -> Result<(), ProviderError> {
        let base = self.base_url();
        let is_loopback = super::registry::is_loopback_url(&base);
        self.local_only.check(is_loopback)
    }

    fn request_body(
        &self,
        req: &LlmRequest,
        effort: Option<ReasoningEffort>,
        stream: bool,
    ) -> Value {
        let messages: Vec<Value> = req
            .messages
            .iter()
            .map(|m| json!({ "role": m.role.as_str(), "content": m.content }))
            .collect();
        let mut body = json!({
            "model": req.model,
            "messages": messages,
        });
        if let Some(obj) = body.as_object_mut() {
            if self.openrouter() {
                // ZDR routing is an OpenRouter extension.
                obj.insert("provider".to_owned(), json!({ "data_collection": "deny" }));
            }
            if let Some(t) = req.temperature {
                obj.insert("temperature".to_owned(), json!(t));
            }
            if let Some(max) = req.max_tokens {
                obj.insert("max_tokens".to_owned(), json!(max));
            }
            if req.json {
                obj.insert(
                    "response_format".to_owned(),
                    json!({ "type": "json_object" }),
                );
            }
            if let Some(effort) = effort {
                obj.insert("reasoning_effort".to_owned(), json!(effort.as_str()));
            }
            if stream {
                obj.insert("stream".to_owned(), json!(true));
                obj.insert(
                    "stream_options".to_owned(),
                    json!({ "include_usage": true }),
                );
            } else if self.openrouter() {
                obj.insert("usage".to_owned(), json!({ "include": true }));
            }
        }
        body
    }

    fn apply_headers(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let builder = match bearer_header(self.api_key.as_ref()) {
            Some(value) => builder.header("Authorization", value),
            None => builder,
        };
        if self.openrouter() {
            OPENROUTER_HEADERS
                .iter()
                .fold(builder, |b, (k, v)| b.header(*k, *v))
        } else {
            builder
        }
    }

    async fn post(
        &self,
        body: Value,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        // P0 #04 / P0-1: check LIVE local_only + AI privacy gate immediately
        // before every HTTP request, retry, and fallback.
        self.check_live_gate()?;
        let url = secure_endpoint(
            &self.base_url(),
            "chat/completions",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let mut request = self.apply_headers(self.client.post(url).json(&body));
        // A large model on this computer first has to load and then writes
        // slowly. The user sees the text grow and can stop it.
        if body["stream"] == true && super::registry::is_loopback_url(&self.base_url()) {
            request = request.timeout(LOCAL_STREAM_TIMEOUT);
        }
        tokio::select! {
            result = request.send() => result.map_err(|e| map_reqwest_error(e, cancel)),
            _ = cancel.cancelled() => Err(ProviderError::Cancelled),
        }
    }

    /// One non-streaming completion. Enforces the live AI privacy gate via
    /// `ctx` and reserves/reconciles billable OpenRouter spend via
    /// [`BudgetEnforcer`] before hitting the network.
    pub async fn complete_request(
        &self,
        req: &LlmRequest,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<LlmResult, ProviderError> {
        // Enforce privacy gate BEFORE touching budget or network.
        let _ = secure_endpoint(
            &self.base_url(),
            "chat/completions",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let today = today_key(chrono::Local::now());
        let reservation = reserve_dispatch(self.budget.as_ref(), &self.profile, &today)?;
        let effort = self.effort_for(req);
        let (first, first_saw_usage) = self.complete_once(req, effort, ctx, cancel).await?;
        let (result, saw_usage) = if self.needs_retry_without_thinking(effort, &first) {
            let (second, second_saw_usage) = self
                .complete_once(req, Some(ReasoningEffort::None), ctx, cancel)
                .await?;
            (
                LlmResult {
                    usage: first.usage.combined(second.usage),
                    ..second
                },
                first_saw_usage || second_saw_usage,
            )
        } else {
            (first, first_saw_usage)
        };
        if let Some(reservation) = reservation {
            reservation.reconcile(saw_usage.then_some(result.usage), &req.model, &today)?;
        }
        Ok(result)
    }

    /// Writes down a recording word for word. OpenRouter has no speech
    /// endpoint, so a model that listens gets it in a chat there.
    pub async fn transcribe(
        &self,
        wav: &[u8],
        model: &str,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<LlmResult, ProviderError> {
        let path = if self.openrouter() {
            "chat/completions"
        } else {
            "audio/transcriptions"
        };
        let url = secure_endpoint(
            &self.base_url(),
            path,
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let today = today_key(chrono::Local::now());
        let reservation = reserve_dispatch(self.budget.as_ref(), &self.profile, &today)?;
        let response = if self.openrouter() {
            self.post(transcription_chat(wav, model), ctx, cancel)
                .await?
        } else {
            let file = reqwest::multipart::Part::bytes(wav.to_vec())
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|e| map_reqwest_error(e, cancel))?;
            let form = reqwest::multipart::Form::new()
                .text("model", model.to_owned())
                .part("file", file);
            self.check_live_gate()?;
            let request = self.apply_headers(self.client.post(url).multipart(form));
            tokio::select! {
                result = request.send() => result.map_err(|e| map_reqwest_error(e, cancel))?,
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            }
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(http_error_safe(status, response, cancel).await);
        }
        let parsed: Value = response
            .json()
            .await
            .map_err(|e| map_reqwest_error(e, cancel))?;
        let result = if self.openrouter() {
            parse_completion(&parsed, true)
        } else {
            let text = parsed["text"].as_str().ok_or_else(|| {
                ProviderError::InvalidResponse("no text in the transcription".to_owned())
            })?;
            LlmResult {
                text: text.to_owned(),
                ..LlmResult::default()
            }
        };
        if let Some(reservation) = reservation {
            let usage = parsed.get("usage").is_some().then_some(result.usage);
            reservation.reconcile(usage, model, &today)?;
        }
        Ok(result)
    }

    async fn complete_once(
        &self,
        req: &LlmRequest,
        effort: Option<ReasoningEffort>,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<(LlmResult, bool), ProviderError> {
        let (req, effort) = self.fit_effort(req, effort, cancel).await;
        let req = req.as_ref();
        let mut response = self
            .post(self.request_body(req, effort, false), ctx, cancel)
            .await?;
        let mut status = response.status().as_u16();
        if status == 400 && effort.is_some() {
            // Server does not understand reasoning_effort: one retry without.
            response = self
                .post(self.request_body(req, None, false), ctx, cancel)
                .await?;
            status = response.status().as_u16();
        }
        if !(200..300).contains(&status) {
            // P0 #10: bounded, redacted error body.
            return Err(http_error_safe(status, response, cancel).await);
        }
        let text = response
            .text()
            .await
            .map_err(|e| map_reqwest_error(e, cancel))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad JSON: {e}")))?;
        let saw_usage = parsed.get("usage").is_some();
        Ok((parse_completion(&parsed, self.openrouter()), saw_usage))
    }

    /// Streaming completion; `on_delta` receives each text delta as it
    /// arrives. Mid-stream cancellation aborts immediately and releases any
    /// budget reservation cleanly.
    ///
    /// P0 #10: the stream MUST terminate with `[DONE]`; unexpected EOF
    /// returns [`ProviderError::IncompleteStream`] — accumulated text is
    /// never returned as a complete answer.
    pub async fn stream_request(
        &self,
        req: &LlmRequest,
        ctx: DispatchContext,
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<LlmResult, ProviderError> {
        let _ = secure_endpoint(
            &self.base_url(),
            "chat/completions",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let today = today_key(chrono::Local::now());
        let reservation = reserve_dispatch(self.budget.as_ref(), &self.profile, &today)?;
        let effort = self.effort_for(req);
        let (first, first_saw_usage) = self.stream_once(req, effort, ctx, on_delta, cancel).await?;
        let (result, saw_usage) = if self.needs_retry_without_thinking(effort, &first) {
            // Safe to re-run: without text no delta reached the caller.
            let (second, second_saw_usage) = self
                .stream_once(req, Some(ReasoningEffort::None), ctx, on_delta, cancel)
                .await?;
            (
                LlmResult {
                    usage: first.usage.combined(second.usage),
                    ..second
                },
                first_saw_usage || second_saw_usage,
            )
        } else {
            (first, first_saw_usage)
        };
        if let Some(reservation) = reservation {
            reservation.reconcile(saw_usage.then_some(result.usage), &req.model, &today)?;
        }
        Ok(result)
    }

    /// True when a local model spent its budget thinking with zero output
    /// text, so one retry with `"none"` yields an answer (ref:
    /// `needsRetryWithoutThinking`).
    fn needs_retry_without_thinking(
        &self,
        effort: Option<ReasoningEffort>,
        result: &LlmResult,
    ) -> bool {
        if effort == Some(ReasoningEffort::None)
            || result.reasoning_chars == 0
            || !result.text.is_empty()
        {
            return false;
        }
        self.profile.is_local && !self.openrouter()
    }

    async fn stream_once(
        &self,
        req: &LlmRequest,
        effort: Option<ReasoningEffort>,
        ctx: DispatchContext,
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<(LlmResult, bool), ProviderError> {
        let (req, effort) = self.fit_effort(req, effort, cancel).await;
        let req = req.as_ref();
        let mut response = self
            .post(self.request_body(req, effort, true), ctx, cancel)
            .await?;
        let mut status = response.status().as_u16();
        if status == 400 && effort.is_some() {
            response = self
                .post(self.request_body(req, None, true), ctx, cancel)
                .await?;
            status = response.status().as_u16();
        }
        if !(200..300).contains(&status) {
            return Err(http_error_safe(status, response, cancel).await);
        }
        let mut stream = response.bytes_stream();
        // P0 #10: shared bounded decoder with strict [DONE] completion.
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::ChatCompletions);
        let mut result = LlmResult::default();
        let mut saw_usage = false;
        loop {
            let chunk = tokio::select! {
                chunk = stream.next() => chunk,
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            };
            let Some(chunk) = chunk else {
                break;
            };
            let bytes = chunk.map_err(|e| map_reqwest_error(e, cancel))?;
            for data in decoder.push(&bytes)? {
                if data == "[DONE]" {
                    continue;
                }
                let part: Value = serde_json::from_str(&data)
                    .map_err(|e| ProviderError::InvalidResponse(format!("bad SSE JSON: {e}")))?;
                saw_usage |=
                    accumulate_stream_part(&part, &mut result, on_delta, self.openrouter());
            }
        }
        // P0 #10: prove protocol completion — unexpected EOF is an error.
        decoder.finish()?;
        if !saw_usage {
            result.usage = estimate_stream_usage(result.text.len(), self.openrouter());
        }
        Ok((result, saw_usage))
    }

    /// `GET {base}/models` (ref: `fetchOpenAiModels`).
    pub async fn list_models(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        // P0 #04: check the LIVE gate immediately before the HTTP request.
        self.check_live_gate()?;
        let url = secure_endpoint(
            &self.base_url(),
            "models",
            self.local_only.is_active(),
            self.ai_policy.current(),
            DispatchContext::plain(TargetLocality::Remote),
        )?;
        let request = self.apply_headers(self.catalog_client.get(url));
        let response = tokio::select! {
            result = request.send() => result.map_err(|e| map_reqwest_error(e, cancel))?,
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(http_error_safe(status, response, cancel).await);
        }
        let text = response
            .text()
            .await
            .map_err(|e| map_reqwest_error(e, cancel))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad JSON: {e}")))?;
        Ok(parse_model_list(&parsed))
    }
}

impl crate::AiProvider for ChatCompletionsProvider {
    fn complete(&self, prompt: String) -> ServiceFuture<'_, String> {
        Box::pin(async move {
            if self.default_model.is_empty() {
                return Err(ferripost_core::AppError::InvalidInput);
            }
            let req =
                LlmRequest::single(&self.default_model, "You are a concise assistant.", &prompt);
            let result = self
                .complete_request(
                    &req,
                    DispatchContext::new(ProtectedMailClass::Unknown, TargetLocality::Remote),
                    &CancellationToken::new(),
                )
                .await?;
            Ok(result.text)
        })
    }
}

fn transcription_chat(wav: &[u8], model: &str) -> Value {
    let audio = base64::engine::general_purpose::STANDARD.encode(wav);
    json!({
        "model": model,
        "provider": { "data_collection": "deny" },
        "usage": { "include": true },
        "temperature": 0,
        "max_tokens": 2000,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": TRANSCRIBE_PROMPT },
                { "type": "input_audio", "input_audio": { "data": audio, "format": "wav" } },
            ],
        }],
    })
}

/// Usage of one response; costs only for OpenRouter (ref: `extractUsage`).
pub(crate) fn extract_usage(usage: Option<&Value>, priced: bool) -> LlmUsage {
    let Some(usage) = usage else {
        return LlmUsage::default();
    };
    let input = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost = if priced {
        usage
            .get("cost")
            .and_then(Value::as_f64)
            .filter(|c| *c > 0.0)
            .unwrap_or((input as f64 * 0.14 + output as f64 * 0.28) / 1_000_000.0)
    } else {
        0.0
    };
    LlmUsage {
        input_tokens: input,
        output_tokens: output,
        cost_usd: cost,
    }
}

/// Reasoning text length of an OpenAI-compatible message or delta.
fn reasoning_of(value: &Value) -> usize {
    ["reasoning", "reasoning_content"]
        .iter()
        .filter_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::len)
        .sum()
}

/// Fallback estimate if a stream returns no usage (~4 chars/token).
fn estimate_stream_usage(chars: usize, priced: bool) -> LlmUsage {
    let output_tokens = chars.div_ceil(4) as u64;
    LlmUsage {
        input_tokens: 0,
        output_tokens,
        cost_usd: if priced {
            (output_tokens as f64 * 25.0) / 1_000_000.0
        } else {
            0.0
        },
    }
}

/// Parses one non-streaming chat completion response.
fn parse_completion(parsed: &Value, priced: bool) -> LlmResult {
    let choice = parsed
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first());
    let message = choice.and_then(|c| c.get("message"));
    let text = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    LlmResult {
        text,
        usage: extract_usage(parsed.get("usage"), priced),
        finish_reason: choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        reasoning_chars: message.map(reasoning_of).unwrap_or(0),
    }
}

/// Accumulates one SSE `data:` payload of a chat completions stream.
/// Returns true when the part carried usage.
fn accumulate_stream_part(
    part: &Value,
    result: &mut LlmResult,
    on_delta: &mut (dyn FnMut(&str) + Send),
    priced: bool,
) -> bool {
    if let Some(choice) = part
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
    {
        if let Some(delta) = choice
            .get("delta")
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            && !delta.is_empty()
        {
            result.text.push_str(delta);
            on_delta(delta);
        }
        let reasoning = choice.get("delta").map(reasoning_of).unwrap_or(0);
        if reasoning > 0 {
            result.reasoning_chars += reasoning;
            on_delta("");
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            result.finish_reason = Some(reason.to_owned());
        }
    }
    if let Some(usage) = part.get("usage") {
        result.usage = extract_usage(Some(usage), priced);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ApiStyle, Role};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn gate(active: bool) -> LocalOnlyGate {
        LocalOnlyGate::new(std::sync::Arc::new(AtomicBool::new(active)))
    }

    fn profile(base_url: &str, is_local: bool, preset: ProfilePreset) -> AiProfile {
        AiProfile {
            id: "p1".to_owned(),
            name: "Test".to_owned(),
            base_url: base_url.to_owned(),
            api_style: ApiStyle::Chat,
            is_local,
            preset,
            managed: false,
        }
    }

    #[test]
    fn openrouter_body_has_zdr_and_usage() {
        let provider = ChatCompletionsProvider::new(
            profile(OPENROUTER_BASE_URL, false, ProfilePreset::Openrouter),
            None,
            gate(false),
        )
        .expect("provider");
        let req = LlmRequest::single("m", "s", "u");
        let body = provider.request_body(&req, None, false);
        assert_eq!(body["provider"]["data_collection"], "deny");
        assert_eq!(body["usage"]["include"], true);
        assert!(body.get("reasoning_effort").is_none());
        let stream = provider.request_body(&req, Some(ReasoningEffort::None), true);
        assert_eq!(stream["stream"], true);
        assert_eq!(stream["stream_options"]["include_usage"], true);
        assert_eq!(stream["reasoning_effort"], "none");
    }

    #[test]
    fn local_profile_defaults_to_reasoning_none() {
        let provider = ChatCompletionsProvider::new(
            profile("http://127.0.0.1:11434/v1", true, ProfilePreset::Custom),
            None,
            gate(false),
        )
        .expect("provider");
        let req = LlmRequest::single("m", "s", "u");
        let body = provider.request_body(&req, provider.effort_for(&req), false);
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("provider").is_none());
    }

    #[test]
    fn non_loopback_http_base_url_is_rejected() {
        let result = ChatCompletionsProvider::new(
            profile("http://example.com/v1", false, ProfilePreset::Custom),
            None,
            gate(false),
        );
        assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    }

    #[test]
    fn local_only_blocks_external_https() {
        let result = ChatCompletionsProvider::new(
            profile("https://api.example.com/v1", false, ProfilePreset::Custom),
            None,
            gate(true),
        );
        assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    }

    /// P0 #04: a client built BEFORE the local_only toggle must be blocked
    /// immediately after the toggle — the gate is LIVE, not a snapshot.
    #[tokio::test]
    async fn live_gate_blocks_client_built_before_toggle() {
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let provider = ChatCompletionsProvider::new(
            profile("https://api.example.com/v1", false, ProfilePreset::Custom),
            None,
            LocalOnlyGate::new(Arc::clone(&flag)),
        )
        .expect("provider built while local_only=false");

        // Toggle local_only AFTER construction.
        flag.store(true, std::sync::atomic::Ordering::SeqCst);

        // The very next dispatch must be denied.
        let req = LlmRequest::single("m", "s", "u");
        let result = provider
            .complete_request(
                &req,
                DispatchContext::plain(TargetLocality::Remote),
                &CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(result, Err(ProviderError::PolicyDenied(_))),
            "client built before toggle must be blocked after toggle (P0 #04)"
        );
    }

    #[test]
    fn usage_extraction_prices_only_openrouter() {
        let usage = json!({ "prompt_tokens": 100, "completion_tokens": 50, "cost": 0.001 });
        let priced = extract_usage(Some(&usage), true);
        assert_eq!(priced.input_tokens, 100);
        assert_eq!(priced.output_tokens, 50);
        assert!((priced.cost_usd - 0.001).abs() < 1e-12);
        let unpriced = extract_usage(Some(&usage), false);
        assert_eq!(unpriced.cost_usd, 0.0);
        assert_eq!(unpriced.input_tokens, 100);
    }

    #[test]
    fn api_key_debug_is_redacted() {
        let key = ApiKey::new("sk-secret-value".to_owned());
        let debug = format!("{key:?}");
        assert!(!debug.contains("sk-secret"));
        assert!(debug.contains("REDACTED"));
    }

    #[test]
    fn role_strings_match_openai() {
        assert_eq!(Role::System.as_str(), "system");
        assert_eq!(Role::User.as_str(), "user");
        assert_eq!(Role::Assistant.as_str(), "assistant");
    }
}
