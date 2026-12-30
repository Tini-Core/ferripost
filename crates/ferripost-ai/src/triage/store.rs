//! Deterministic rules after the model and storage of the result.

use ferripost_core::mail_request::{
    AddresseeContext, AddresseeVerdict, is_security_notification, task_addressee_verdict,
};
use ferripost_db::Result;
use ferripost_db::repos::{
    AiAnnotationInput, AiDecisionInput, NewTask, get_setting, insert_task, save_ai_annotation,
    save_ai_decision,
};
use rusqlite::Transaction;

use super::decision::TriageDecision;
use super::{ActionItem, TriageInput, TriageVerdict};
use crate::providers::LlmUsage;

/// Bumping it gives failed jobs a new chance and sorts the last 30 days again.
pub const PROMPT_VERSION: i64 = 7;

/// Which model produced the verdict and what it cost.
#[derive(Clone, Debug, Default)]
pub struct TriageUsage {
    pub model: String,
    pub usage: LlmUsage,
}

/// Applies the rules every model shares: known contacts are a bit more
/// important, bulk mail a bit less, and mail that asks for nothing has neither
/// tasks nor an expected reply.
fn apply_rules(input: &TriageInput, verdict: &TriageVerdict) -> TriageVerdict {
    let mut verdict = verdict.clone();
    if input.sent_count > 0 {
        verdict.priority = (verdict.priority + 1).min(5);
    }
    if input.list_unsubscribe {
        verdict.priority = (verdict.priority - 1).max(1);
    }
    if input.asks_for_nothing() {
        verdict.action_items.clear();
        verdict.needs_reply = false;
    }
    verdict
}

/// Stores annotation, decision and tasks together. Returns what was stored.
pub fn store_triage(
    tx: &Transaction<'_>,
    input: &TriageInput,
    verdict: &TriageVerdict,
    decision: Option<(&str, &TriageDecision)>,
    usage: &TriageUsage,
    now_ms: i64,
) -> Result<TriageVerdict> {
    let verdict = apply_rules(input, verdict);
    let items: Vec<_> = verdict
        .action_items
        .iter()
        .map(|item| serde_json::json!({ "title": item.title, "due": item.due }))
        .collect();
    save_ai_annotation(
        tx,
        &AiAnnotationInput {
            message_id: input.message_id,
            category: verdict.category.clone(),
            priority: verdict.priority,
            summary: Some(verdict.summary.clone()),
            action_items_json: Some(serde_json::to_string(&items)?),
            needs_reply: verdict.needs_reply,
            confidence: Some(verdict.confidence),
            model: Some(usage.model.clone()),
            prompt_version: PROMPT_VERSION,
            input_tokens: Some(usage.usage.input_tokens as i64),
            output_tokens: Some(usage.usage.output_tokens as i64),
            cost_usd: Some(usage.usage.cost_usd),
            addressed_to_me: verdict.addressed_to_me,
            created_at: now_ms,
        },
    )?;
    if let Some((model, decision)) = decision {
        save_ai_decision(
            tx,
            &AiDecisionInput {
                message_id: input.message_id,
                model: model.to_owned(),
                category: Some(decision.category.clone()),
                category_confidence: Some(decision.confidence),
                priority_score: Some(decision.priority_score),
                needs_reply: Some(decision.needs_reply),
                addressed_to_me: Some(decision.addressed_to_me),
                has_request: Some(decision.has_request),
                proposes_meeting: Some(decision.proposes_meeting),
                phishing: Some(decision.phishing),
                phishing_signals_json: Some(serde_json::to_string(&input.signals.codes())?),
                spam: Some(decision.spam),
                created_at: now_ms,
            },
        )?;
    }
    create_tasks(tx, input, &verdict, now_ms)?;
    Ok(verdict)
}

/// Creates the tasks of a mail that is really meant for the account owner.
fn create_tasks(
    tx: &Transaction<'_>,
    input: &TriageInput,
    verdict: &TriageVerdict,
    now_ms: i64,
) -> Result<()> {
    let enabled = |key: &str| {
        Ok::<_, ferripost_db::DbError>(get_setting(tx, key)?.is_none_or(|value| value == "1"))
    };
    let categories = get_setting(tx, "tasks.categories")?;
    let wanted = categories
        .as_deref()
        .unwrap_or("personal,work,transactional")
        .split(',')
        .any(|category| category.trim() == verdict.category);
    let subject = input.subject.as_deref();
    if input.historical
        || input.asks_for_nothing()
        || !wanted
        || is_security_notification(subject)
        || !enabled("tasks.autoCreate")?
    {
        return Ok(());
    }
    let addressee = task_addressee_verdict(&AddresseeContext {
        account_email: Some(&input.account_email),
        own_addresses: &input.own_addresses,
        display_name: input.display_name.as_deref(),
        account_name: input.account_name.as_deref(),
        to_json: input.to_json.as_deref(),
        cc_json: input.cc_json.as_deref(),
        body: &input.own_text(),
        addressed_to_me: verdict.addressed_to_me,
    });
    if addressee != AddresseeVerdict::Create {
        return Ok(());
    }
    let task = |item: &ActionItem, notes: Option<String>| NewTask {
        source_kind: "mail".to_owned(),
        source_id: Some(input.message_id),
        account_id: Some(input.account_id),
        title: item.title.clone(),
        notes,
        due_date: item.due.clone(),
        created_at: now_ms,
    };
    for item in &verdict.action_items {
        insert_task(
            tx,
            &task(item, subject.map(|subject| format!("Aus: {subject}"))),
        )?;
    }
    if verdict.needs_reply && enabled("tasks.replyTasks")? {
        let subject: String = subject
            .unwrap_or("(ohne Betreff)")
            .chars()
            .take(160)
            .collect();
        let reply = ActionItem {
            title: format!("Antworten: {subject}"),
            due: None,
        };
        insert_task(tx, &task(&reply, None))?;
    }
    Ok(())
}
