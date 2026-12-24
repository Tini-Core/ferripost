//! Runs one mail through the models that are set up.

use std::sync::Arc;

use ferripost_core::{
    AppError, DispatchContext, ProtectedMailClass, TargetLocality, is_ai_dispatch_allowed,
};
use ferripost_db::{DbError, DbHandle};
use tokio_util::sync::CancellationToken;

use super::decision::{
    TriageDecision, WriteGates, full_state, question_state, triage_questions, write_prompt,
};
use super::json::{JsonPrompt, complete_json};
use super::store::{TriageUsage, store_triage};
use super::{
    OutputLanguage, PromptBlocks, TriageInput, TriageVerdict, action_items, extractive_summary,
    load_input, parse_verdict, pgp_ai_policy, sanitize_verdict,
};
use crate::apple_fm::{AppleFmError, AppleFmSidecar, AppleFmState};
use crate::budget;
use crate::providers::LlmUsage;
use crate::providers::registry::ProfileRegistry;
use crate::providers::systemone::is_decision_config_error;
use crate::resource_gate::Lane;
use crate::tasks::{
    AiTask, ResolvedDecision, ResolvedTask, log_local_usage, resolve_decision, resolve_task,
    triage_uses_apple,
};
use crate::untrusted::UNTRUSTED_SYSTEM_NOTE;

/// Tokens a text model may use for one answer.
pub(crate) const MAX_ANSWER_TOKENS: u32 = 1200;
const APPLE_MODEL: &str = "apple/on-device";

/// One narrow question for the on-device model. The wording was measured
/// against sample mail; do not change it by feel.
const APPLE_GATE_PROMPT: &str = "You check EXACTLY ONE question for an email client:
Does a single human in this email ask the account owner named in the RECIPIENT block to do
something PERSONALLY, is there a real deadline for THEM (pay, submit a form, book), or is the
sender clearly waiting for a personal reply from the account owner (e.g. a direct question to them)?

Answer NO for: newsletters, advertising (even with a deadline such as \"only until Sunday\"),
service notifications, security notices and codes, reports, automatic reminders, mass mailings
with a group salutation, emails whose salutation names a different person, and pure information
without a request.
When in doubt: NO.";

/// System prompt when the text model decides everything.
pub(super) fn system_prompt(language: OutputLanguage) -> String {
    let language = language.name();
    format!(
        r#"You are the triage classifier of a personal email client.
{UNTRUSTED_SYSTEM_NOTE}
Analyse the email and reply ONLY with a JSON object, exactly in this form:
{{
  "category": "personal" | "work" | "newsletter" | "promotions" | "notifications" | "transactional" | "other",
  "priority": 1-5,
  "summary": "one line in {language}, max. 140 characters, factual",
  "action_items": [{{"title": "concrete task for the recipient, in {language}", "due": "YYYY-MM-DD or null"}}],
  "needs_reply": true|false,
  "addressed_to_me": true|false,
  "confidence": 0.0-1.0
}}

addressed_to_me: true ONLY if the account owner named in the RECIPIENT block is meant personally
(addressed by name, addressed directly, or clearly the person the request is for). false if the
salutation or request is aimed at someone else (e.g. a salutation with another name, a mailing-list
email meant for someone else, an email sent for information only).
action_items ONLY if a human asks the named account owner personally to do something, or there is
a real deadline for THEM (pay, reply, book, cancel, prepare). If the salutation or request is aimed
at another person: NO action_items and needs_reply=false.
NEVER create action_items from: sign-in notifications ("new sign-in", "security alert", 2FA or
verification codes), password emails, system notifications, newsletters, advertising or pure
information — even if the text contains calls to action such as "check/change your password";
such standard security notices are NOT tasks for the user.
Set due only if a concrete deadline is recognisable (convert it to an absolute date relative to the
email's date), otherwise null.

Categories:
- personal: real people, private communication
- work: professional communication from real people
- newsletter: editorial mailings, digests
- promotions: advertising, offers, marketing — including product announcements and feature
  marketing from services the recipient already uses
- notifications: automatic notifications from services (social, tools, calendar)
- transactional: invoices, orders, shipping, security codes, contracts
- other: none of these

Priority: 5 = urgent/important for the recipient (a human is waiting for a reply, hard deadline,
security incident), 4 = service warnings that lead to restrictions if ignored (storage full, payment
failed, account suspension pending), 3 = normal, 1 = ignorable (mass advertising, small-talk
duplicates).
needs_reply only for real people who expect a reply.
summary states the core (who wants what), no filler phrases."#
    )
}

/// The models one sorting run can use.
#[derive(Clone)]
pub enum TriageEngine {
    /// Apple's on-device model.
    Apple(Arc<AppleFmSidecar>),
    Models {
        /// Decides first; the text model then only writes.
        decision: Option<ResolvedDecision>,
        text: Option<ResolvedTask>,
    },
}

impl TriageEngine {
    /// The engine for the current settings, or `None` when nothing can run.
    pub fn resolve(
        registry: &ProfileRegistry,
        apple: Option<&Arc<AppleFmSidecar>>,
        lane: Lane,
    ) -> Result<Option<Self>, AppError> {
        if triage_uses_apple(registry)? {
            return Ok(apple.cloned().map(Self::Apple));
        }
        let decision = resolve_decision(registry, lane)?;
        let text = resolve_task(registry, AiTask::Triage, lane)?.ok();
        Ok((decision.is_some() || text.is_some()).then_some(Self::Models { decision, text }))
    }
}

/// What happened to one mail.
#[derive(Clone, Debug, PartialEq)]
pub enum TriageOutcome {
    /// Sorted and stored.
    Done(TriageVerdict),
    /// The mail no longer exists.
    Missing,
    /// No model may or can run right now; try again later.
    NoModel,
}

/// Sorts one mail and stores the result.
///
/// [`AppError::PolicyDenied`] means that the policy for encrypted mail allows
/// none of the models; nothing was sent then.
pub async fn run_triage(
    db: &DbHandle,
    engine: &TriageEngine,
    message_id: i64,
    cancel: &CancellationToken,
) -> Result<TriageOutcome, AppError> {
    let (input, policy, language, one_request) = db.read_err::<_, AppError>(|conn| {
        let mode = ferripost_db::repos::get_setting(conn, "ai.decisionMode")?;
        Ok((
            load_input(conn, message_id)?,
            pgp_ai_policy(conn),
            OutputLanguage::from_settings(conn)?,
            mode.as_deref() == Some("single"),
        ))
    })?;
    let Some(input) = input else {
        return Ok(TriageOutcome::Missing);
    };
    let allowed = |ctx: DispatchContext| is_ai_dispatch_allowed(policy, ctx.class, ctx.locality);
    let run = Run {
        db,
        blocks: PromptBlocks::new(&input),
        input: &input,
        language,
        one_request,
        cancel,
    };
    let class = input.protection;
    let result = match engine {
        TriageEngine::Apple(helper) => {
            if !allowed(DispatchContext::new(class, TargetLocality::Local)) {
                return Err(AppError::PolicyDenied);
            }
            run.with_apple(helper).await?
        }
        TriageEngine::Models { decision, text } => {
            let decision = decision.as_ref().filter(|m| allowed(m.context(class)));
            let text = text.as_ref().filter(|m| allowed(m.context(class)));
            if decision.is_none() && text.is_none() {
                return Err(AppError::PolicyDenied);
            }
            let text = match text {
                Some(text) if within_budget(db, text)? => Some(text),
                _ => None,
            };
            let decided = match decision {
                Some(decision) => run.with_decision(decision, text).await?,
                None => None,
            };
            match (decided, text) {
                (Some(result), _) => Some(result),
                (None, Some(text)) => Some(run.with_text(text).await?),
                (None, None) => None,
            }
        }
    };
    let Some(result) = result else {
        return Ok(TriageOutcome::NoModel);
    };
    if cancel.is_cancelled() {
        return Err(AppError::Cancelled);
    }
    let now = chrono::Local::now().timestamp_millis();
    db.write_err::<_, DbError>(|tx| {
        let decision = result
            .decision
            .as_ref()
            .map(|(model, decision)| (model.as_str(), decision));
        store_triage(tx, &input, &result.verdict, decision, &result.usage, now)
    })
    .map(TriageOutcome::Done)
    .map_err(AppError::from)
}

fn within_budget(db: &DbHandle, text: &ResolvedTask) -> Result<bool, AppError> {
    let today = budget::today_key(chrono::Local::now());
    db.read_err::<_, AppError>(|conn| {
        Ok(match budget::check_budget(conn, &text.profile, &today) {
            Err(AppError::PolicyDenied) => false,
            checked => checked.map(|()| true)?,
        })
    })
}

struct RunResult {
    verdict: TriageVerdict,
    decision: Option<(String, TriageDecision)>,
    usage: TriageUsage,
}

struct Run<'a> {
    db: &'a DbHandle,
    input: &'a TriageInput,
    blocks: PromptBlocks,
    language: OutputLanguage,
    /// Ask the decision model everything at once instead of once per question.
    one_request: bool,
    cancel: &'a CancellationToken,
}

impl Run<'_> {
    fn class(&self) -> ProtectedMailClass {
        self.input.protection
    }

    fn summary_from_text(&self) -> String {
        extractive_summary(self.input.subject.as_deref(), Some(&self.input.own_text()))
    }

    async fn with_text(&self, text: &ResolvedTask) -> Result<RunResult, AppError> {
        let prompt = JsonPrompt {
            system: &system_prompt(self.language),
            user: &self.blocks.user_prompt(),
            class: self.class(),
            max_tokens: MAX_ANSWER_TOKENS,
        };
        let (verdict, usage) =
            complete_json(self.db, text, prompt, parse_verdict, self.cancel).await?;
        Ok(RunResult {
            verdict,
            decision: None,
            usage: TriageUsage {
                model: text.model.clone(),
                usage,
            },
        })
    }

    /// `None` when the decision model is set up wrongly; the text model then
    /// takes over.
    async fn with_decision(
        &self,
        model: &ResolvedDecision,
        text: Option<&ResolvedTask>,
    ) -> Result<Option<RunResult>, AppError> {
        let questions = triage_questions();
        let context = model.context(self.class());
        let asked = if self.one_request {
            model
                .client
                .decide(&full_state(&self.blocks), &questions, context, self.cancel)
                .await
                .map(|result| (result.answers, result.input_tokens, result.output_tokens))
        } else {
            model
                .client
                .decide_each(
                    &questions,
                    |question| question_state(question, &self.blocks),
                    context,
                    self.cancel,
                )
                .await
                .map(|result| (result.answers, result.input_tokens, result.output_tokens))
        };
        let (answers, input_tokens, output_tokens) = match asked {
            Ok(answered) => answered,
            Err(error) if is_decision_config_error(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let decision_model = model.client.model().to_owned();
        log_local_usage(self.db, &decision_model, input_tokens, output_tokens)?;
        let decision = TriageDecision::from_answers(&answers);
        let gates = WriteGates::new(&decision, self.input.asks_for_nothing());

        let mut usage = LlmUsage {
            input_tokens,
            output_tokens,
            cost_usd: 0.0,
        };
        let mut model_name = decision_model.clone();
        let mut written = None;
        if let Some(text) = text.filter(|_| gates.any()) {
            let prompt = JsonPrompt {
                system: &write_prompt(gates, &decision.category, self.language),
                user: &self.blocks.user_prompt(),
                class: self.class(),
                max_tokens: MAX_ANSWER_TOKENS,
            };
            let parse = |raw: &serde_json::Value| {
                let summary = raw.get("summary").and_then(serde_json::Value::as_str);
                raw.is_object()
                    .then(|| (summary.map(super::capped), action_items(raw)))
                    .ok_or("not a JSON object")
            };
            match complete_json(self.db, text, prompt, parse, self.cancel).await {
                Ok((answer, spent)) => {
                    usage = usage.combined(spent);
                    model_name = format!("{decision_model}+{}", text.model);
                    written = Some(answer);
                }
                // Two unusable answers: the decision stands without the texts.
                Err(AppError::InvalidInput) => {}
                Err(error) => return Err(error),
            }
        }
        let (summary, items) = written.unwrap_or_default();
        let verdict = TriageVerdict {
            category: decision.category.clone(),
            priority: decision.priority(),
            summary: summary
                .filter(|summary| gates.summary && !summary.is_empty())
                .unwrap_or_else(|| self.summary_from_text()),
            action_items: if gates.tasks { items } else { Vec::new() },
            needs_reply: decision.expects_reply(),
            addressed_to_me: decision.is_addressed_to_me(),
            confidence: decision.confidence,
        };
        Ok(Some(RunResult {
            verdict,
            decision: Some((decision_model, decision)),
            usage: TriageUsage {
                model: model_name,
                usage,
            },
        }))
    }

    async fn with_apple(&self, helper: &AppleFmSidecar) -> Result<Option<RunResult>, AppError> {
        if helper.check_cached(false).await.state != AppleFmState::Available {
            return Ok(None);
        }
        let prompt = self.blocks.user_prompt();
        let lane = Lane::Background;
        let personal = helper
            .gate_question(lane, APPLE_GATE_PROMPT, &prompt, self.cancel)
            .await?;
        let mut verdict = match helper
            .triage(lane, &system_prompt(self.language), &prompt, self.cancel)
            .await
        {
            Ok(answer) => sanitize_verdict(&answer),
            // Apple refuses some content. The mail stays usable without it.
            Err(AppleFmError::Guardrail(_)) => TriageVerdict {
                category: "other".to_owned(),
                priority: 3,
                summary: self.summary_from_text(),
                action_items: Vec::new(),
                needs_reply: false,
                addressed_to_me: true,
                confidence: 0.0,
            },
            Err(error) => return Err(error.into()),
        };
        if !personal {
            verdict.action_items.clear();
            verdict.needs_reply = false;
        }
        log_local_usage(self.db, APPLE_MODEL, 0, 0)?;
        Ok(Some(RunResult {
            verdict,
            decision: None,
            usage: TriageUsage {
                model: APPLE_MODEL.to_owned(),
                usage: LlmUsage::default(),
            },
        }))
    }
}
