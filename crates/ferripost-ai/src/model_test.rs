//! Tries out a model that the user chose, before Ferris relies on it.
//!
//! The text test sends a made-up mail with the same kind of request as the
//! sorting: JSON mode, the same temperature and token limit, and one retry. A
//! model that passes can sort mail. The decision test asks two short questions.
//! No mail of the user is involved.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ferripost_core::{AppError, DispatchContext, ProtectedMailClass};
use tokio_util::sync::CancellationToken;

use crate::budget::is_priced_external;
use crate::providers::registry::ProfileRegistry;
use crate::providers::systemone::{Answer, Question, SystemOneClient, noul_of, score_of};
use crate::providers::{AiProfile, ApiStyle, LlmRequest, LlmResult, ProfilePreset, ProviderError};
use crate::resource_gate::Lane;
use crate::tasks::{is_on_device, local_gate};
use crate::triage::{MAX_ANSWER_TOKENS, extract_json_slice, parse_json_loose};

const SYSTEM: &str = "You sort emails. Reply ONLY with a JSON object of the form \
    {\"category\":\"work|personal|newsletter|other\",\"priority\":1-5} — no other text.";
const MAIL: &str = "From: anna@example.org\nSubject: Quote by Friday\n\n\
    Hi, could you send me the revised quote by Friday? Thanks!";
const REPAIR: &str = "\n\nYour last answer was not valid. Reply now with ONLY the JSON object — \
    no prose, no code fences.";
const INVOICE: &str = "Subject: Invoice no. 4711\n\nHello, please find attached the invoice for \
    120 euros. Please transfer the amount by Friday.";

/// The settings page shows this much of an answer.
const MAX_EXCERPT_CHARS: usize = 600;

/// What is wrong with a model or the way to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelProblem {
    /// The provider was deleted.
    NoProvider,
    /// "Local only" is on and the provider is somewhere else.
    LocalOnly,
    /// OpenRouter without a key.
    NoKey,
    /// It thought and never answered.
    OnlyThinking,
    /// The answer was cut off at the token limit.
    CutOff,
    Empty,
    /// It answered in prose.
    NoJson,
    BrokenJson,
    /// JSON without a usable category or priority.
    WrongFields,
    /// The server refuses JSON mode, which the sorting needs.
    NoJsonMode(String),
    /// The request itself failed.
    Request(String),
}

/// How a text model did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelTest {
    pub problem: Option<ModelProblem>,
    pub took: Duration,
    /// Only for providers that charge.
    pub cost_usd: Option<f64>,
    /// The start of its last answer, word for word.
    pub excerpt: String,
    pub finish_reason: Option<String>,
    pub reasoning_chars: usize,
    pub attempts: usize,
}

impl ModelTest {
    fn failed(problem: ModelProblem) -> Self {
        Self {
            problem: Some(problem),
            ..Self::default()
        }
    }
}

/// How a decision model did.
#[derive(Clone, Debug, PartialEq)]
pub struct DecisionTest {
    /// How sure it is that an invoice is an invoice, from 0 to 1.
    pub invoice: f64,
    /// How urgent it finds the invoice, from 0 to 2.
    pub urgency: Option<f64>,
    pub took: Duration,
}

/// What the answer lacks, or `None` when the sorting could use it.
fn problem_of(result: &LlmResult) -> Option<ModelProblem> {
    let cut_off = result.finish_reason.as_deref() == Some("length");
    if result.text.trim().is_empty() {
        return Some(match (result.reasoning_chars > 0, cut_off) {
            (true, _) => ModelProblem::OnlyThinking,
            (false, true) => ModelProblem::CutOff,
            (false, false) => ModelProblem::Empty,
        });
    }
    if extract_json_slice(&result.text).is_none() {
        return Some(if cut_off {
            ModelProblem::CutOff
        } else {
            ModelProblem::NoJson
        });
    }
    let Ok(answer) = parse_json_loose(&result.text) else {
        return Some(ModelProblem::BrokenJson);
    };
    let category = answer["category"].as_str().unwrap_or_default().trim();
    let priority = match &answer["priority"] {
        serde_json::Value::String(text) => text.trim().parse().ok(),
        number => number.as_f64(),
    };
    let fits = !category.is_empty() && priority.is_some_and(|value| (1. ..=5.).contains(&value));
    (!fits).then_some(ModelProblem::WrongFields)
}

fn excerpt(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(MAX_EXCERPT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The text of a provider error for the settings page.
fn request_problem(error: ProviderError) -> ModelProblem {
    let text = error.to_string();
    let lower = text.to_lowercase();
    let json_mode = ["response_format", "json_object", "json mode"];
    if json_mode.iter().any(|name| lower.contains(name)) {
        ModelProblem::NoJsonMode(text)
    } else {
        ModelProblem::Request(text)
    }
}

/// The provider, if it may be asked at all.
fn usable_profile(
    registry: &ProfileRegistry,
    profile_id: &str,
) -> Result<Result<AiProfile, ModelProblem>, AppError> {
    let Some(profile) = registry.get_profile(profile_id)? else {
        return Ok(Err(ModelProblem::NoProvider));
    };
    if registry.local_only() && !is_on_device(&profile) {
        return Ok(Err(ModelProblem::LocalOnly));
    }
    if profile.preset == ProfilePreset::Openrouter && registry.api_key_for(profile_id)?.is_none() {
        return Ok(Err(ModelProblem::NoKey));
    }
    Ok(Ok(profile))
}

fn context(profile: &AiProfile) -> DispatchContext {
    DispatchContext::from_is_local(ProtectedMailClass::Plain, is_on_device(profile))
}

async fn ask(
    registry: &ProfileRegistry,
    profile: &AiProfile,
    request: &LlmRequest,
    cancel: &CancellationToken,
) -> Result<LlmResult, ModelProblem> {
    let build = |error: AppError| ModelProblem::Request(error.to_string());
    let ctx = context(profile);
    // The user waits for this, so it goes before the background work.
    let gate = local_gate(profile);
    let _permit = match &gate {
        Some(gate) => Some(
            gate.acquire_lane(Lane::Foreground, cancel)
                .await
                .map_err(build)?,
        ),
        None => None,
    };
    let result = match profile.api_style {
        ApiStyle::Chat => {
            let client = registry
                .chat_client(&profile.id, &request.model)
                .map_err(build)?;
            client.complete_request(request, ctx, cancel).await
        }
        ApiStyle::Responses => {
            let client = registry
                .responses_client(&profile.id, &request.model)
                .map_err(build)?;
            client.complete_request(request, ctx, cancel).await
        }
    };
    result.map_err(request_problem)
}

/// Sends the made-up mail to a text model and checks the answer.
pub async fn test_model(
    registry: &ProfileRegistry,
    profile_id: &str,
    model: &str,
    cancel: &CancellationToken,
) -> ModelTest {
    let profile = match usable_profile(registry, profile_id) {
        Ok(Ok(profile)) => profile,
        Ok(Err(problem)) => return ModelTest::failed(problem),
        Err(error) => return ModelTest::failed(ModelProblem::Request(error.to_string())),
    };
    let started = Instant::now();
    let mut test = ModelTest {
        cost_usd: is_priced_external(&profile).then_some(0.),
        ..ModelTest::default()
    };
    for user in [MAIL.to_owned(), format!("{MAIL}{REPAIR}")] {
        let mut request = LlmRequest::single(model, SYSTEM, &user);
        request.json = true;
        request.temperature = Some(0.1);
        request.max_tokens = Some(MAX_ANSWER_TOKENS);
        test.attempts += 1;
        let answered = ask(registry, &profile, &request, cancel).await;
        test.took = started.elapsed();
        let result = match answered {
            Ok(result) => result,
            Err(problem) => {
                test.problem = Some(problem);
                return test;
            }
        };
        test.problem = problem_of(&result);
        test.excerpt = excerpt(&result.text);
        test.finish_reason = result.finish_reason;
        test.reasoning_chars = result.reasoning_chars;
        if let Some(cost) = &mut test.cost_usd {
            *cost += result.usage.cost_usd;
        }
        if test.problem.is_none() {
            break;
        }
    }
    test
}

/// Asks a decision model two questions about a made-up invoice.
pub async fn test_decision_model(
    registry: &ProfileRegistry,
    profile_id: &str,
    model: &str,
    cancel: &CancellationToken,
) -> Result<DecisionTest, ModelProblem> {
    let build = |error: AppError| ModelProblem::Request(error.to_string());
    let profile = usable_profile(registry, profile_id).map_err(build)??;
    let key = registry.api_key_for(profile_id).map_err(build)?;
    let client = SystemOneClient::new(
        &profile.base_url,
        key,
        model,
        registry.local_only_gate(),
        false,
    )
    .map_err(request_problem)?
    .with_ai_policy(registry.ai_policy_gate())
    .with_lane(Lane::Foreground)
    .with_gate(local_gate(&profile));
    let questions = BTreeMap::from([
        (
            "invoice".to_owned(),
            Question::Noul {
                instructions: "Is this an invoice?".to_owned(),
                criteria: Some(BTreeMap::from([
                    ("false".to_owned(), "Not an invoice".to_owned()),
                    ("true".to_owned(), "An invoice".to_owned()),
                ])),
            },
        ),
        (
            "urgency".to_owned(),
            Question::Score {
                instructions: "How urgent is this email?".to_owned(),
                criteria: vec![
                    "Routine: no hurry".to_owned(),
                    "Soon: deadline approaching".to_owned(),
                    "Immediate: deadline expiring".to_owned(),
                ],
            },
        ),
    ]);
    let started = Instant::now();
    let answers = client
        .decide(INVOICE, &questions, context(&profile), cancel)
        .await
        .map_err(request_problem)?
        .answers;
    let urgency = match score_of(&answers, "urgency") {
        Some(Answer::Score { score, .. }) => Some(*score),
        _ => None,
    };
    Ok(DecisionTest {
        invoice: noul_of(&answers, "invoice"),
        urgency,
        took: started.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str) -> LlmResult {
        LlmResult {
            text: text.to_owned(),
            ..LlmResult::default()
        }
    }

    #[test]
    fn an_answer_the_sorting_could_use_passes() {
        for text in [
            r#"{"category":"work","priority":4}"#,
            "Here you go:\n```json\n{\"category\":\"work\",\"priority\":\"4\",}\n```",
        ] {
            assert_eq!(problem_of(&answer(text)), None, "{text}");
        }
    }

    #[test]
    fn an_unusable_answer_says_what_is_wrong() {
        for (text, problem) in [
            ("", ModelProblem::Empty),
            ("This is a work mail.", ModelProblem::NoJson),
            (r#"{"category": work}"#, ModelProblem::BrokenJson),
            (
                r#"{"category":" ","priority":4}"#,
                ModelProblem::WrongFields,
            ),
            (
                r#"{"category":"work","priority":9}"#,
                ModelProblem::WrongFields,
            ),
            (r#"{"category":"work"}"#, ModelProblem::WrongFields),
        ] {
            assert_eq!(problem_of(&answer(text)), Some(problem), "{text}");
        }
    }

    #[test]
    fn a_model_that_never_got_to_answer_is_told_apart() {
        let thinking = LlmResult {
            reasoning_chars: 900,
            finish_reason: Some("length".to_owned()),
            ..answer("")
        };
        assert_eq!(problem_of(&thinking), Some(ModelProblem::OnlyThinking));
        for text in ["", r#"{"category":"wo"#] {
            let cut = LlmResult {
                finish_reason: Some("length".to_owned()),
                ..answer(text)
            };
            assert_eq!(problem_of(&cut), Some(ModelProblem::CutOff));
        }
    }

    #[test]
    fn a_long_answer_is_cut_between_characters() {
        let long = "ä".repeat(MAX_EXCERPT_CHARS + 5);
        assert_eq!(excerpt(&long).chars().count(), MAX_EXCERPT_CHARS + 1);
        assert_eq!(excerpt(" kurz \n"), "kurz");
    }

    #[test]
    fn a_server_without_json_mode_is_recognised() {
        let refused = ProviderError::Http {
            status: 400,
            detail: "response_format is not supported".to_owned(),
        };
        assert!(matches!(
            request_problem(refused),
            ModelProblem::NoJsonMode(_)
        ));
        let down = ProviderError::Network("connection refused".to_owned());
        assert!(matches!(request_problem(down), ModelProblem::Request(_)));
    }
}
