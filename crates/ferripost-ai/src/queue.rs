//! The background job queue: finds mail that still needs sorting or a look
//! for appointments, works through it and steps back when a provider fails.
//!
//! The queue lives in the `ai_jobs` table, so nothing is lost or paid twice
//! when the app closes. One [`AiQueue`] is shared by all workers.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferripost_core::{AppError, Lane, MessageId, is_ai_dispatch_allowed};
use ferripost_db::repos::{
    self, AiJobKind, AiJobRecord, AiJobResult, MailAction, claim_next_ai_job, finish_ai_job,
};
use ferripost_db::{DbError, DbHandle};
use ferripost_security::threat_assessment;
use futures_util::FutureExt as _;
use rusqlite::{OptionalExtension, Transaction, params};
use tokio_util::sync::CancellationToken;

use crate::apple_fm::{AppleFmSidecar, AppleFmState};
use crate::events::{EVENT_CATEGORIES, run_event_extraction};
use crate::followups::{self, FollowupModels};
use crate::providers::registry::ProfileRegistry;
use crate::providers::systemone::{Answer, Question, is_decision_config_error};
use crate::rules::RulesEngine;
use crate::tasks::{
    AiTask, BlockReason, choose_missing_local_models, log_local_usage, resolve_decision,
    resolve_task, triage_uses_apple,
};
use crate::triage::decision::{full_state, question_state, threat_questions, threat_score};
use crate::triage::{
    PROMPT_VERSION, PromptBlocks, TriageEngine, TriageOutcome, load_input, pgp_ai_policy,
    run_triage,
};

/// Jobs that may run side by side. Requests to a local server are still
/// ordered by its own gate, which keeps them behind the user's requests.
pub const CONCURRENCY: usize = 2;
const WINDOW_MS: i64 = 30 * 24 * 3_600_000;
const MAX_ATTEMPTS: i64 = 5;
const RETRY_BASE_MS: i64 = 30_000;
const TRANSIENT_RETRY_MAX_MS: i64 = 10 * 60_000;
/// Wait when no model can run, and pause after several failures in a row.
const PAUSE_MS: i64 = 5 * 60_000;
const FAILURES_UNTIL_PAUSE: u32 = 5;
const PROMPT_VERSION_KEY: &str = "ai.queuePromptVersion";
/// Only mail that arrived after this moment is searched for appointments.
const EVENTS_SINCE_KEY: &str = "ai.eventsSince";
pub const AUTO_JUNK_KEY: &str = "security.autoJunk";

/// Mail in the last 30 days of an inbox without a current annotation. The
/// CROSS JOIN fixes the order so that the folder and date index is used.
const DISCOVER_TRIAGE: &str = "INSERT OR IGNORE INTO ai_jobs (message_id, kind, status)
  SELECT m.id, 'triage', 'pending'
  FROM folders f
  CROSS JOIN messages m ON m.folder_id = f.id
  JOIN accounts a ON a.id = m.account_id
  WHERE f.special_use = '\\Inbox'
    AND coalesce(m.date, m.internal_date) >= ?1
    AND m.body_state = 'full'
    AND a.ai_enabled = 1
    AND NOT EXISTS (SELECT 1 FROM ai_annotations an
                    WHERE an.message_id = m.id AND an.prompt_version = ?2)";

/// What a finished job changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobReport {
    pub message_id: i64,
    /// The mail has a new annotation or suggestion that views should show.
    pub annotated: bool,
    /// The mail was sorted, stays in the inbox and may be announced.
    pub announce: bool,
    /// The mail was filed as spam, so the server queue has work.
    pub moved: bool,
}

#[derive(Default)]
struct Breaker {
    failures: u32,
    paused_until: i64,
}

pub struct AiQueue {
    db: Arc<DbHandle>,
    registry: Arc<ProfileRegistry>,
    apple: Option<Arc<AppleFmSidecar>>,
    breaker: Mutex<Breaker>,
}

impl AiQueue {
    pub fn new(
        db: Arc<DbHandle>,
        registry: Arc<ProfileRegistry>,
        apple: Option<Arc<AppleFmSidecar>>,
    ) -> Self {
        Self {
            db,
            registry,
            apple,
            breaker: Mutex::default(),
        }
    }

    fn breaker(&self) -> MutexGuard<'_, Breaker> {
        self.breaker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call once at start: jobs of a crashed run become available again, and
    /// failed jobs get a new chance when the prompts have changed.
    pub fn recover(&self) -> Result<(), AppError> {
        self.db
            .write_err::<_, DbError>(|tx| {
                tx.execute(
                    "UPDATE ai_jobs SET status = 'pending' WHERE status = 'running'",
                    [],
                )?;
                let version = PROMPT_VERSION.to_string();
                let stored = repos::get_setting(tx, PROMPT_VERSION_KEY)?;
                if stored.as_deref() == Some(&version) {
                    return Ok(());
                }
                if stored.is_some() {
                    tx.execute(
                        "UPDATE ai_jobs SET status = 'pending', attempts = 0,
                                next_attempt_at = NULL
                         WHERE status = 'error'",
                        [],
                    )?;
                }
                repos::set_setting(tx, PROMPT_VERSION_KEY, &version)
            })
            .map_err(AppError::from)
    }

    /// Adds jobs for new mail.
    pub fn discover(&self, now: i64) -> Result<(), AppError> {
        // Apple's model has no appointment search.
        let events = !triage_uses_apple(&self.registry)?;
        self.db
            .write_err::<_, DbError>(|tx| {
                if events {
                    discover_events(tx, now)?;
                }
                tx.execute(DISCOVER_TRIAGE, params![now - WINDOW_MS, PROMPT_VERSION])?;
                Ok(())
            })
            .map_err(AppError::from)
    }

    /// Whether a job is due now.
    pub fn has_work(&self, now: i64) -> Result<bool, AppError> {
        if now < self.breaker().paused_until {
            return Ok(false);
        }
        self.db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM ai_jobs WHERE status = 'pending'
                     AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))",
                    [now],
                    |row| row.get(0),
                )?)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Runs the next job that is due. `None` means that there is nothing to
    /// do right now.
    pub async fn run_next(
        &self,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<Option<JobReport>, AppError> {
        if now < self.breaker().paused_until {
            return Ok(None);
        }
        let job = self
            .db
            .write_err::<_, DbError>(|tx| claim_next_ai_job(tx, now))?;
        let Some(job) = job else {
            return Ok(None);
        };
        let work = std::panic::AssertUnwindSafe(async {
            match job.kind {
                AiJobKind::Events => self.run_events(&job, cancel).await,
                _ => self.run_triage(&job, cancel).await,
            }
        });
        // A mail that crashes its job counts like an unusable answer. It would
        // come up first again after each restart and hold up all other mail.
        let done = match work.catch_unwind().await {
            Ok(done) => done,
            Err(_) => Err(AppError::InvalidInput),
        };
        let mut report = JobReport {
            message_id: job.message_id,
            ..JobReport::default()
        };
        let result = match done {
            Ok(Done::Yes { annotated }) => {
                self.breaker().failures = 0;
                report.annotated = annotated;
                AiJobResult::Done(None)
            }
            Ok(Done::NoModel) => AiJobResult::Later {
                at: now + PAUSE_MS,
                error: None,
            },
            Err(AppError::PolicyDenied) => {
                AiJobResult::Done(Some("pgp: encrypted, AI not allowed"))
            }
            Err(AppError::Cancelled) => AiJobResult::Later {
                at: now,
                error: None,
            },
            Err(AppError::Unavailable) => AiJobResult::Later {
                at: now + self.record_outage(now),
                error: Some("service unavailable"),
            },
            Err(_) => {
                self.breaker().failures = 0;
                let attempts = job.attempts + 1;
                let retry_at =
                    (attempts < MAX_ATTEMPTS).then(|| now + (RETRY_BASE_MS << attempts.min(10)));
                AiJobResult::Failed {
                    retry_at,
                    error: "unusable answer",
                }
            }
        };
        self.db
            .write_err::<_, DbError>(|tx| finish_ai_job(tx, job.id, result))?;
        let old = job.requested && !self.is_recent(job.message_id, now)?;
        if job.kind == AiJobKind::Triage && report.annotated && !old {
            // The sorting is stored. A failing rule must not repeat it.
            match self.after_triage(job.message_id, cancel).await {
                Ok(moved) => {
                    report.moved = moved;
                    report.announce = !moved;
                }
                Err(error) => eprintln!("ferripost ai: follow-up of a sorted mail: {error}"),
            }
        }
        Ok(Some(report))
    }

    /// A scan reads old mail only for its tasks: rules and the spam filter are
    /// for mail that would have been sorted anyway.
    fn is_recent(&self, message_id: i64, now: i64) -> Result<bool, AppError> {
        self.db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages
                     WHERE id = ?1 AND coalesce(date, internal_date) >= ?2)",
                    [message_id, now - WINDOW_MS],
                    |row| row.get(0),
                )?)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// The wait after an outage; several in a row pause the whole queue.
    fn record_outage(&self, now: i64) -> i64 {
        let mut breaker = self.breaker();
        breaker.failures += 1;
        let wait = (RETRY_BASE_MS << breaker.failures.min(6)).min(TRANSIENT_RETRY_MAX_MS);
        if breaker.failures >= FAILURES_UNTIL_PAUSE {
            breaker.failures = 0;
            breaker.paused_until = now + PAUSE_MS;
        }
        wait
    }

    /// Whether a model is there that can sort mail.
    pub async fn has_model(&self, cancel: &CancellationToken) -> Result<bool, AppError> {
        Ok(self.triage_engine(cancel).await?.is_some())
    }

    async fn triage_engine(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<TriageEngine>, AppError> {
        let resolve =
            || TriageEngine::resolve(&self.registry, self.apple.as_ref(), Lane::Background);
        let mut engine = resolve()?;
        // A server that is not running yet is no reason to fail the job.
        if engine.is_none()
            && choose_missing_local_models(&self.registry, cancel)
                .await
                .unwrap_or(false)
        {
            engine = resolve()?;
        }
        if engine.is_none() {
            engine = self.apple_for_now().await?;
        }
        Ok(engine)
    }

    async fn run_triage(
        &self,
        job: &AiJobRecord,
        cancel: &CancellationToken,
    ) -> Result<Done, AppError> {
        let Some(engine) = self.triage_engine(cancel).await? else {
            return Ok(Done::NoModel);
        };
        Ok(
            match run_triage(&self.db, &engine, job.message_id, cancel).await? {
                TriageOutcome::Done(_) => Done::Yes { annotated: true },
                TriageOutcome::Missing => Done::Yes { annotated: false },
                TriageOutcome::NoModel => Done::NoModel,
            },
        )
    }

    /// Nobody has chosen a model and no local server runs: Apple's model on this
    /// Mac sorts the mail until one does.
    async fn apple_for_now(&self) -> Result<Option<TriageEngine>, AppError> {
        let Some(apple) = &self.apple else {
            return Ok(None);
        };
        let nothing_chosen = matches!(
            resolve_task(&self.registry, AiTask::Triage, Lane::Background)?,
            Err(BlockReason::NoModel)
        );
        let ready =
            nothing_chosen && apple.check_cached(false).await.state == AppleFmState::Available;
        Ok(ready.then(|| TriageEngine::Apple(Arc::clone(apple))))
    }

    async fn run_events(
        &self,
        job: &AiJobRecord,
        cancel: &CancellationToken,
    ) -> Result<Done, AppError> {
        let Ok(text) = resolve_task(&self.registry, AiTask::Triage, Lane::Background)? else {
            return Ok(Done::NoModel);
        };
        let annotated = run_event_extraction(&self.db, &text, job.message_id, cancel).await?;
        Ok(Done::Yes { annotated })
    }

    /// Rules that need the annotation, then the spam filter. Returns whether
    /// the mail was filed as spam.
    async fn after_triage(
        &self,
        message_id: i64,
        cancel: &CancellationToken,
    ) -> Result<bool, AppError> {
        self.apply_rules(message_id, cancel).await?;
        self.db
            .write_err::<_, DbError>(|tx| file_as_spam(tx, message_id))
            .map_err(AppError::from)
    }

    async fn apply_rules(
        &self,
        message_id: i64,
        cancel: &CancellationToken,
    ) -> Result<(), AppError> {
        let message = MessageId::try_from(message_id)?;
        let rules = RulesEngine::new(Arc::clone(&self.db));
        let conditions = rules.ai_condition_questions(message)?;
        let mut scores = HashMap::new();
        if !conditions.is_empty() {
            let questions = conditions
                .iter()
                .map(|(id, condition)| (format!("rule_{id}"), yes_no(condition)))
                .collect();
            let answers = self.ask(message_id, &questions, full_state, cancel).await?;
            for (id, _) in conditions {
                if let Some(Answer::Noul { noul }) = answers
                    .as_ref()
                    .and_then(|(_, answers)| answers.get(&format!("rule_{id}")))
                {
                    scores.insert(id, *noul);
                }
            }
        }
        rules.apply_post_triage(message, &scores).map(|_| ())
    }

    /// Asks the decision model about spam and phishing when it has not judged
    /// this mail yet. Returns whether a verdict was stored.
    pub async fn check_threats(
        &self,
        message_id: i64,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<bool, AppError> {
        let assessment = self
            .db
            .read_err::<_, DbError>(|conn| threat_assessment(conn, message_id))?;
        if !assessment.is_some_and(|found| found.needs_model_check()) {
            return Ok(false);
        }
        let mut answers = BTreeMap::new();
        let mut model = String::new();
        for (name, question) in threat_questions() {
            let one = BTreeMap::from([(name.clone(), question)]);
            let asked = self
                .ask(
                    message_id,
                    &one,
                    |blocks| question_state(&name, blocks),
                    cancel,
                )
                .await?;
            let Some((used, answered)) = asked else {
                return Ok(false);
            };
            model = used;
            answers.extend(answered);
        }
        self.db.write_err::<_, DbError>(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO mail_threat_checks
                   (message_id, model, phishing, spam, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    message_id,
                    model,
                    threat_score(&answers, "phishing"),
                    threat_score(&answers, "spam"),
                    now
                ],
            )?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Model name and answers, or `None` when no decision model may or can
    /// look at this mail.
    async fn ask(
        &self,
        message_id: i64,
        questions: &BTreeMap<String, Question>,
        state: impl Fn(&PromptBlocks) -> String,
        cancel: &CancellationToken,
    ) -> Result<Option<(String, BTreeMap<String, Answer>)>, AppError> {
        let Some(model) = resolve_decision(&self.registry, Lane::Background)? else {
            return Ok(None);
        };
        let (input, policy, enabled) = self.db.read_err::<_, AppError>(|conn| {
            let enabled: Option<bool> = conn
                .query_row(
                    "SELECT a.ai_enabled FROM messages m JOIN accounts a ON a.id = m.account_id
                     WHERE m.id = ?1",
                    [message_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(DbError::from)?;
            Ok((
                load_input(conn, message_id)?,
                pgp_ai_policy(conn),
                enabled.unwrap_or(false),
            ))
        })?;
        let Some(input) = input.filter(|_| enabled) else {
            return Ok(None);
        };
        let context = model.context(input.protection);
        if !is_ai_dispatch_allowed(policy, context.class, context.locality) {
            return Ok(None);
        }
        let state = state(&PromptBlocks::new(&input));
        let result = match model
            .client
            .decide(&state, questions, context, cancel)
            .await
        {
            Ok(result) => result,
            Err(error) if is_decision_config_error(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let name = model.client.model().to_owned();
        log_local_usage(&self.db, &name, result.input_tokens, result.output_tokens)?;
        Ok(Some((name, result.answers)))
    }
    /// Looks for sent mail that still waits for an answer. Returns whether
    /// the list changed.
    pub async fn scan_followups(
        &self,
        now: i64,
        cancel: &CancellationToken,
    ) -> Result<bool, AppError> {
        let decision = resolve_decision(&self.registry, Lane::Background)?;
        let text = resolve_task(&self.registry, AiTask::Triage, Lane::Background)?.ok();
        let models = FollowupModels {
            decision: decision.as_ref(),
            text: text.as_ref(),
        };
        followups::scan(&self.db, models, now, cancel).await
    }
}

enum Done {
    Yes { annotated: bool },
    NoModel,
}

fn yes_no(condition: &str) -> Question {
    Question::Noul {
        instructions: condition.to_owned(),
        criteria: Some(BTreeMap::from([
            ("false".to_owned(), "No, does not apply".to_owned()),
            ("true".to_owned(), "Yes, applies".to_owned()),
        ])),
    }
}

/// Jobs for appointments: only with a calendar, only new mail that was
/// already sorted into a fitting category and carries no invitation.
fn discover_events(tx: &Transaction<'_>, now: i64) -> Result<(), DbError> {
    let calendar: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM cal_accounts)", [], |row| {
        row.get(0)
    })?;
    if !calendar {
        return Ok(());
    }
    let since = repos::get_setting(tx, EVENTS_SINCE_KEY)?
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|since| *since > 0);
    let since = match since {
        Some(since) => since,
        None => {
            repos::set_setting(tx, EVENTS_SINCE_KEY, &now.to_string())?;
            now
        }
    };
    let categories = serde_json::json!(EVENT_CATEGORIES).to_string();
    tx.execute(
        "INSERT OR IGNORE INTO ai_jobs (message_id, kind, status)
         SELECT m.id, 'events', 'pending'
         FROM messages m
         JOIN folders f ON f.id = m.folder_id
         JOIN accounts a ON a.id = m.account_id
         JOIN ai_annotations an ON an.message_id = m.id
         WHERE f.special_use = '\\Inbox'
           AND m.body_state = 'full'
           AND a.ai_enabled = 1
           AND coalesce(m.internal_date, m.date, 0) >= ?1
           AND coalesce(an.user_override_category, an.category)
               IN (SELECT value FROM json_each(?2))
           AND NOT EXISTS (SELECT 1 FROM invitations i WHERE i.message_id = m.id)",
        params![since, categories],
    )?;
    Ok(())
}

/// With the automatic spam filter on, moves inbox mail that the model itself
/// calls spam or phishing. Local rules alone and known senders never move.
fn file_as_spam(tx: &Transaction<'_>, message_id: i64) -> Result<bool, DbError> {
    if repos::get_setting(tx, AUTO_JUNK_KEY)?.as_deref() != Some("1") {
        return Ok(false);
    }
    let eligible: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE m.id = ?1 AND f.special_use = '\\Inbox'
             AND NOT EXISTS (SELECT 1 FROM contact_stats c
                             WHERE c.account_id = m.account_id
                               AND c.addr = lower(m.from_addr) AND c.sent_count > 0))",
        [message_id],
        |row| row.get(0),
    )?;
    if !eligible
        || !threat_assessment(tx, message_id)?.is_some_and(|found| found.confirmed_by_model())
    {
        return Ok(false);
    }
    repos::apply_mail_action(tx, &[message_id], MailAction::Spam)?;
    Ok(true)
}
