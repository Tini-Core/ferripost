//! OpenAI Responses API provider.
//!
//! - `store: false` on every request: no conversation state is kept server-side.
//! - System messages go into `instructions`, the rest into `input` items.
//! - SSE stream events: `response.output_text.delta`, reasoning deltas,
//!   `response.completed`/`response.incomplete` (usage + finish reason),
//!   `response.failed`/`error`.
//! - Same transport security as all providers: no redirects, HTTPS-only
//!   except loopback, `local_only` kill-switch, explicit timeouts.
//! - P0 #04: LIVE [`LocalOnlyGate`] checked before every request.
//! - P0 #10: shared [`BoundedSseDecoder`] with strict `response.completed`
//!   proof; bounded, redacted error bodies.

use std::sync::Arc;

use ferripost_core::ServiceFuture;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::stream::{BoundedSseDecoder, StreamProtocol, http_error_safe};
use super::{
    AiPolicy, AiPolicyGate, AiProfile, ApiKey, CATALOG_TIMEOUT, COMPLETION_TIMEOUT,
    DispatchContext, LlmMessage, LlmRequest, LlmResult, LlmUsage, LocalOnlyGate, ModelInfo,
    ProfilePreset, ProtectedMailClass, ProviderError, ReasoningEffort, Role, TargetLocality,
    ai_http_client, bearer_header, map_reqwest_error, secure_endpoint,
};
use crate::budget::{BudgetEnforcer, reserve_dispatch, today_key};

/// OpenAI Responses API client for one profile.
pub struct ResponsesProvider {
    profile: AiProfile,
    api_key: Option<ApiKey>,
    /// P0 #04: LIVE gate, checked before every request.
    local_only: LocalOnlyGate,
    /// P0-1: LIVE AI privacy gate checked on every request via `secure_endpoint`.
    ai_policy: AiPolicyGate,
    /// P1-10: transactional budget enforcer for billable OpenRouter requests.
    budget: Option<Arc<BudgetEnforcer>>,
    default_model: String,
    client: reqwest::Client,
    catalog_client: reqwest::Client,
}

impl std::fmt::Debug for ResponsesProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponsesProvider")
            .field("profile", &self.profile.id)
            .field("api_key", &self.api_key)
            .field("local_only", &self.local_only.is_active())
            .field("ai_policy", &self.ai_policy.current())
            .finish_non_exhaustive()
    }
}

/// System messages joined for `instructions`; the rest as input items.
fn to_responses_input(messages: &[LlmMessage]) -> (Option<String>, Value) {
    let system: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .collect();
    let input: Vec<Value> = messages
        .iter()
        .filter(|m| m.role != Role::System)
        .map(|m| json!({ "role": m.role.as_str(), "content": m.content }))
        .collect();
    let instructions = if system.is_empty() {
        None
    } else {
        Some(system.join("\n\n"))
    };
    (instructions, Value::Array(input))
}

impl ResponsesProvider {
    pub fn new(
        profile: AiProfile,
        api_key: Option<ApiKey>,
        local_only: LocalOnlyGate,
    ) -> Result<Self, ProviderError> {
        super::validate_base_url(&profile.base_url, local_only.is_active())?;
        let client = ai_http_client(&profile.base_url, COMPLETION_TIMEOUT)?;
        let catalog_client = ai_http_client(&profile.base_url, CATALOG_TIMEOUT)?;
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

    pub fn with_default_model(mut self, model: &str) -> Self {
        self.default_model = model.to_owned();
        self
    }

    pub fn with_ai_policy(mut self, ai_policy: AiPolicyGate) -> Self {
        self.ai_policy = ai_policy;
        self
    }

    pub fn with_budget(mut self, budget: Arc<BudgetEnforcer>) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn profile(&self) -> &AiProfile {
        &self.profile
    }

    fn openrouter(&self) -> bool {
        self.profile.preset == ProfilePreset::Openrouter
    }

    fn default_effort(&self) -> Option<ReasoningEffort> {
        (self.profile.is_local && !self.openrouter()).then_some(ReasoningEffort::None)
    }

    fn effort_for(&self, req: &LlmRequest) -> Option<ReasoningEffort> {
        req.reasoning_effort
            .or_else(|| self.default_effort().filter(|_| !req.allow_thinking))
    }

    /// P0 #04: checks the LIVE local_only gate before dispatch.
    fn check_live_gate(&self) -> Result<(), ProviderError> {
        let is_loopback = super::registry::is_loopback_url(&self.profile.base_url);
        self.local_only.check(is_loopback)
    }

    fn request_body(
        &self,
        req: &LlmRequest,
        effort: Option<ReasoningEffort>,
        stream: bool,
    ) -> Value {
        let (instructions, input) = to_responses_input(&req.messages);
        let mut body = json!({
            "model": req.model,
            "input": input,
            "store": false,
        });
        if let Some(obj) = body.as_object_mut() {
            if let Some(instructions) = instructions {
                obj.insert("instructions".to_owned(), json!(instructions));
            }
            if let Some(t) = req.temperature {
                obj.insert("temperature".to_owned(), json!(t));
            }
            if let Some(max) = req.max_tokens {
                obj.insert("max_output_tokens".to_owned(), json!(max));
            }
            if let Some(effort) = effort {
                obj.insert("reasoning".to_owned(), json!({ "effort": effort.as_str() }));
            }
            if stream {
                obj.insert("stream".to_owned(), json!(true));
            }
        }
        body
    }

    fn apply_headers(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match bearer_header(self.api_key.as_ref()) {
            Some(value) => builder.header("Authorization", value),
            None => builder,
        }
    }

    async fn post(
        &self,
        body: Value,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        // P0 #04 / P0-1: check LIVE local_only + AI privacy gate immediately
        // before every HTTP request.
        self.check_live_gate()?;
        let url = secure_endpoint(
            &self.profile.base_url,
            "responses",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let request = self.apply_headers(self.client.post(url).json(&body));
        tokio::select! {
            result = request.send() => result.map_err(|e| map_reqwest_error(e, cancel)),
            _ = cancel.cancelled() => Err(ProviderError::Cancelled),
        }
    }

    /// One non-streaming response. Enforces the live AI privacy gate via `ctx`
    /// and reserves/reconciles billable OpenRouter spend via [`BudgetEnforcer`].
    pub async fn complete_request(
        &self,
        req: &LlmRequest,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<LlmResult, ProviderError> {
        let _ = secure_endpoint(
            &self.profile.base_url,
            "responses",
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

    async fn complete_once(
        &self,
        req: &LlmRequest,
        effort: Option<ReasoningEffort>,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<(LlmResult, bool), ProviderError> {
        let mut response = self
            .post(self.request_body(req, effort, false), ctx, cancel)
            .await?;
        let mut status = response.status().as_u16();
        if status == 400 && effort.is_some() {
            response = self
                .post(self.request_body(req, None, false), ctx, cancel)
                .await?;
            status = response.status().as_u16();
        }
        if !(200..300).contains(&status) {
            return Err(http_error_safe(status, response, cancel).await);
        }
        let text = response
            .text()
            .await
            .map_err(|e| map_reqwest_error(e, cancel))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad JSON: {e}")))?;
        Ok((parse_response(&parsed), parsed.get("usage").is_some()))
    }

    /// Streaming response; `on_delta` receives each `output_text` delta.
    /// Mid-stream cancellation aborts immediately and releases any budget hold.
    ///
    /// P0 #10: the stream MUST terminate with `response.completed` (or
    /// `response.incomplete`/`response.failed`); unexpected EOF returns
    /// [`ProviderError::IncompleteStream`].
    pub async fn stream_request(
        &self,
        req: &LlmRequest,
        ctx: DispatchContext,
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<LlmResult, ProviderError> {
        let _ = secure_endpoint(
            &self.profile.base_url,
            "responses",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let today = today_key(chrono::Local::now());
        let reservation = reserve_dispatch(self.budget.as_ref(), &self.profile, &today)?;
        let effort = self.effort_for(req);
        let (first, first_saw_usage) = self.stream_once(req, effort, ctx, on_delta, cancel).await?;
        let (result, saw_usage) = if self.needs_retry_without_thinking(effort, &first) {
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
        // P0 #10: shared bounded decoder with strict completion proof.
        let mut decoder = BoundedSseDecoder::new(StreamProtocol::Responses);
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
                let event: Value = serde_json::from_str(&data)
                    .map_err(|e| ProviderError::InvalidResponse(format!("bad SSE JSON: {e}")))?;
                saw_usage |= accumulate_event(&event, &mut result, on_delta)?;
            }
        }
        // P0 #10: prove protocol completion.
        decoder.finish()?;
        if !saw_usage {
            let chars = result.text.len();
            result.usage = LlmUsage {
                output_tokens: chars.div_ceil(4) as u64,
                ..LlmUsage::default()
            };
        }
        Ok((result, saw_usage))
    }

    /// `GET {base}/models`.
    pub async fn list_models(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        self.check_live_gate()?;
        let url = secure_endpoint(
            &self.profile.base_url,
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
        let rows = parsed
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut models = Vec::new();
        for row in rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            if id.is_empty() || id.len() > 200 {
                continue;
            }
            models.push(ModelInfo {
                id: id.to_owned(),
                context: row.get("context_length").and_then(Value::as_u64),
            });
            if models.len() >= 200 {
                break;
            }
        }
        Ok(models)
    }
}

impl crate::AiProvider for ResponsesProvider {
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

/// Assembles the text of a non-streaming response from `output_text` or the
/// output items.
fn parse_response(parsed: &Value) -> LlmResult {
    let text = parsed
        .get("output_text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            parsed
                .get("output")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.get("content").and_then(Value::as_array))
                        .flatten()
                        .filter(|part| {
                            part.get("type").and_then(Value::as_str) == Some("output_text")
                        })
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .unwrap_or_default()
        });
    let reasoning_chars = parsed
        .get("output")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
                .filter_map(|item| item.get("summary").and_then(Value::as_array))
                .flatten()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .map(str::len)
                .sum()
        })
        .unwrap_or(0);
    let usage = parsed.get("usage").map(|u| {
        // Responses usage uses input_tokens/output_tokens.
        let input = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
        let output = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
        LlmUsage {
            input_tokens: input,
            output_tokens: output,
            cost_usd: 0.0,
        }
    });
    LlmResult {
        text,
        usage: usage.unwrap_or_default(),
        finish_reason: parsed
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_owned),
        reasoning_chars,
    }
}

/// Accumulates one Responses SSE event. Returns true when it carried usage.
fn accumulate_event(
    event: &Value,
    result: &mut LlmResult,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Result<bool, ProviderError> {
    let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
    match event_type {
        "response.output_text.delta" => {
            if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                result.text.push_str(delta);
                on_delta(delta);
            }
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            result.reasoning_chars += event
                .get("delta")
                .and_then(Value::as_str)
                .map(str::len)
                .unwrap_or(0);
            on_delta("");
        }
        "response.completed" | "response.incomplete" => {
            let response = event.get("response");
            if let Some(usage) = response.and_then(|r| r.get("usage")) {
                let input = usage
                    .get("input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let output = usage
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                result.usage = LlmUsage {
                    input_tokens: input,
                    output_tokens: output,
                    cost_usd: 0.0,
                };
                return Ok(true);
            }
            result.finish_reason = response
                .and_then(|r| r.get("status"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| Some(event_type.trim_start_matches("response.").to_owned()));
        }
        "response.failed" => {
            let message = event
                .get("response")
                .and_then(|r| r.get("error"))
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Responses request failed");
            return Err(ProviderError::InvalidResponse(message.to_owned()));
        }
        "error" => {
            let message = event
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Responses stream error");
            return Err(ProviderError::InvalidResponse(message.to_owned()));
        }
        _ => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ApiStyle;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn gate(active: bool) -> LocalOnlyGate {
        LocalOnlyGate::new(Arc::new(AtomicBool::new(active)))
    }

    fn profile(base_url: &str, is_local: bool) -> AiProfile {
        AiProfile {
            id: "p1".to_owned(),
            name: "Test".to_owned(),
            base_url: base_url.to_owned(),
            api_style: ApiStyle::Responses,
            is_local,
            preset: ProfilePreset::Custom,
            managed: false,
        }
    }

    #[test]
    fn body_has_store_false_and_instructions() {
        let provider = ResponsesProvider::new(
            profile("https://api.example.com/v1", false),
            None,
            gate(false),
        )
        .expect("provider");
        let req = LlmRequest::single("m", "sys", "user text");
        let body = provider.request_body(&req, None, false);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], "sys");
        assert_eq!(body["input"][0]["role"], "user");
        assert_eq!(body["input"][0]["content"], "user text");
        assert!(body.get("stream").is_none());
        let stream = provider.request_body(&req, Some(ReasoningEffort::Low), true);
        assert_eq!(stream["stream"], true);
        assert_eq!(stream["reasoning"]["effort"], "low");
    }

    #[test]
    fn non_loopback_http_rejected() {
        let result =
            ResponsesProvider::new(profile("http://example.com/v1", false), None, gate(false));
        assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    }

    #[test]
    fn stream_events_accumulate() {
        let mut result = LlmResult::default();
        let mut deltas: Vec<String> = Vec::new();
        let mut on_delta = |d: &str| deltas.push(d.to_owned());
        let events = [
            json!({"type": "response.output_text.delta", "delta": "Hello"}),
            json!({"type": "response.reasoning_text.delta", "delta": "thinking"}),
            json!({"type": "response.output_text.delta", "delta": " world"}),
            json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 3, "output_tokens": 2}}}),
        ];
        let mut saw_usage = false;
        for event in &events {
            saw_usage |= accumulate_event(event, &mut result, &mut on_delta).expect("event");
        }
        assert!(saw_usage);
        assert_eq!(result.text, "Hello world");
        assert_eq!(result.reasoning_chars, 8);
        assert_eq!(result.usage.input_tokens, 3);
        assert_eq!(result.usage.output_tokens, 2);
        assert_eq!(deltas, ["Hello", "", " world"]);
    }

    #[test]
    fn failed_event_is_an_error() {
        let mut result = LlmResult::default();
        let mut on_delta = |_d: &str| {};
        let event = json!({"type": "response.failed", "response": {"error": {"message": "boom"}}});
        let result_err = accumulate_event(&event, &mut result, &mut on_delta);
        assert!(matches!(result_err, Err(ProviderError::InvalidResponse(_))));
    }

    #[test]
    fn parse_response_reads_output_text() {
        let parsed = json!({
            "output_text": "answer",
            "status": "completed",
            "usage": {"input_tokens": 1, "output_tokens": 2}
        });
        let result = parse_response(&parsed);
        assert_eq!(result.text, "answer");
        assert_eq!(result.usage.output_tokens, 2);
        assert_eq!(result.finish_reason.as_deref(), Some("completed"));
    }
}
