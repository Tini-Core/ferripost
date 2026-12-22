//! AI provider clients.
//!
//! Provider security:
//! - **HTTPS-only** for every non-local profile `base_url`; plain HTTP is
//!   allowed ONLY on loopback ([`ferripost_core::is_loopback_host`]).
//! - **Redirects are disabled** on every AI HTTP client
//!   ([`ai_http_client`]) so an API key can never leak through a 30x to an
//!   attacker host.
//! - Explicit request timeouts everywhere (60 s completions/SystemOne,
//!   10 s catalog/models, 800 ms local loopback probe).
//! - The `local_only` kill-switch blocks ALL non-loopback requests with
//!   [`AppError::PolicyDenied`].
//! - API keys are held in [`Zeroizing`] and redacted from `Debug`.

pub mod chat_completions;
pub mod local_detect;
pub mod registry;
pub mod responses;
pub mod stream;
pub mod systemone;

pub use ferripost_core::{
    AiPolicy, AiPolicyGate, DispatchContext, ProtectedMailClass, TargetLocality, check_ai_dispatch,
    is_ai_dispatch_allowed, parse_ai_policy,
};
use ferripost_core::{AppError, is_loopback_host};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use zeroize::Zeroizing;

pub use chat_completions::ChatCompletionsProvider;
pub use local_detect::{DetectedLocalServer, LocalServerKind, detect_local_servers};
pub use registry::ProfileRegistry;
pub use responses::ResponsesProvider;
pub use systemone::{Answer, Question, SystemOneClient};

/// Default timeout for completions and SystemOne decisions.
pub const COMPLETION_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout for a text that a server on this computer writes piece by piece.
pub const LOCAL_STREAM_TIMEOUT: Duration = Duration::from_secs(300);
/// Timeout for model catalogs and `/models` lists.
pub const CATALOG_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for the loopback-only local server probe.
pub const LOCAL_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// OpenRouter's OpenAI-compatible base URL.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
/// Built-in OpenRouter profile id.
pub const OPENROUTER_PROFILE_ID: &str = "openrouter";

/// API style of a profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiStyle {
    Chat,
    Responses,
}

impl ApiStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "chat" => Some(Self::Chat),
            "responses" => Some(Self::Responses),
            _ => None,
        }
    }
}

/// Profile preset — the OpenRouter preset adds ZDR routing, attribution
/// headers and priced usage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfilePreset {
    Openrouter,
    Custom,
}

impl ProfilePreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Openrouter => "openrouter",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "openrouter" => Some(Self::Openrouter),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// One AI endpoint profile.
#[derive(Clone, Debug)]
pub struct AiProfile {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    /// local/on-prem (true) or external service (false) — basis for
    /// "Local only".
    pub is_local: bool,
    pub preset: ProfilePreset,
    /// Provided by the organization: URL/style/name locked, only the key
    /// editable.
    pub managed: bool,
}

/// A chat message. Content is text-only here; audio input lives in the
/// transcription path.
#[derive(Clone, Debug)]
pub struct LlmMessage {
    pub role: Role,
    pub content: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// Reasoning ("thinking") budget for models that do it. `None` turns it off —
/// Ferripost's tasks are single-question classification and short extraction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReasoningEffort {
    None,
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// One completion request (ref: `LlmRequest`).
#[derive(Clone, Debug)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<LlmMessage>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// JSON mode — set only where the call site already relied on it.
    pub json: bool,
    /// Overrides the per-profile default (local servers: `none`).
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Lets a local model think, which is off otherwise.
    pub allow_thinking: bool,
}

impl LlmRequest {
    pub fn single(model: &str, system: &str, user: &str) -> Self {
        Self {
            model: model.to_owned(),
            messages: vec![
                LlmMessage {
                    role: Role::System,
                    content: system.to_owned(),
                },
                LlmMessage {
                    role: Role::User,
                    content: user.to_owned(),
                },
            ],
            temperature: None,
            max_tokens: None,
            json: false,
            reasoning_effort: None,
            allow_thinking: false,
        }
    }
}

/// Token usage of one request.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LlmUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Only meaningful for OpenRouter, otherwise 0.
    pub cost_usd: f64,
}

impl LlmUsage {
    /// Sums two usages (retries accumulate both attempts).
    pub fn combined(self, other: LlmUsage) -> LlmUsage {
        LlmUsage {
            input_tokens: self.input_tokens + other.input_tokens,
            output_tokens: self.output_tokens + other.output_tokens,
            cost_usd: self.cost_usd + other.cost_usd,
        }
    }
}

/// Result of one completion (ref: `LlmResult`).
#[derive(Clone, Debug, Default)]
pub struct LlmResult {
    pub text: String,
    pub usage: LlmUsage,
    pub finish_reason: Option<String>,
    /// Characters of reasoning ("thinking") that are NOT part of `text`.
    pub reasoning_chars: usize,
}

/// One model of a `/models` list or the OpenRouter catalog.
#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub context: Option<u64>,
}

/// An API key that zeroizes on drop and never appears in `Debug` output.
pub struct ApiKey(pub Zeroizing<String>);

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey([REDACTED])")
    }
}

impl ApiKey {
    pub fn new(key: String) -> Self {
        Self(Zeroizing::new(key))
    }

    pub fn exposure(&self) -> &str {
        self.0.as_str()
    }
}

/// Rich provider error; converts into the service-level [`AppError`] at trait
/// boundaries. `status` stays available for retry classification.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("HTTP {status}: {detail}")]
    Http { status: u16, detail: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error("operation denied by policy: {0}")]
    PolicyDenied(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("service unavailable: {0}")]
    Unavailable(String),
    /// P0 #10: the stream ended before a protocol-specific terminal event
    /// ([DONE] / response.completed). Accumulated text is NEVER returned.
    #[error("incomplete stream: terminated before protocol completion")]
    IncompleteStream,
}

impl ProviderError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<ProviderError> for AppError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::InvalidRequest(_) | ProviderError::InvalidResponse(_) => {
                AppError::InvalidInput
            }
            ProviderError::PolicyDenied(_) => AppError::PolicyDenied,
            ProviderError::Cancelled => AppError::Cancelled,
            ProviderError::Http { .. }
            | ProviderError::Network(_)
            | ProviderError::Unavailable(_)
            | ProviderError::IncompleteStream => AppError::Unavailable,
        }
    }
}

impl From<AppError> for ProviderError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::Cancelled => ProviderError::Cancelled,
            AppError::PolicyDenied => ProviderError::PolicyDenied("denied by policy".to_owned()),
            AppError::InvalidInput => ProviderError::InvalidRequest("invalid input".to_owned()),
            AppError::User(_) | AppError::Unavailable => {
                ProviderError::Unavailable("service unavailable".to_owned())
            }
        }
    }
}

/// Normalizes a base URL: trimmed, no trailing slash.
pub fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

/// Host of a URL, lowercased and without brackets.
fn url_host(url: &url::Url) -> Option<String> {
    url.host_str().map(|h| {
        h.strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(h)
            .to_ascii_lowercase()
    })
}

/// SEC: validates one request URL before any bytes (and any API key) leave
/// the process.
///
/// - `https` is required for every non-loopback host; `http` is allowed ONLY
///   on loopback (local Ollama/LM Studio/llama.cpp servers).
/// - `local_only` blocks every non-loopback request ([`AppError::PolicyDenied`]).
/// - URLs with embedded credentials are rejected outright.
pub fn validate_request_url(url: &url::Url, local_only: bool) -> Result<(), ProviderError> {
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProviderError::PolicyDenied(
            "credentials in AI endpoint URLs are not allowed".to_owned(),
        ));
    }
    let host = url_host(url)
        .ok_or_else(|| ProviderError::InvalidRequest("AI endpoint URL has no host".to_owned()))?;
    let loopback = is_loopback_host(&host);
    if local_only && !loopback {
        return Err(ProviderError::PolicyDenied(format!(
            "local_only is active: blocking non-loopback AI request to {host}"
        )));
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        "http" => Err(ProviderError::PolicyDenied(format!(
            "plain HTTP is only allowed on loopback, not {host}"
        ))),
        scheme => Err(ProviderError::InvalidRequest(format!(
            "unsupported URL scheme {scheme}"
        ))),
    }
}

/// Validates a profile base URL with the same rules as [`validate_request_url`].
pub fn validate_base_url(base_url: &str, local_only: bool) -> Result<(), ProviderError> {
    let url = url::Url::parse(base_url)
        .map_err(|_| ProviderError::InvalidRequest("unparseable base URL".to_owned()))?;
    validate_request_url(&url, local_only)
}

/// Builds the URL for one endpoint path against a profile base URL and
/// enforces BOTH transport security (HTTPS / no embedded credentials /
/// `local_only`) AND the canonical AI privacy gate (`AiPolicy` +
/// `DispatchContext` against the ACTUAL resolved endpoint locality) BEFORE
/// returning a URL (P0-1).
pub fn secure_endpoint(
    base_url: &str,
    path: &str,
    local_only: bool,
    policy: AiPolicy,
    ctx: DispatchContext,
) -> Result<url::Url, ProviderError> {
    let base = normalize_base_url(base_url);
    let joined = format!("{base}/{}", path.trim_start_matches('/'));
    let url = url::Url::parse(&joined)
        .map_err(|_| ProviderError::InvalidRequest("unparseable endpoint URL".to_owned()))?;
    validate_request_url(&url, local_only)?;
    let host = url_host(&url)
        .ok_or_else(|| ProviderError::InvalidRequest("AI endpoint URL has no host".to_owned()))?;
    let actual_locality = if is_loopback_host(&host) {
        TargetLocality::Local
    } else {
        TargetLocality::Remote
    };
    let effective_ctx = ctx.with_locality(actual_locality);
    check_dispatch_policy(effective_ctx, policy, local_only)?;
    Ok(url)
}

/// Every AI HTTP client is built here: verifies the hybrid PQ TLS crypto
/// provider (`aws_lc_rs` + `X25519MLKEM768`), disables redirects (so an API
/// key can never leak via a 30x) and sets an explicit timeout. Requests to a
/// server on this computer never go through a proxy of the system.
pub fn ai_http_client(base_url: &str, timeout: Duration) -> Result<reqwest::Client, ProviderError> {
    ferripost_core::ensure_hybrid_tls_provider().map_err(|_| {
        ProviderError::PolicyDenied("hybrid PQ TLS provider unavailable".to_owned())
    })?;
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout);
    let on_this_computer = url::Url::parse(base_url)
        .ok()
        .and_then(|url| url.host_str().map(ferripost_core::is_loopback_host))
        .unwrap_or(false);
    if on_this_computer {
        client = client.no_proxy();
    }
    client
        .build()
        .map_err(|e| ProviderError::Unavailable(format!("HTTP client build failed: {e}")))
}

/// Authorization header value for a key, if present.
pub fn bearer_header(key: Option<&ApiKey>) -> Option<String> {
    key.map(|k| format!("Bearer {}", k.exposure()))
}

/// Maps a reqwest failure to a provider error, preserving cancellation.
pub fn map_reqwest_error(
    error: reqwest::Error,
    cancel: &tokio_util::sync::CancellationToken,
) -> ProviderError {
    if cancel.is_cancelled() {
        return ProviderError::Cancelled;
    }
    if error.is_timeout() {
        return ProviderError::Network("timeout".to_owned());
    }
    ProviderError::Network(error.to_string())
}

// --- P0 #04: Live LocalOnlyGate ---------------------------------------------

/// A LIVE `local_only` kill-switch, checked immediately before every HTTP
/// request, retry and fallback (P0 #04). Clients hold a `LocalOnlyGate`
/// instead of a snapshotted `bool`, so toggling the switch takes effect on
/// the very next dispatch — even for clients constructed before the toggle.
#[derive(Clone, Debug)]
pub struct LocalOnlyGate {
    flag: Arc<AtomicBool>,
}

impl LocalOnlyGate {
    pub fn new(flag: Arc<AtomicBool>) -> Self {
        Self { flag }
    }

    /// The current live value of the kill-switch.
    pub fn is_active(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Checks the live switch against the target locality RIGHT BEFORE
    /// dispatch. A non-loopback target is denied while the switch is active.
    pub fn check(&self, target_is_loopback: bool) -> Result<(), ProviderError> {
        if self.is_active() && !target_is_loopback {
            return Err(ProviderError::PolicyDenied(
                "local_only is active: blocking non-loopback AI request".to_owned(),
            ));
        }
        Ok(())
    }

    /// The shared flag, for callers that toggle the switch.
    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }
}

// --- Canonical AI privacy gate adapter (P0-1, P2 #1) ------------------------

/// Derives the canonical [`ProtectedMailClass`] from `message_security` columns
/// (`encrypted` flag + `signature` status). Both encrypted and signed PGP/S/MIME
/// mail are treated as protected; plain mail has neither flag set.
pub fn message_protection_class(encrypted: bool, signature: Option<&str>) -> ProtectedMailClass {
    if encrypted {
        ProtectedMailClass::Encrypted
    } else if signature.is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none")) {
        ProtectedMailClass::SignedOnly
    } else {
        ProtectedMailClass::Plain
    }
}

/// Evaluates the single canonical `ferripost_core::check_ai_dispatch` privacy gate
/// and translates denial into [`ProviderError::PolicyDenied`].
pub fn check_dispatch_policy(
    ctx: DispatchContext,
    policy: AiPolicy,
    local_only_active: bool,
) -> Result<(), ProviderError> {
    check_ai_dispatch(policy, local_only_active, ctx).map_err(|_| {
        ProviderError::PolicyDenied(format!(
            "AI policy {policy:?} (local_only={local_only_active}) denies {:?} mail to {:?} target",
            ctx.class, ctx.locality
        ))
    })
}
