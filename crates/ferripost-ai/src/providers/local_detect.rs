//! Detection of locally running AI servers.
//!
//! Probes EXCLUSIVELY hardwired loopback addresses — no host from user input,
//! no credentials, no redirects. Hence also allowed under "Local only".

use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use tokio_util::sync::CancellationToken;

use super::{LOCAL_PROBE_TIMEOUT, ai_http_client};

/// Kind of a detected local server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalServerKind {
    Ollama,
    LmStudio,
    LlamaCpp,
    LocalAi,
}

impl LocalServerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lmstudio",
            Self::LlamaCpp => "llamacpp",
            Self::LocalAi => "localai",
        }
    }

    /// The name of the program, as the user knows it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::LlamaCpp => "llama.cpp",
            Self::LocalAi => "LocalAI",
        }
    }
}

/// One detected local server.
#[derive(Clone, Debug)]
pub struct DetectedLocalServer {
    pub kind: LocalServerKind,
    /// Base URL for a profile, incl. `/v1`.
    pub base_url: String,
    pub models: Vec<String>,
    /// Models dedicated to fast yes/no decision tasks (e.g. Ollama `clef-flash`).
    pub decision_models: Vec<String>,
}

/// Auto-selected triage (fast/small) and draft (capable/larger) models from a
/// local server's model list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedLocalModels {
    pub triage: String,
    pub draft: String,
}

fn is_embedding_model(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("embed")
        || lower.contains("bge-")
        || lower.contains("e5-")
        || lower.contains("rerank")
        || lower.contains("whisper")
}

/// Whether the name belongs to a decision model. Those only score options
/// that they are given and refuse to chat (<https://ollama.com/search?c=decision>).
pub fn is_decision_model_name(name: &str) -> bool {
    const FAMILIES: [&str; 6] = ["clef", "nimble", "tev1", "decision", "decider", "-jev"];
    /// Too short to be looked for inside of other names.
    const SHORT: [&str; 4] = ["d1", "d3", "kev", "laya"];
    let lower = name.to_ascii_lowercase();
    let own = lower.rsplit('/').next().unwrap_or_default();
    let base = own.split([':', '-', '.']).next().unwrap_or_default();
    SHORT.contains(&base) || FAMILIES.iter().any(|family| own.contains(family))
}

/// Whether a model with this name can chat, as far as the name tells.
pub fn is_chat_model_name(name: &str) -> bool {
    !is_embedding_model(name) && !is_decision_model_name(name)
}

/// What Ollama knows about a model. Other servers and those on other computers
/// are `None`.
async fn model_details(base_url: &str, model: &str, cancel: &CancellationToken) -> Option<Value> {
    let ask = async {
        let mut url = url::Url::parse(base_url).ok()?;
        if !ferripost_core::is_loopback_host(url.host_str()?) {
            return None;
        }
        url.set_path("/api/show");
        let client = ai_http_client(base_url, LOCAL_PROBE_TIMEOUT).ok()?;
        let body = serde_json::json!({ "model": model });
        let response = client.post(url).json(&body).send().await.ok()?;
        response.error_for_status().ok()?.json().await.ok()
    };
    tokio::select! {
        details = ask => details,
        _ = cancel.cancelled() => None,
    }
}

/// Asks Ollama whether a model only makes decisions. New ones have names that
/// nobody knows yet. Servers and old versions that do not say: `false`.
pub(crate) async fn only_decides(base_url: &str, model: &str, cancel: &CancellationToken) -> bool {
    let details = model_details(base_url, model, cancel).await;
    details
        .as_ref()
        .and_then(|details| details.get("capabilities")?.as_array())
        .is_some_and(|abilities| abilities.iter().any(|ability| ability == "decision"))
}

/// Whether a model always thinks but can keep it short. Muse Glimmer is one:
/// asked not to think, Ollama lets it think at its default, the longest level.
/// (<https://docs.ollama.com/api/openai-compatibility>)
pub(crate) async fn always_thinks(base_url: &str, model: &str, cancel: &CancellationToken) -> bool {
    type Known = HashMap<(String, String), bool>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (base_url.to_owned(), model.to_owned());
    if let Some(answer) = known().get(&key) {
        return *answer;
    }
    let Some(details) = model_details(base_url, model, cancel).await else {
        return false;
    };
    let levels = details
        .pointer("/thinking/values")
        .and_then(Value::as_array);
    let answer = levels.is_some_and(|levels| {
        let can_stop = |level: &Value| level == false || level == "none" || level == "off";
        levels.iter().any(|level| level == "low") && !levels.iter().any(can_stop)
    });
    known().insert(key, answer);
    answer
}

/// Parses an approximate parameter count in billions from a model tag (e.g. `qwen2.5:7b` -> `7.0`).
fn approx_billions(name: &str) -> Option<f32> {
    let lower = name.to_ascii_lowercase();
    for token in lower.split([':', '-', '_', '/', ' ']) {
        if let Some(num) = token.strip_suffix('b')
            && let Ok(val) = num.parse::<f32>()
            && val > 0.1
            && val < 1000.0
        {
            return Some(val);
        }
    }
    None
}

/// Picks the best triage (smallest >= 3B, else smallest) and draft (largest)
/// chat models from `models`, excluding embedding/audio/decision-only models.
pub fn pick_local_models(models: &[String]) -> Option<PickedLocalModels> {
    let chat: Vec<&String> = models.iter().filter(|m| is_chat_model_name(m)).collect();
    if chat.is_empty() {
        return None;
    }
    let mut sized: Vec<(f32, &String)> = chat
        .iter()
        .filter_map(|m| approx_billions(m).map(|b| (b, *m)))
        .collect();
    sized.sort_by(|a, b| a.0.total_cmp(&b.0));

    let triage = sized
        .iter()
        .find(|(b, _)| *b >= 3.0)
        .or_else(|| sized.first())
        .map(|(_, m)| (*m).clone())
        .unwrap_or_else(|| chat[0].clone());
    let draft = sized
        .last()
        .map(|(_, m)| (*m).clone())
        .unwrap_or_else(|| chat[0].clone());
    Some(PickedLocalModels { triage, draft })
}

/// One probe candidate.
#[derive(Clone, Debug)]
pub struct Probe {
    pub kind: LocalServerKind,
    pub base: Cow<'static, str>,
}

impl Probe {
    pub const fn new(kind: LocalServerKind, base: &'static str) -> Self {
        Self {
            kind,
            base: Cow::Borrowed(base),
        }
    }

    /// A probe with a runtime URL (tests with ephemeral loopback ports).
    pub fn owned(kind: LocalServerKind, base: String) -> Self {
        Self {
            kind,
            base: Cow::Owned(base),
        }
    }
}

/// Hardcoded candidates; Ollama additionally under "localhost".
pub const PROBES: &[Probe] = &[
    Probe::new(LocalServerKind::Ollama, "http://127.0.0.1:11434/v1"),
    Probe::new(LocalServerKind::Ollama, "http://localhost:11434/v1"),
    Probe::new(LocalServerKind::LmStudio, "http://127.0.0.1:1234/v1"),
    Probe::new(LocalServerKind::LlamaCpp, "http://127.0.0.1:8080/v1"),
    Probe::new(LocalServerKind::LocalAi, "http://127.0.0.1:8000/v1"),
];

const MAX_MODELS: usize = 200;
const MAX_ID_LEN: usize = 200;

/// Probes one candidate. Every probe URL is validated as loopback HTTP before
/// the request — a non-loopback probe is a coding error and refused.
async fn probe_one(
    client: &reqwest::Client,
    probe: &Probe,
    cancel: &CancellationToken,
) -> Option<DetectedLocalServer> {
    let url = super::secure_endpoint(
        &probe.base,
        "models",
        false,
        super::AiPolicy::Local,
        super::DispatchContext::plain(super::TargetLocality::Local),
    )
    .ok()?;
    // Defense in depth: detection only ever talks to loopback.
    let host = url.host_str()?.to_ascii_lowercase();
    if !ferripost_core::is_loopback_host(&host) {
        return None;
    }
    let request = client.get(url).header("Accept", "application/json");
    let response = tokio::select! {
        result = request.send() => result.ok()?,
        _ = cancel.cancelled() => return None,
    };
    if !response.status().is_success() {
        return None;
    }
    let text = tokio::select! {
        result = response.text() => result.ok()?,
        _ = cancel.cancelled() => return None,
    };
    let body: Value = serde_json::from_str(&text).ok()?;
    let rows = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(Value::as_array)?;
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        let id = ["id", "model", "name"]
            .iter()
            .filter_map(|key| row.get(*key).and_then(Value::as_str))
            .find(|v| !v.is_empty());
        if let Some(id) = id
            && id.len() <= MAX_ID_LEN
        {
            seen.insert(id.to_owned());
        }
        if seen.len() >= MAX_MODELS {
            break;
        }
    }
    let mut models = Vec::new();
    let mut decision_models = Vec::new();
    for id in seen {
        if is_decision_model_name(&id) {
            decision_models.push(id);
        } else if !is_embedding_model(&id) {
            models.push(id);
        }
    }
    Some(DetectedLocalServer {
        kind: probe.kind,
        base_url: probe.base.to_string(),
        models,
        decision_models,
    })
}

/// Probes all candidates in parallel; hits in fixed order, once per port
/// (localhost and 127.0.0.1 on the same port are the same server).
pub async fn detect_local_servers(cancel: &CancellationToken) -> Vec<DetectedLocalServer> {
    detect_with_probes(PROBES, cancel).await
}

/// Probe runner with an injectable candidate list (tests point at ephemeral
/// loopback ports).
pub async fn detect_with_probes(
    probes: &[Probe],
    cancel: &CancellationToken,
) -> Vec<DetectedLocalServer> {
    let Ok(client) = ai_http_client("http://127.0.0.1", LOCAL_PROBE_TIMEOUT) else {
        return Vec::new();
    };
    let futures = probes.iter().map(|probe| probe_one(&client, probe, cancel));
    let results = futures_util::future::join_all(futures).await;
    let mut found: Vec<DetectedLocalServer> = Vec::new();
    for server in results.into_iter().flatten() {
        let port = url::Url::parse(&server.base_url)
            .ok()
            .and_then(|u| u.port());
        let duplicate = found
            .iter()
            .any(|f| url::Url::parse(&f.base_url).ok().and_then(|u| u.port()) == port);
        if !duplicate {
            found.push(server);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_models_are_never_picked_for_chat() {
        let decides = [
            "d3:4b",
            "d3.1-nano",
            "d1-omni:3b",
            "clef-2",
            "pplx-decider",
            "me/d3:2b",
        ];
        assert!(decides.iter().all(|name| is_decision_model_name(name)));
        let chats = [
            "bonsai-2:9b",
            "qwen3:4b",
            "gemma4:26b-mlx",
            "deepseek-d3x:7b",
            "d30:4b",
        ];
        assert!(chats.iter().all(|name| !is_decision_model_name(name)));
        let models = [
            "gemma4:26b-mlx",
            "inkling-2-mini:26b-a5b-nvfp4",
            "bonsai-2:9b",
            "d3:4b",
        ];
        let picked = pick_local_models(&models.map(str::to_owned)).expect("models");
        assert_eq!(picked.triage, "bonsai-2:9b");
        let larger = ["qwen4:35b-a3b-dflash2-nvfp4", "muse-glimmer-1.5:30b"];
        let models = [&models[..], &larger].concat();
        let picked = pick_local_models(
            &models
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>(),
        )
        .expect("models");
        assert_eq!(picked.triage, "bonsai-2:9b");
        assert_eq!(picked.draft, "qwen4:35b-a3b-dflash2-nvfp4");
    }

    #[test]
    fn probes_are_loopback_only() {
        for probe in PROBES {
            let url = url::Url::parse(probe.base.as_ref()).expect("probe url");
            let host = url.host_str().expect("host");
            assert!(
                ferripost_core::is_loopback_host(host),
                "probe {} must be loopback",
                probe.base
            );
            assert_eq!(url.scheme(), "http");
        }
    }

    #[tokio::test]
    async fn non_loopback_probe_is_refused() {
        // A «probe» pointing at a non-loopback host must never be contacted.
        let evil = [Probe::owned(
            LocalServerKind::Ollama,
            "http://192.168.1.50:11434/v1".to_owned(),
        )];
        let found = detect_with_probes(&evil, &CancellationToken::new()).await;
        assert!(found.is_empty());
    }

    #[tokio::test]
    async fn unreachable_probes_yield_nothing() {
        // Port 9 (discard) on loopback is closed; detection must not error.
        let probes = [Probe::new(LocalServerKind::Ollama, "http://127.0.0.1:9/v1")];
        let found = detect_with_probes(&probes, &CancellationToken::new()).await;
        assert!(found.is_empty());
    }
}
