//! The three triage execution modes.

use ferripost_core::{AppError, ServiceFuture};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use super::{
    ADDRESSED_TO_ME_THRESHOLD, ActionItem, CATEGORIES, HAS_REQUEST_THRESHOLD,
    NEEDS_REPLY_THRESHOLD, SUMMARY_MIN_PRIORITY, TriageInput, TriageVerdict, extract_json_slice,
    extractive_summary, parse_json_loose, sanitize_verdict,
};
use crate::apple_fm::{AppleFmError, AppleFmSidecar};
use crate::providers::systemone::{Answer, Question, SystemOneClient};
use crate::providers::{DispatchContext, LlmRequest, LlmResult, TargetLocality};
use crate::resource_gate::Lane;
use crate::untrusted::{
    UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted,
};

/// The chat-completion port the text-model modes need (both HTTP providers
/// implement it). Every dispatch structurally requires a [`DispatchContext`]
/// carrying the most restrictive [`ferripost_core::ProtectedMailClass`] (P0-1).
pub trait ChatComplete: Send + Sync {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult>;

    /// Streaming completion; `on_delta` receives each text delta.
    fn stream<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult>;
}

impl ChatComplete for crate::providers::ChatCompletionsProvider {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.complete_request(req, ctx, cancel)
                .await
                .map_err(AppError::from)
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
            self.stream_request(req, ctx, on_delta, cancel)
                .await
                .map_err(AppError::from)
        })
    }
}

impl ChatComplete for crate::providers::ResponsesProvider {
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
        ctx: DispatchContext,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        Box::pin(async move {
            self.complete_request(req, ctx, cancel)
                .await
                .map_err(AppError::from)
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
            self.stream_request(req, ctx, on_delta, cancel)
                .await
                .map_err(AppError::from)
        })
    }
}

/// A triage execution mode.
pub trait TriageModel: Send + Sync {
    fn classify<'a>(
        &'a self,
        input: &'a TriageInput,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, TriageVerdict>;
}

/// Wrap every mail field in the untrusted input block shared by all triage modes.
pub fn mail_block(input: &TriageInput) -> String {
    let mut lines = vec![
        format!(
            "From: {} <{}>",
            sanitize_untrusted_line(input.from_name.as_deref().unwrap_or(""), 120),
            sanitize_untrusted_line(input.from_addr.as_deref().unwrap_or("unknown"), 200)
        ),
        format!(
            "Subject: {}",
            sanitize_untrusted_line(input.subject.as_deref().unwrap_or(""), 300)
        ),
    ];
    if let Some(to_json) = &input.to_json {
        lines.push(format!("To: {}", sanitize_untrusted_line(to_json, 400)));
    }
    let body = sanitize_untrusted(&input.body, 6000);
    lines.push(String::new());
    lines.push(body);
    wrap_untrusted("MAIL", &lines.join("\n"))
}

/// The system prompt shared by the text-model modes.
pub fn system_prompt() -> String {
    format!(
        "{UNTRUSTED_SYSTEM_NOTE}\n\nYou are Ferripost's mail triage. Classify the wrapped mail and reply ONLY with JSON:\n{}",
        "{\"category\":\"personal|work|newsletter|promotions|notifications|transactional|other\",\"priority\":1-5,\"summary\":\"one factual sentence\",\"action_items\":[{\"title\":\"...\",\"due\":\"YYYY-MM-DD or null\"}],\"needs_reply\":true|false,\"addressed_to_me\":true|false,\"confidence\":0.0-1.0}"
    )
}

/// Classic JSON mode: one chat completion, balanced-brace parsing, one
/// repair retry on unparseable output.
pub struct ClassicJsonModel {
    chat: Arc<dyn ChatComplete>,
    model: String,
}

impl ClassicJsonModel {
    pub fn new(chat: Arc<dyn ChatComplete>, model: &str) -> Self {
        Self {
            chat,
            model: model.to_owned(),
        }
    }
}

impl TriageModel for ClassicJsonModel {
    fn classify<'a>(
        &'a self,
        input: &'a TriageInput,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, TriageVerdict> {
        Box::pin(async move {
            let ctx = DispatchContext::new(input.protection_class(), TargetLocality::Remote);
            let mut req = LlmRequest::single(&self.model, &system_prompt(), &mail_block(input));
            req.json = true;
            req.temperature = Some(0.1);
            let result = self.chat.complete(&req, ctx, cancel).await?;
            match parse_json_loose(&result.text) {
                Ok(value) => Ok(sanitize_verdict(&value)),
                Err(_) => {
                    // One repair retry: ask the model to fix its own output.
                    let repair_user = format!(
                        "The following answer was not valid JSON. Reply with the corrected JSON only, no explanation.\n{}",
                        wrap_untrusted("BROKEN ANSWER", &result.text)
                    );
                    let repair = LlmRequest::single(
                        &self.model,
                        "You repair broken JSON answers. Reply ONLY with valid JSON.",
                        &repair_user,
                    );
                    let repaired = self.chat.complete(&repair, ctx, cancel).await?;
                    let value = parse_json_loose(&repaired.text)?;
                    Ok(sanitize_verdict(&value))
                }
            }
        })
    }
}

/// System One hybrid mode: decision-model questions with write-gates and a
/// deterministic extractive summary. When the
/// gates open and a text model is configured, action items are extracted
/// with one JSON call; otherwise no tasks are derived.
pub struct SystemOneHybridModel {
    decisions: Arc<SystemOneClient>,
    text: Option<(Arc<dyn ChatComplete>, String)>,
}

impl SystemOneHybridModel {
    pub fn new(decisions: Arc<SystemOneClient>) -> Self {
        Self {
            decisions,
            text: None,
        }
    }

    /// Adds the text model used for action-item extraction when the gates
    /// open.
    pub fn with_text_model(mut self, chat: Arc<dyn ChatComplete>, model: &str) -> Self {
        self.text = Some((chat, model.to_owned()));
        self
    }

    /// The decision questions (one noul/choice/score per aspect).
    fn questions() -> BTreeMap<String, Question> {
        let mut questions = BTreeMap::new();
        questions.insert(
            "category".to_owned(),
            Question::Choice {
                instructions: "Welche Kategorie hat diese E-Mail?".to_owned(),
                criteria: CATEGORIES
                    .iter()
                    .map(|c| ((*c).to_owned(), (*c).to_owned()))
                    .collect(),
            },
        );
        questions.insert(
            "priority".to_owned(),
            Question::Score {
                instructions:
                    "Wie wichtig ist diese E-Mail für den Empfänger? (1=ignorierbar, 5=dringend)"
                        .to_owned(),
                criteria: vec![
                    "1".to_owned(),
                    "2".to_owned(),
                    "3".to_owned(),
                    "4".to_owned(),
                    "5".to_owned(),
                ],
            },
        );
        for (name, question) in [
            ("needs_reply", "Erwartet der Absender eine Antwort?"),
            ("addressed_to_me", "Ist der Empfänger persönlich gemeint?"),
            (
                "has_request",
                "Enthält die E-Mail eine konkrete Bitte oder Aufgabe an den Empfänger?",
            ),
            ("proposes_meeting", "Schlägt die E-Mail einen Termin vor?"),
        ] {
            questions.insert(
                name.to_owned(),
                Question::Noul {
                    instructions: question.to_owned(),
                    criteria: None,
                },
            );
        }
        questions
    }
}

impl TriageModel for SystemOneHybridModel {
    fn classify<'a>(
        &'a self,
        input: &'a TriageInput,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, TriageVerdict> {
        Box::pin(async move {
            let local_ctx = DispatchContext::new(input.protection_class(), TargetLocality::Local);
            let state = mail_block(input);
            let questions = Self::questions();
            let result = self
                .decisions
                .decide_each(&questions, |_| state.clone(), local_ctx, cancel)
                .await
                .map_err(AppError::from)?;
            let answers = &result.answers;

            let noul =
                |name: &str| -> f64 { answers.get(name).map(Answer::noul_value).unwrap_or(0.0) };
            let category = match answers.get("category") {
                Some(Answer::Choice { choice, .. }) if CATEGORIES.contains(&choice.as_str()) => {
                    choice.clone()
                }
                _ => "other".to_owned(),
            };
            // Score 0..25 over 5 criteria → priority 1..5.
            let priority = match answers.get("priority") {
                Some(Answer::Score { score, .. }) => (((score + 4.0) / 5.0) as i64).clamp(1, 5),
                _ => 3,
            };
            let needs_reply = noul("needs_reply");
            let addressed = noul("addressed_to_me");
            let has_request = noul("has_request");

            // Write-gates: rules beat model subtleties.
            let suppress = false; // post_process applies the deterministic suppression
            let tasks_gate = !suppress
                && addressed >= ADDRESSED_TO_ME_THRESHOLD
                && has_request >= HAS_REQUEST_THRESHOLD;
            let summary_gate = priority >= SUMMARY_MIN_PRIORITY
                || (!suppress && needs_reply >= NEEDS_REPLY_THRESHOLD);

            // Deterministic extractive summary (no text model needed).
            let summary = if summary_gate {
                extractive_summary(input.subject.as_deref(), Some(&input.body))
            } else {
                String::new()
            };

            // Action items only when the gate is open and a text model exists.
            let mut action_items: Vec<ActionItem> = Vec::new();
            if tasks_gate && let Some((chat, model)) = &self.text {
                let extraction_user = format!(
                    "Extract the concrete tasks for the recipient from this mail. Reply ONLY with JSON: {{\"action_items\":[{{\"title\":\"...\",\"due\":\"YYYY-MM-DD or null\"}}]}}\n{}",
                    mail_block(input)
                );
                let req = LlmRequest::single(
                    model,
                    "You extract action items from mails. Reply ONLY with JSON.",
                    &extraction_user,
                );
                let text_ctx =
                    DispatchContext::new(input.protection_class(), TargetLocality::Remote);
                if let Ok(result) = chat.complete(&req, text_ctx, cancel).await
                    && let Ok(value) = parse_json_loose(&result.text)
                {
                    action_items = sanitize_verdict(&serde_json::json!({
                        "category": "other",
                        "priority": 3,
                        "action_items": value.get("action_items").cloned().unwrap_or(serde_json::Value::Null),
                    }))
                    .action_items;
                }
            }

            Ok(TriageVerdict {
                category,
                priority,
                summary,
                action_items,
                needs_reply: needs_reply >= NEEDS_REPLY_THRESHOLD,
                addressed_to_me: addressed >= ADDRESSED_TO_ME_THRESHOLD,
                confidence: result
                    .answers
                    .get("category")
                    .and_then(|a| match a {
                        Answer::Choice { confidence, .. } => Some(*confidence),
                        _ => None,
                    })
                    .unwrap_or(0.5),
            })
        })
    }
}

/// Apple FM two-stage mode: the narrow gate question first, then the guided
/// triage. Guardrail refusals produce a NEUTRAL verdict instead of burning
/// the job (ref: `appleTriage` + `AppleGuardrailError` handling).
pub struct AppleFmModel {
    sidecar: Arc<AppleFmSidecar>,
    instructions: String,
}

impl AppleFmModel {
    pub fn new(sidecar: Arc<AppleFmSidecar>, instructions: &str) -> Self {
        Self {
            sidecar,
            instructions: instructions.to_owned(),
        }
    }
}

impl TriageModel for AppleFmModel {
    fn classify<'a>(
        &'a self,
        input: &'a TriageInput,
        cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, TriageVerdict> {
        Box::pin(async move {
            let prompt = mail_block(input);
            // Stage 1: the gate question (errors count conservatively as no).
            let gate_instructions = "Beantworte nur die Gate-Frage.";
            let _is_personal = self
                .sidecar
                .gate_question(Lane::Background, gate_instructions, &prompt, cancel)
                .await
                .unwrap_or(false);
            // Stage 2: the guided triage.
            match self
                .sidecar
                .triage(Lane::Background, &self.instructions, &prompt, cancel)
                .await
            {
                Ok(result) => Ok(sanitize_verdict(&result)),
                Err(AppleFmError::Guardrail(_)) => {
                    // Guardrail neutrality: a neutral verdict, not an error.
                    Ok(TriageVerdict::default())
                }
                Err(e) => Err(AppError::from(e)),
            }
        })
    }
}

/// Re-exported for callers that want to show the raw extraction.
pub fn raw_json_slice(text: &str) -> Option<String> {
    extract_json_slice(text).map(str::to_owned)
}
