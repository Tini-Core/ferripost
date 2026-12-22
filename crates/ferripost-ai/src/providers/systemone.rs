//! Typed client for Ollama's "System One" API.
//!
//! Decision models (clef-flash, clef, nimble, tev1) answer typed questions
//! (`choice` / `noul` / `score`) with probabilities over a shared `state` — no
//! chat, no generation, no streaming. Runs only locally; usage costs 0.
//!
//! Limits (Ollama rejects bodies > 64 KiB with 413):
//! - [`MAX_QUESTIONS`]: 64 questions per request.
//! - [`MAX_STATE_BYTES`]: 40 KiB state text, truncated UTF-8 byte-safely.
//! - [`MAX_BODY_BYTES`]: 60 KiB total JSON body, fitted iteratively.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use super::stream::read_error_body;
use super::{
    AiPolicy, AiPolicyGate, ApiKey, COMPLETION_TIMEOUT, DispatchContext, LocalOnlyGate,
    ProviderError, ai_http_client, bearer_header, map_reqwest_error, normalize_base_url,
    secure_endpoint,
};
use crate::resource_gate::{LOCAL_LLM_POLICY, Lane, TwoLaneResourceGate};

/// Ollama rejects bodies > 64 KiB (without images) with 413; we stay below.
pub const MAX_BODY_BYTES: usize = 60 * 1024;
/// Upper bound for the state text (mail) before the body guard kicks in.
pub const MAX_STATE_BYTES: usize = 40 * 1024;
/// Maximum questions per decision request.
pub const MAX_QUESTIONS: usize = 64;
/// Truncation marker appended to cut state text.
pub const TRUNCATION_MARKER: &str = "\n[… gekürzt]";

/// One typed System One question.
#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// Pick one of 2–26 named criteria.
    Choice {
        instructions: String,
        criteria: BTreeMap<String, String>,
    },
    /// A 0..=1 "noul" (degree of truth) answer.
    Noul {
        instructions: String,
        criteria: Option<BTreeMap<String, String>>,
    },
    /// A 0..=25 score with a legend.
    Score {
        instructions: String,
        criteria: Vec<String>,
    },
}

impl Question {
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::Choice { .. } => "choice",
            Self::Noul { .. } => "noul",
            Self::Score { .. } => "score",
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Choice {
                instructions,
                criteria,
            } => json!({
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }),
            Self::Noul {
                instructions,
                criteria,
            } => {
                let mut q = json!({
                    "type": "noul",
                    "instructions": instructions,
                });
                if let Some(criteria) = criteria
                    && let Some(obj) = q.as_object_mut()
                {
                    obj.insert("criteria".to_owned(), json!(criteria));
                }
                q
            }
            Self::Score {
                instructions,
                criteria,
            } => json!({
                "type": "score",
                "instructions": instructions,
                "criteria": criteria,
            }),
        }
    }

    /// Validates the question shape (ref: the zod schemas).
    fn validate(&self) -> Result<(), ProviderError> {
        let instructions_ok = |s: &str| !s.trim().is_empty();
        match self {
            Self::Choice {
                instructions,
                criteria,
            } => {
                if !instructions_ok(instructions) {
                    return Err(ProviderError::InvalidRequest(
                        "choice instructions must not be empty".to_owned(),
                    ));
                }
                if !(2..=26).contains(&criteria.len())
                    || criteria.keys().any(|k| k.trim().is_empty())
                {
                    return Err(ProviderError::InvalidRequest(
                        "choice needs 2–26 named criteria".to_owned(),
                    ));
                }
            }
            Self::Noul { instructions, .. } => {
                if !instructions_ok(instructions) {
                    return Err(ProviderError::InvalidRequest(
                        "noul instructions must not be empty".to_owned(),
                    ));
                }
            }
            Self::Score {
                instructions,
                criteria,
            } => {
                if !instructions_ok(instructions) {
                    return Err(ProviderError::InvalidRequest(
                        "score instructions must not be empty".to_owned(),
                    ));
                }
                if !(2..=26).contains(&criteria.len()) || criteria.iter().any(|c| c.is_empty()) {
                    return Err(ProviderError::InvalidRequest(
                        "score needs 2–26 non-empty criteria".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// One typed answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Choice {
        choice: String,
        probabilities: BTreeMap<String, f64>,
        confidence: f64,
    },
    Noul {
        noul: f64,
    },
    Score {
        score: f64,
        legend: BTreeMap<String, String>,
        probabilities: BTreeMap<String, f64>,
        confidence: f64,
    },
}

impl Answer {
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::Choice { .. } => "choice",
            Self::Noul { .. } => "noul",
            Self::Score { .. } => "score",
        }
    }

    /// The `noul` value of a noul answer, else 0 (ref: `noulOf`).
    pub fn noul_value(&self) -> f64 {
        match self {
            Self::Noul { noul } => *noul,
            _ => 0.0,
        }
    }
}

/// Result of one decision request.
#[derive(Clone, Debug)]
pub struct DecideResult {
    pub answers: BTreeMap<String, Answer>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub truncated: bool,
    pub model: String,
}

/// Result of [`SystemOneClient::decide_each`] (one request per question).
#[derive(Clone, Debug)]
pub struct DecideEachResult {
    pub answers: BTreeMap<String, Answer>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub truncated: bool,
    pub model: String,
    /// Number of System One requests made.
    pub calls: usize,
}

/// Ollama root: base URL without trailing `/v1` and without slash.
pub fn ollama_root(base_url: &str) -> String {
    let trimmed = normalize_base_url(base_url);
    trimmed
        .strip_suffix("/v1")
        .map(str::to_owned)
        .unwrap_or(trimmed)
}

/// Truncates `text` to `max_bytes` UTF-8 bytes, never inside a code point,
/// appending [`TRUNCATION_MARKER`].
pub fn cut_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let marker_len = TRUNCATION_MARKER.len();
    let budget = max_bytes.saturating_sub(marker_len);
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    // Shrink while over budget (char boundary walk above already guarantees
    // <= budget bytes, but keep the loop for safety).
    while end > 0 && text[..end].len() > budget {
        end -= 1;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
    }
    format!("{}{}", &text[..end], TRUNCATION_MARKER)
}

/// Fits `state` so the JSON body stays under `max_bytes` (never inside a
/// UTF-8 code point). JSON escaping inflates the body, so the state is
/// truncated proportionally, iteratively (ref: `fitState`).
pub fn fit_state(
    state: &str,
    build_body: impl Fn(&str) -> String,
    max_bytes: usize,
) -> (String, bool) {
    let mut current = state.to_owned();
    let mut truncated = false;
    if current.len() > MAX_STATE_BYTES {
        current = cut_text(&current, MAX_STATE_BYTES);
        truncated = true;
    }
    for _ in 0..12 {
        let size = build_body(&current).len();
        if size <= max_bytes {
            return (current, truncated);
        }
        let keep = (current.len() as f64 * (max_bytes as f64 / size as f64) * 0.95) as isize - 16;
        let keep = keep.max(0) as usize;
        current = cut_text(&current, keep);
        truncated = true;
    }
    (String::new(), true)
}

/// System One decision client for one local model.
pub struct SystemOneClient {
    root: String,
    api_key: Option<ApiKey>,
    model: String,
    /// P0 #04: LIVE gate, checked before every request.
    local_only: LocalOnlyGate,
    /// P0-1: LIVE AI privacy gate checked on every request via `secure_endpoint`.
    ai_policy: AiPolicyGate,
    /// Lane decision requests join on the local LLM gate (jobs: background).
    lane: Lane,
    client: reqwest::Client,
    gate: Option<Arc<TwoLaneResourceGate>>,
}

impl std::fmt::Debug for SystemOneClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemOneClient")
            .field("root", &self.root)
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("local_only", &self.local_only.is_active())
            .field("ai_policy", &self.ai_policy.current())
            .field("lane", &self.lane)
            .finish_non_exhaustive()
    }
}

impl SystemOneClient {
    /// `base_url` is the profile base URL (with or without `/v1`).
    /// `gated` puts requests through the local LLM resource gate.
    pub fn new(
        base_url: &str,
        api_key: Option<ApiKey>,
        model: &str,
        local_only: LocalOnlyGate,
        gated: bool,
    ) -> Result<Self, ProviderError> {
        let root = ollama_root(base_url);
        // SEC: validate up front (loopback HTTP allowed, everything else HTTPS).
        super::validate_base_url(&root, local_only.is_active())?;
        let client = ai_http_client(&root, COMPLETION_TIMEOUT)?;
        Ok(Self {
            root,
            api_key,
            model: model.to_owned(),
            local_only,
            ai_policy: AiPolicyGate::new(AiPolicy::Local),
            lane: Lane::Background,
            client,
            gate: gated.then(|| Arc::new(TwoLaneResourceGate::new(LOCAL_LLM_POLICY))),
        })
    }

    /// Sets the gate lane for decision requests (default: background).
    pub fn with_lane(mut self, lane: Lane) -> Self {
        self.lane = lane;
        self
    }

    /// Uses this gate, shared with the other clients of the same server.
    pub fn with_gate(mut self, gate: Option<Arc<TwoLaneResourceGate>>) -> Self {
        self.gate = gate;
        self
    }

    /// Attaches a live [`AiPolicyGate`] evaluated before every request.
    pub fn with_ai_policy(mut self, ai_policy: AiPolicyGate) -> Self {
        self.ai_policy = ai_policy;
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn build_body(&self, state: &str, questions: &BTreeMap<String, Question>) -> String {
        let questions_json: serde_json::Map<String, Value> = questions
            .iter()
            .map(|(name, q)| (name.clone(), q.to_json()))
            .collect();
        json!({
            "model": self.model,
            "state": state,
            "questions": Value::Object(questions_json),
        })
        .to_string()
    }

    /// One System One request. Enforces the canonical AI privacy gate via
    /// `ctx` before acquiring a slot or sending bytes.
    pub async fn decide(
        &self,
        state: &str,
        questions: &BTreeMap<String, Question>,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<DecideResult, ProviderError> {
        let _ = secure_endpoint(
            &self.root,
            "v1/systemone",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        if questions.is_empty() || questions.len() > MAX_QUESTIONS {
            return Err(ProviderError::InvalidRequest(format!(
                "1–{MAX_QUESTIONS} questions allowed, not {}",
                questions.len()
            )));
        }
        for (name, q) in questions {
            q.validate().map_err(|e| {
                ProviderError::InvalidRequest(format!("question {name} invalid: {e}"))
            })?;
        }
        if state.trim().is_empty() {
            return Err(ProviderError::InvalidRequest(
                "state must not be empty".to_owned(),
            ));
        }
        let (fitted, truncated) =
            fit_state(state, |s| self.build_body(s, questions), MAX_BODY_BYTES);
        if fitted.trim().is_empty() {
            return Err(ProviderError::Http {
                status: 413,
                detail: "questions alone exceed the size limit".to_owned(),
            });
        }
        let body = self.build_body(&fitted, questions);

        // The request timeout starts once the request may start, not while it
        // waits for a gate slot.
        let permit = match &self.gate {
            Some(gate) => Some(gate.acquire_lane(self.lane, cancel).await?),
            None => None,
        };
        let result = self.execute(&body, questions, truncated, ctx, cancel).await;
        drop(permit);
        result
    }

    async fn execute(
        &self,
        body: &str,
        questions: &BTreeMap<String, Question>,
        truncated: bool,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<DecideResult, ProviderError> {
        // P0 #04 / P0-1: check LIVE gates immediately before the HTTP request.
        let is_loopback = super::registry::is_loopback_url(&self.root);
        self.local_only.check(is_loopback)?;
        let url = secure_endpoint(
            &self.root,
            "v1/systemone",
            self.local_only.is_active(),
            self.ai_policy.current(),
            ctx,
        )?;
        let request = self
            .client
            .post(url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        let request = match bearer_header(self.api_key.as_ref()) {
            Some(value) => request.header("Authorization", value),
            None => request,
        };
        let response = tokio::select! {
            result = request.body(body.to_owned()).send() => {
                result.map_err(|e| map_reqwest_error(e, cancel))?
            }
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            // P0 #10: bounded, redacted error body.
            let detail = read_error_body(response, cancel).await?;
            return Err(map_systemone_http_error(status, &detail));
        }
        let text = response
            .text()
            .await
            .map_err(|e| map_reqwest_error(e, cancel))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|e| ProviderError::InvalidResponse(format!("bad JSON: {e}")))?;
        parse_response(&parsed, questions, truncated)
    }

    /// One request per question, run concurrently, each with its own state.
    /// Answers are merged and usage summed (ref: `decideEach`).
    pub async fn decide_each(
        &self,
        questions: &BTreeMap<String, Question>,
        state_for: impl Fn(&str) -> String,
        ctx: DispatchContext,
        cancel: &CancellationToken,
    ) -> Result<DecideEachResult, ProviderError> {
        // join_all polls every request concurrently on this task — no spawned
        // tasks, no cloned API keys.
        let futures = questions.iter().map(|(name, question)| {
            let single: BTreeMap<String, Question> =
                [(name.clone(), question.clone())].into_iter().collect();
            let state = state_for(name);
            async move { self.decide(&state, &single, ctx, cancel).await }
        });
        let results = futures_util::future::join_all(futures).await;
        let mut answers = BTreeMap::new();
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut truncated = false;
        let mut model = self.model.clone();
        let mut calls = 0usize;
        for result in results {
            let result = result?;
            answers.extend(result.answers);
            input_tokens += result.input_tokens;
            output_tokens += result.output_tokens;
            truncated |= result.truncated;
            model = result.model;
            calls += 1;
        }
        Ok(DecideEachResult {
            answers,
            input_tokens,
            output_tokens,
            truncated,
            model,
            calls,
        })
    }
}

/// Maps a non-2xx System One response to a typed error (ref: `mapHttpError`).
/// The detail is already bounded and redacted by the caller (P0 #10).
fn map_systemone_http_error(status: u16, detail: &str) -> ProviderError {
    let trimmed = detail.trim();
    let extracted = serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| trimmed.chars().take(200).collect());
    match status {
        404 => ProviderError::Http {
            status,
            detail: format!("decision model not found (ollama pull): {extracted}"),
        },
        413 => ProviderError::Http {
            status,
            detail: format!("request too large for the decision model: {extracted}"),
        },
        400 => {
            let lower = extracted.to_lowercase();
            if lower.contains("context") || lower.contains("too long") || lower.contains("exceed") {
                ProviderError::Http {
                    status,
                    detail: format!("input longer than the model context window: {extracted}"),
                }
            } else {
                ProviderError::Http {
                    status,
                    detail: format!("not a decision model (or unsupported): {extracted}"),
                }
            }
        }
        _ => ProviderError::Http {
            status,
            detail: extracted,
        },
    }
}

/// Parses and validates a System One response (ref: `responseSchema` +
/// per-question type checks).
fn parse_response(
    parsed: &Value,
    questions: &BTreeMap<String, Question>,
    truncated: bool,
) -> Result<DecideResult, ProviderError> {
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let usage = parsed.get("usage");
    let input_tokens = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let answers_json = parsed
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| ProviderError::InvalidResponse("missing answers".to_owned()))?;
    let mut answers = BTreeMap::new();
    for (name, question) in questions {
        let raw = answers_json
            .get(name)
            .ok_or_else(|| ProviderError::InvalidResponse(format!("answer without {name}")))?;
        let answer = parse_answer(raw).ok_or_else(|| {
            ProviderError::InvalidResponse(format!("answer {name} has invalid shape"))
        })?;
        if answer.type_str() != question.type_str() {
            return Err(ProviderError::InvalidResponse(format!(
                "answer {name} has wrong type"
            )));
        }
        answers.insert(name.clone(), answer);
    }
    Ok(DecideResult {
        answers,
        input_tokens,
        output_tokens,
        truncated,
        model,
    })
}

/// Parses one answer object; probabilities must be within 0..=1.
fn parse_answer(raw: &Value) -> Option<Answer> {
    let probabilities = |v: &Value| -> Option<BTreeMap<String, f64>> {
        let obj = v.as_object()?;
        let mut out = BTreeMap::new();
        for (k, val) in obj {
            let p = val.as_f64()?;
            if !(0.0..=1.0).contains(&p) {
                return None;
            }
            out.insert(k.clone(), p);
        }
        Some(out)
    };
    let confidence = |v: &Value| -> Option<f64> {
        let c = v.as_f64()?;
        (0.0..=1.0).contains(&c).then_some(c)
    };
    match raw.get("type")?.as_str()? {
        "choice" => Some(Answer::Choice {
            choice: raw.get("choice")?.as_str()?.to_owned(),
            probabilities: probabilities(raw.get("probabilities")?)?,
            confidence: confidence(raw.get("confidence")?)?,
        }),
        "noul" => {
            let noul = raw.get("noul")?.as_f64()?;
            (0.0..=1.0).contains(&noul).then_some(Answer::Noul { noul })
        }
        "score" => {
            let score = raw.get("score")?.as_f64()?;
            if !(0.0..=25.0).contains(&score) {
                return None;
            }
            let legend = raw
                .get("legend")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            Some(Answer::Score {
                score,
                legend,
                probabilities: probabilities(raw.get("probabilities")?)?,
                confidence: confidence(raw.get("confidence")?)?,
            })
        }
        _ => None,
    }
}

/// The model is missing or cannot decide this at all: a setup problem that a
/// retry does not solve. The caller then works without the decision model.
pub fn is_decision_config_error(error: &ProviderError) -> bool {
    matches!(error.status(), Some(400 | 404))
}

/// Response helpers (ref: `noulOf`/`scoreOf`/`choiceOf`).
pub fn noul_of(answers: &BTreeMap<String, Answer>, name: &str) -> f64 {
    answers.get(name).map(Answer::noul_value).unwrap_or(0.0)
}

pub fn choice_of<'a>(answers: &'a BTreeMap<String, Answer>, name: &str) -> Option<&'a Answer> {
    answers
        .get(name)
        .filter(|a| matches!(a, Answer::Choice { .. }))
}

pub fn score_of<'a>(answers: &'a BTreeMap<String, Answer>, name: &str) -> Option<&'a Answer> {
    answers
        .get(name)
        .filter(|a| matches!(a, Answer::Score { .. }))
}

#[cfg(test)]
mod tests;
