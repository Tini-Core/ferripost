//! User mail rules, two-phase execution.
//!
//! - **Ingest phase** (deterministic): sender/subject/list-unsubscribe
//!   criteria run right after body ingest — no AI.
//! - **PostTriage phase**: category/priority criteria (from the triage
//!   annotation) and AI conditions (`aiCondition`, answered by a System One
//!   `noul` question) run after triage. An AI condition matches at
//!   [`RULE_AI_CONDITION_THRESHOLD`] (0.6) P(true).
//! - Actions: `SetCategory`, `CreateTask`, `Flag`, `MarkRead`, `Archive`.
//!
//! Invalid rule JSON never matches. A malformed rule must stay inert.

use ferripost_core::{AppError, MessageId};
use ferripost_db::DbHandle;
use ferripost_db::repos::drafts_outbox::OpKind;
use ferripost_db::repos::rules_followups;
use tokio_util::sync::CancellationToken;

use crate::tasks::ResolvedTask;
use crate::triage::{JsonPrompt, OutputLanguage, complete_json};
use ferripost_db::repos::tasks::NewTask;
use rusqlite::{Connection, params};
use serde::Deserialize;
use std::sync::Arc;

/// P(true) threshold for an AI condition to match.
pub const RULE_AI_CONDITION_THRESHOLD: f64 = 0.6;

/// The seven triage categories (CHECK constraint of `ai_annotations`).
pub const CATEGORIES: [&str; 7] = [
    "personal",
    "work",
    "newsletter",
    "promotions",
    "notifications",
    "transactional",
    "other",
];

/// AI conditions checked for one mail.
pub const MAX_AI_CONDITIONS: usize = 16;

/// Match criteria of a rule (ref: `ruleJsonSchema.match`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleMatch {
    #[serde(default)]
    pub from_contains: Vec<String>,
    #[serde(default)]
    pub from_domain: Vec<String>,
    #[serde(default)]
    pub subject_contains: Vec<String>,
    /// Only with (or without) an unsubscribe header.
    pub list_unsubscribe: Option<bool>,
    #[serde(default)]
    pub category: Vec<String>,
    pub min_priority: Option<i64>,
    pub max_priority: Option<i64>,
    /// Yes/no question in natural language, answered by the decision model.
    pub ai_condition: Option<String>,
}

/// Actions of a rule (ref: `ruleJsonSchema.actions`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleActions {
    #[serde(default)]
    pub archive: bool,
    #[serde(default)]
    pub mark_read: bool,
    #[serde(default)]
    pub flag: bool,
    pub set_category: Option<String>,
    #[serde(default)]
    pub create_task: bool,
}

impl RuleActions {
    fn is_empty(&self) -> bool {
        !self.archive
            && !self.mark_read
            && !self.flag
            && self.set_category.is_none()
            && !self.create_task
    }
}

/// A parsed rule.
#[derive(Clone, Debug, Deserialize)]
pub struct RuleDefinition {
    #[serde(rename = "match")]
    pub match_: RuleMatch,
    pub actions: RuleActions,
}

impl RuleDefinition {
    /// Parses stored `rule_json`. Broken JSON or an empty match/action set is
    /// inert (`None`), never an error.
    pub fn parse(rule_json: &str) -> Option<Self> {
        let parsed: RuleDefinition = serde_json::from_str(rule_json).ok()?;
        let has_match = !parsed.match_.from_contains.is_empty()
            || !parsed.match_.from_domain.is_empty()
            || !parsed.match_.subject_contains.is_empty()
            || parsed.match_.list_unsubscribe.is_some()
            || !parsed.match_.category.is_empty()
            || parsed.match_.min_priority.is_some()
            || parsed.match_.max_priority.is_some()
            || parsed.match_.ai_condition.is_some();
        if !has_match || parsed.actions.is_empty() {
            return None;
        }
        // Category values must satisfy the ai_annotations CHECK constraint.
        if parsed
            .match_
            .category
            .iter()
            .any(|c| !CATEGORIES.contains(&c.as_str()))
            || parsed
                .actions
                .set_category
                .as_deref()
                .is_some_and(|c| !CATEGORIES.contains(&c))
        {
            return None;
        }
        Some(parsed)
    }

    /// True when the rule needs AI input (category/priority/AI condition).
    pub fn needs_ai(&self) -> bool {
        !self.match_.category.is_empty()
            || self.match_.min_priority.is_some()
            || self.match_.max_priority.is_some()
            || self.match_.ai_condition.is_some()
    }

    /// True when the rule has deterministic (ingest-phase) criteria.
    pub fn has_deterministic_criteria(&self) -> bool {
        !self.match_.from_contains.is_empty()
            || !self.match_.from_domain.is_empty()
            || !self.match_.subject_contains.is_empty()
            || self.match_.list_unsubscribe.is_some()
    }
}

/// Deterministic facts of a message for rule matching.
#[derive(Clone, Debug, Default)]
pub struct MessageFacts {
    pub from_addr: Option<String>,
    pub from_name: Option<String>,
    pub subject: Option<String>,
    pub list_unsubscribe: bool,
    /// Triage annotation (post-triage phase only).
    pub category: Option<String>,
    pub priority: Option<i64>,
    /// Mailbox identity for op-queue actions (P0 #06).
    pub account_id: i64,
    pub folder_id: i64,
    pub uid: i64,
}

/// Maps a repo error into the rusqlite error channel of DbHandle closures.
fn sq(error: ferripost_db::DbError) -> rusqlite::Error {
    match error {
        ferripost_db::DbError::Sql(inner) => inner,
        _ => rusqlite::Error::InvalidQuery,
    }
}

/// Loads the deterministic facts of a message.
pub fn load_facts(conn: &Connection, message_id: i64) -> rusqlite::Result<MessageFacts> {
    conn.query_row(
        "SELECT m.from_addr, m.from_name, m.subject, m.list_unsubscribe,
                coalesce(a.user_override_category, a.category) AS category, a.priority,
                m.account_id, m.folder_id, m.uid
           FROM messages m
           LEFT JOIN ai_annotations a ON a.message_id = m.id
          WHERE m.id = ?1",
        params![message_id],
        |r| {
            Ok(MessageFacts {
                from_addr: r.get("from_addr")?,
                from_name: r.get("from_name")?,
                subject: r.get("subject")?,
                list_unsubscribe: r.get::<_, i64>("list_unsubscribe")? != 0,
                category: r.get("category")?,
                priority: r.get("priority")?,
                account_id: r.get("account_id")?,
                folder_id: r.get("folder_id")?,
                uid: r.get("uid")?,
            })
        },
    )
}

/// Which criteria of a rule match the facts. `ai_condition_met` supplies the
/// AI-condition verdict for the post-triage phase (callers pass `false` in
/// the ingest phase, where AI conditions never match).
pub fn matches(rule: &RuleDefinition, facts: &MessageFacts, ai_condition_met: bool) -> bool {
    let m = &rule.match_;
    let from = format!(
        "{} {}",
        facts.from_name.as_deref().unwrap_or(""),
        facts.from_addr.as_deref().unwrap_or("")
    )
    .to_lowercase();
    let subject = facts.subject.as_deref().unwrap_or("").to_lowercase();

    if !m.from_contains.is_empty()
        && !m
            .from_contains
            .iter()
            .any(|needle| from.contains(&needle.to_lowercase()))
    {
        return false;
    }
    if !m.from_domain.is_empty() {
        let domain = facts
            .from_addr
            .as_deref()
            .and_then(|addr| addr.rsplit_once('@'))
            .map(|(_, d)| d.to_lowercase())
            .unwrap_or_default();
        if !m.from_domain.iter().any(|d| {
            domain == d.to_lowercase() || domain.ends_with(&format!(".{}", d.to_lowercase()))
        }) {
            return false;
        }
    }
    if !m.subject_contains.is_empty()
        && !m
            .subject_contains
            .iter()
            .any(|needle| subject.contains(&needle.to_lowercase()))
    {
        return false;
    }
    if m.list_unsubscribe
        .is_some_and(|wanted| wanted != facts.list_unsubscribe)
    {
        return false;
    }
    if !m.category.is_empty()
        && !facts
            .category
            .as_deref()
            .is_some_and(|c| m.category.iter().any(|rc| rc == c))
    {
        return false;
    }
    if let Some(min) = m.min_priority
        && facts.priority.is_none_or(|p| p < min)
    {
        return false;
    }
    if let Some(max) = m.max_priority
        && facts.priority.is_none_or(|p| p > max)
    {
        return false;
    }
    if m.ai_condition.is_some() && !ai_condition_met {
        return false;
    }
    true
}

/// Rule engine over the `rules` table.
pub struct RulesEngine {
    db: Arc<DbHandle>,
}

impl RulesEngine {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self { db }
    }

    /// Ingest phase: applies enabled rules with deterministic criteria.
    /// Actions run in one transaction per message so a failure cannot
    /// half-apply a rule set. Returns the number of rules that matched.
    pub fn apply_ingest_with_actions(&self, message: MessageId) -> Result<usize, AppError> {
        self.db
            .write(|tx| {
                let facts = load_facts(tx, message.0.get())?;
                let rules = rules_followups::list_enabled_rules(tx).map_err(sq)?;
                let mut applied = 0usize;
                for record in &rules {
                    let Some(rule) = RuleDefinition::parse(&record.rule_json) else {
                        continue;
                    };
                    // Ingest phase: deterministic criteria only; rules that
                    // need AI wait for the post-triage phase.
                    if rule.needs_ai() || !rule.has_deterministic_criteria() {
                        continue;
                    }
                    if matches(&rule, &facts, false) {
                        execute_actions(tx, message.0.get(), &facts, record.id, &rule.actions)?;
                        rules_followups::record_rule_hit(tx, record.id).map_err(sq)?;
                        applied += 1;
                        if rule.actions.archive {
                            // The mail leaves the inbox; later rules do not apply.
                            break;
                        }
                    }
                }
                Ok(applied)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Post-triage phase: applies enabled rules whose criteria need AI input.
    /// `noul_scores` maps rule id → P(true) of its AI condition (from a
    /// System One `noul` answer); a condition matches at
    /// [`RULE_AI_CONDITION_THRESHOLD`].
    pub fn apply_post_triage(
        &self,
        message: MessageId,
        noul_scores: &std::collections::HashMap<i64, f64>,
    ) -> Result<usize, AppError> {
        self.db
            .write(|tx| {
                let facts = load_facts(tx, message.0.get())?;
                let rules = rules_followups::list_enabled_rules(tx).map_err(sq)?;
                let mut applied = 0usize;
                for record in &rules {
                    let Some(rule) = RuleDefinition::parse(&record.rule_json) else {
                        continue;
                    };
                    if !rule.needs_ai() {
                        continue; // deterministic rules ran in the ingest phase
                    }
                    let ai_met = rule.match_.ai_condition.as_ref().is_some_and(|_| {
                        noul_scores
                            .get(&record.id)
                            .is_some_and(|p| *p >= RULE_AI_CONDITION_THRESHOLD)
                    });
                    // Rules with an AI condition but no score never match.
                    if rule.match_.ai_condition.is_some() && !noul_scores.contains_key(&record.id) {
                        continue;
                    }
                    if matches(&rule, &facts, ai_met) {
                        execute_actions(tx, message.0.get(), &facts, record.id, &rule.actions)?;
                        rules_followups::record_rule_hit(tx, record.id).map_err(sq)?;
                        applied += 1;
                        if rule.actions.archive {
                            // The mail leaves the inbox; later rules do not apply.
                            break;
                        }
                    }
                }
                Ok(applied)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Build at most [`MAX_AI_CONDITIONS`] questions, one for each enabled AI rule whose deterministic
    /// criteria match.
    pub fn ai_condition_questions(
        &self,
        message: MessageId,
    ) -> Result<Vec<(i64, String)>, AppError> {
        self.db
            .read(|conn| {
                let facts = load_facts(conn, message.0.get())?;
                let rules = rules_followups::list_enabled_rules(conn).map_err(sq)?;
                let mut questions = Vec::new();
                for record in rules {
                    let Some(rule) = RuleDefinition::parse(&record.rule_json) else {
                        continue;
                    };
                    let Some(condition) = rule.match_.ai_condition.clone() else {
                        continue;
                    };
                    // Prefilter: only ask when the other criteria match
                    // (AI condition skipped for the prefilter check).
                    let mut prefilter = rule.clone();
                    prefilter.match_.ai_condition = None;
                    if !matches(&prefilter, &facts, false) {
                        continue;
                    }
                    questions.push((record.id, condition));
                    if questions.len() >= MAX_AI_CONDITIONS {
                        break;
                    }
                }
                Ok(questions)
            })
            .map_err(|_| AppError::Unavailable)
    }
}

impl crate::RulesService for RulesEngine {
    /// The trait entry point runs the ingest phase with actions.
    fn apply(&self, message: MessageId) -> ferripost_core::ServiceFuture<'_, ()> {
        Box::pin(async move {
            self.apply_ingest_with_actions(message)?;
            Ok(())
        })
    }
}

/// A drafted mail rule returned by [`draft_rule`] before the user activates it.
#[derive(Clone, Debug)]
pub struct DraftedRule {
    pub name: String,
    pub description: String,
    pub definition: RuleDefinition,
    pub rule_json: String,
}

fn draft_prompt(language: OutputLanguage, ai_conditions: bool) -> String {
    let language = language.name();
    let mut prompt = format!(
        r#"You translate a natural-language email rule into a deterministic JSON rule.
Reply ONLY with JSON, exactly in this form (only include the fields you need):
{{
  "name": "short rule name in {language}",
  "description": "one sentence in {language} describing what the rule does",
  "rule": {{
    "match": {{
      "fromContains": ["substring of the sender address/name (lowercase)"],
      "fromDomain": ["example.com"],
      "subjectContains": ["substring of the subject (lowercase)"],
      "listUnsubscribe": true,
      "category": ["newsletter"],
      "minPriority": 1, "maxPriority": 5
    }},
    "actions": {{ "archive": true, "markRead": true, "flag": true, "setCategory": "newsletter", "createTask": true }}
  }}
}}
Allowed categories: {categories}.
Use category/priority ONLY if the rule really refers to the AI classification —
sender/subject rules are more robust. Do not invent criteria the user did not mention."#,
        categories = CATEGORIES.join(", ")
    );
    if ai_conditions {
        prompt.push_str(
            r#"
Additional optional match field "aiCondition": a yes/no question (max. 200 characters) about the
content of the email, in the language the user wrote the rule in, e.g. "Is this an invoice?". ONLY
use it if the user names a content criterion that cannot be derived from sender, subject or category."#,
        );
    }
    prompt
}

fn parse_draft(value: &serde_json::Value) -> Result<DraftedRule, &'static str> {
    let text = |key: &str, max: usize| -> String {
        let text = value[key].as_str().unwrap_or_default().trim();
        text.chars().take(max).collect()
    };
    let rule_json = serde_json::to_string_pretty(&value["rule"]).map_err(|_| "no rule")?;
    let definition =
        RuleDefinition::parse(&rule_json).ok_or("rule needs valid match and actions fields")?;
    let name = text("name", 80);
    if name.is_empty() {
        return Err("name missing");
    }
    Ok(DraftedRule {
        name,
        description: text("description", 300),
        definition,
        rule_json,
    })
}

/// Turns a plain-language instruction into a rule for review. `ai_conditions`
/// says whether a decision model exists that could answer questions about the
/// content.
pub async fn draft_rule(
    db: &DbHandle,
    text: &ResolvedTask,
    instruction: &str,
    ai_conditions: bool,
    cancel: &CancellationToken,
) -> Result<DraftedRule, AppError> {
    let instruction: String = instruction.trim().chars().take(1500).collect();
    if instruction.is_empty() {
        return Err(AppError::InvalidInput);
    }
    let language = db.read_err::<_, AppError>(|conn| {
        let today = crate::budget::today_key(chrono::Local::now());
        crate::budget::check_budget(conn, &text.profile, &today)?;
        Ok(OutputLanguage::from_settings(conn)?)
    })?;
    let prompt = JsonPrompt {
        system: &draft_prompt(language, ai_conditions),
        user: &instruction,
        class: ferripost_core::ProtectedMailClass::Plain,
        max_tokens: 500,
    };
    complete_json(db, text, prompt, parse_draft, cancel)
        .await
        .map(|(rule, _)| rule)
}

/// Executes a rule's actions on one message (inside the caller's transaction).
///
/// P0 #06: mailbox-identity-changing actions (archive, flag, mark_read) are
/// enqueued as real `op_queue` operations in the SAME transaction — the
/// local `messages` row is NEVER mutated to fabricate a destination
/// `(folder_id, uid)` pair. Destination identity is mapped only from server
/// acknowledgement or reconciliation by the op executor. Local-only actions
/// (set_category, create_task) stay as direct DB writes.
fn execute_actions(
    tx: &rusqlite::Transaction<'_>,
    message_id: i64,
    facts: &MessageFacts,
    rule_id: i64,
    actions: &RuleActions,
) -> rusqlite::Result<()> {
    if let Some(category) = &actions.set_category {
        // Upsert the annotation category; a rule is a user decision, so it
        // writes `user_override_category` when an annotation exists and a
        // fresh annotation otherwise.
        let changed = tx.execute(
            "UPDATE ai_annotations SET user_override_category = ?1 WHERE message_id = ?2",
            params![category, message_id],
        )?;
        if changed == 0 {
            tx.execute(
                "INSERT INTO ai_annotations
                   (message_id, category, priority, prompt_version, created_at, user_override_category)
                 VALUES (?1, ?2, 3, 0, ?3, ?2)
                 ON CONFLICT(message_id) DO UPDATE SET user_override_category = excluded.user_override_category",
                params![message_id, category, now_millis()],
            )?;
        }
    }
    if actions.create_task {
        let title = facts
            .subject
            .as_deref()
            .filter(|subject| !subject.trim().is_empty())
            .unwrap_or("(ohne Betreff)");
        let task = NewTask {
            source_kind: "mail".to_owned(),
            source_id: Some(message_id),
            account_id: Some(facts.account_id),
            title: format!("Regel: {}", title.chars().take(160).collect::<String>()),
            notes: Some(format!("Automatisch durch Regel #{rule_id}")),
            due_date: None,
            created_at: now_millis(),
        };
        ferripost_db::repos::tasks::insert_task(tx, &task).map_err(|e| match e {
            ferripost_db::DbError::Sql(inner) => inner,
            _ => rusqlite::Error::InvalidQuery,
        })?;
    }
    // Mailbox-identity actions go through the op queue (P0 #06): the server
    // owns destination identity, never a fabricated local (folder_id, uid).
    if actions.flag || actions.mark_read {
        let mut add: Vec<&str> = Vec::new();
        if actions.flag {
            add.push("\\Flagged");
        }
        if actions.mark_read {
            add.push("\\Seen");
        }
        let payload = serde_json::json!({
            "folderId": facts.folder_id,
            "uids": [facts.uid],
            "add": add,
            "remove": [],
        });
        enqueue_op_tx(tx, facts.account_id, OpKind::SetFlags, &payload)?;
    }
    if actions.archive {
        // Enqueue a real IMAP move to the account's archive folder. The
        // source (folder_id, uid) is the CURRENT mailbox identity; the
        // destination is resolved by the op executor from the server.
        let payload = serde_json::json!({
            "folderId": facts.folder_id,
            "uids": [facts.uid],
            "targetSpecialUse": "\\Archive",
        });
        enqueue_op_tx(tx, facts.account_id, OpKind::Move, &payload)?;
    }
    Ok(())
}

/// Enqueues an op inside an existing transaction (P0 #06). Wraps
/// `drafts_outbox::enqueue_op` so the op lands in the same transaction as
/// the rule hit record — a failure rolls back both.
fn enqueue_op_tx(
    tx: &rusqlite::Transaction<'_>,
    account_id: i64,
    kind: OpKind,
    payload: &serde_json::Value,
) -> rusqlite::Result<()> {
    let payload_json = serde_json::to_string(payload)
        .map_err(|_| rusqlite::Error::InvalidParameterName("payload".to_owned()))?;
    ferripost_db::repos::drafts_outbox::enqueue_op(tx, account_id, kind, &payload_json).map_err(
        |e| match e {
            ferripost_db::DbError::Sql(inner) => inner,
            _ => rusqlite::Error::InvalidQuery,
        },
    )?;
    Ok(())
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
