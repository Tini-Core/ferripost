//! Model lists: what a server reports and the short choice that the settings
//! offer from OpenRouter's long catalog.

use std::collections::BTreeMap;

use serde_json::Value;

/// More than any server really has.
const MAX_MODELS: usize = 2_000;
const MAX_ID_LEN: usize = 200;
const LARGE_CONTEXT: u64 = 100_000;

/// One model of a `/models` list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    /// Tokens that fit into one request.
    pub context: Option<u64>,
    /// US dollars for a million tokens of input; 0 when the server names none.
    pub prompt_per_m: f64,
    /// It understands recordings.
    pub audio_in: bool,
}

impl From<String> for ModelInfo {
    fn from(id: String) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }
}

/// Reads the answer of `GET {base}/models`. Some servers call the list
/// `models` and the id `model` or `name`.
pub(crate) fn parse_model_list(answer: &Value) -> Vec<ModelInfo> {
    let rows = ["data", "models"]
        .iter()
        .find_map(|key| answer.get(key)?.as_array());
    let mut models: Vec<ModelInfo> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows.into_iter().flatten() {
        let id = ["id", "model", "name"]
            .iter()
            .filter_map(|key| row.get(key)?.as_str())
            .find(|id| !id.is_empty() && id.len() <= MAX_ID_LEN);
        let Some(id) = id.filter(|id| seen.insert(id.to_string())) else {
            continue;
        };
        let price = row["pricing"]["prompt"]
            .as_str()
            .and_then(|price| price.parse::<f64>().ok())
            .filter(|price| price.is_finite() && *price > 0.)
            .unwrap_or_default();
        let audio_in = row["architecture"]["input_modalities"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "audio"));
        models.push(ModelInfo {
            id: id.to_owned(),
            context: row.get("context_length").and_then(Value::as_u64),
            prompt_per_m: (price * 1e8).round() / 100.,
            audio_in,
        });
        if models.len() == MAX_MODELS {
            break;
        }
    }
    models
}

/// What a model of the catalog is wanted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogUse {
    /// Many short answers: the cheapest models.
    Sort,
    /// Good texts: the strongest models.
    Write,
    /// Recordings: the cheapest models that listen.
    Dictate,
}

/// The makers whose models are offered.
const MAKERS: [&str; 8] = [
    "anthropic",
    "openai",
    "google",
    "mistralai",
    "deepseek",
    "meta-llama",
    "qwen",
    "x-ai",
];

fn maker(model: &ModelInfo) -> &str {
    model.id.split('/').next().unwrap_or_default()
}

fn offered(model: &ModelInfo, wanted: CatalogUse) -> bool {
    let has = |parts: &[&str]| parts.iter().any(|part| model.id.contains(part));
    let sold = MAKERS.contains(&maker(model))
        && model.prompt_per_m > 0.
        && !has(&[":free", "-exp"])
        && (model.audio_in || model.context.unwrap_or(0) >= 32_000);
    let text = !model.audio_in
        && !has(&[
            "audio",
            "image",
            "video",
            "realtime",
            "tts",
            "transcribe",
            "search",
            "-fast",
            "computer-use",
        ]);
    sold && match wanted {
        CatalogUse::Sort => text,
        CatalogUse::Write => {
            text && model.prompt_per_m <= 25. && model.context.unwrap_or(0) >= LARGE_CONTEXT
        }
        CatalogUse::Dictate => model.audio_in && !has(&["image", "video", "realtime"]),
    }
}

/// A few models of OpenRouter's catalog for one task, with the current one
/// always among them.
pub fn suggested_models(
    catalog: &[ModelInfo],
    wanted: CatalogUse,
    current: &str,
) -> Vec<ModelInfo> {
    let mut models: Vec<&ModelInfo> = catalog.iter().filter(|m| offered(m, wanted)).collect();
    models.sort_by(|a, b| a.prompt_per_m.total_cmp(&b.prompt_per_m));
    if wanted == CatalogUse::Write {
        models.reverse();
    }
    let (per_maker, limit) = match wanted {
        CatalogUse::Dictate => (2, 5),
        CatalogUse::Sort | CatalogUse::Write => (1, 4),
    };
    let mut taken: BTreeMap<&str, usize> = BTreeMap::new();
    let mut picked: Vec<ModelInfo> = models
        .into_iter()
        .filter(|model| {
            let count = taken.entry(maker(model)).or_default();
            *count += 1;
            *count <= per_maker
        })
        .take(limit)
        .cloned()
        .collect();
    if !current.is_empty() && !picked.iter().any(|model| model.id == current) {
        let known = catalog.iter().find(|model| model.id == current).cloned();
        picked.insert(0, known.unwrap_or_else(|| current.to_owned().into()));
        picked.truncate(5);
    }
    picked
}

/// Could this be an id of OpenRouter, `provider/model`?
pub fn is_openrouter_id(id: &str) -> bool {
    let word = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c))
    };
    id.len() <= MAX_ID_LEN
        && id
            .split_once('/')
            .is_some_and(|(maker, model)| word(maker) && word(model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(id: &str, price: f64, context: u64) -> ModelInfo {
        ModelInfo {
            id: id.to_owned(),
            context: Some(context),
            prompt_per_m: price,
            audio_in: false,
        }
    }

    fn ids(models: &[ModelInfo]) -> Vec<&str> {
        models.iter().map(|model| model.id.as_str()).collect()
    }

    #[test]
    fn reads_openrouter_and_local_lists() {
        let openrouter = parse_model_list(&json!({"data": [
            {"id": "openai/a", "context_length": 128000, "pricing": {"prompt": "0.0000025"},
             "architecture": {"input_modalities": ["text", "audio"]}},
            {"id": "openai/a"},
            {"id": ""},
        ]}));
        assert_eq!(
            openrouter,
            [ModelInfo {
                id: "openai/a".to_owned(),
                context: Some(128_000),
                prompt_per_m: 2.5,
                audio_in: true,
            }]
        );
        let local = parse_model_list(&json!({"models": [{"model": "qwen4:9b"}, {"name": "b"}]}));
        assert_eq!(ids(&local), ["qwen4:9b", "b"]);
        assert!(parse_model_list(&json!({"error": "no"})).is_empty());
    }

    #[test]
    fn a_short_list_fits_the_task() {
        let mut listens = model("google/listens", 0.5, 32_000);
        listens.audio_in = true;
        let catalog = [
            model("openai/small", 0.1, 128_000),
            model("openai/large", 10., 400_000),
            model("google/small", 0.2, 1_000_000),
            model("google/image", 0.05, 1_000_000),
            model("anthropic/huge", 60., 200_000),
            model("anthropic/strong", 15., 200_000),
            model("unknown/cheap", 0.01, 128_000),
            model("qwen/free:free", 0.01, 128_000),
            listens,
        ];
        let sort = suggested_models(&catalog, CatalogUse::Sort, "");
        assert_eq!(
            ids(&sort),
            ["openai/small", "google/small", "anthropic/strong"]
        );
        let write = suggested_models(&catalog, CatalogUse::Write, "");
        assert_eq!(
            ids(&write),
            ["anthropic/strong", "openai/large", "google/small"]
        );
        let dictate = suggested_models(&catalog, CatalogUse::Dictate, "");
        assert_eq!(ids(&dictate), ["google/listens"]);
        // The chosen model stays visible, also when nobody knows it.
        for current in ["unknown/cheap", "moonshotai/kimi-k2"] {
            let list = suggested_models(&catalog, CatalogUse::Sort, current);
            assert_eq!(list[0].id, current);
        }
    }

    #[test]
    fn only_full_ids_are_accepted() {
        for id in ["moonshotai/kimi-k2", "a/b:free", "x-ai/grok_4.5"] {
            assert!(is_openrouter_id(id), "{id}");
        }
        for id in ["", "kimi", "/a", "a/", "a/b/c", "a/b c", "a/ü"] {
            assert!(!is_openrouter_id(id), "{id}");
        }
    }
}
