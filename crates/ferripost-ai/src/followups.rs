//! Follow-up radar: sent mail that still waits for a reply.
//!
//! Each sent mail is checked once. A model filters out mail that expects no
//! reply ("Thanks!"); without a model, or when it fails, the mail is shown.
//! Reminding stays the user's decision.

use std::collections::BTreeMap;

use ferripost_core::mail_request::{is_forward_without_request, text_before_forwarded_message};
use ferripost_core::{AppError, ProtectedMailClass, is_ai_dispatch_allowed};
use ferripost_db::repos::{FollowupState, get_setting, html_to_text, upsert_followup};
use ferripost_db::{DbError, DbHandle, Result as DbResult};
use futures_util::StreamExt;
use rusqlite::{Connection, params};
use tokio_util::sync::CancellationToken;

use crate::budget;
use crate::providers::LlmRequest;
use crate::providers::message_protection_class;
use crate::providers::systemone::{Question, noul_of};
use crate::tasks::{ResolvedDecision, ResolvedTask, log_local_usage};
use crate::triage::{parse_json_loose, pgp_ai_policy};
use crate::untrusted::{
    UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted,
};

const DAY_MS: i64 = 24 * 3600 * 1000;
/// Older mail is no longer worth a reminder.
const MAX_AGE_DAYS: i64 = 21;
const DEFAULT_WAIT_DAYS: i64 = 3;
/// Mails checked in one scan, and how many of them at the same time.
const CHECK_BATCH: i64 = 10;
const CONCURRENT_CHECKS: usize = 3;
const MAX_BODY_CHARS: usize = 2500;
const EXPECTS_REPLY_THRESHOLD: f64 = 0.5;

/// The models a scan may use. Without any, everything is shown.
#[derive(Clone, Copy, Debug, Default)]
pub struct FollowupModels<'a> {
    pub decision: Option<&'a ResolvedDecision>,
    pub text: Option<&'a ResolvedTask>,
}

struct Candidate {
    message_id: i64,
    thread_key: String,
    subject: Option<String>,
    body: String,
    own_emails: Vec<String>,
    to_json: Option<String>,
    protection: ProtectedMailClass,
}

/// Days without a reply before a mail shows up.
pub fn wait_days(conn: &Connection) -> DbResult<i64> {
    Ok(get_setting(conn, "followup.waitDays")?
        .and_then(|days| days.trim().parse().ok())
        .filter(|days| (1..=MAX_AGE_DAYS).contains(days))
        .unwrap_or(DEFAULT_WAIT_DAYS))
}

/// Mail to nobody but the sender: tests and notes to oneself.
fn is_self_mail(to_json: Option<&str>, own_emails: &[String]) -> bool {
    let recipients: Vec<serde_json::Value> = to_json
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    !recipients
        .iter()
        .filter_map(|recipient| recipient.get("address")?.as_str())
        .any(|address| !address.is_empty() && !own_emails.contains(&address.to_lowercase()))
}

/// Sent mail without a foreign reply that was not checked yet, newest first.
fn load_candidates(conn: &Connection, now_ms: i64) -> DbResult<Vec<Candidate>> {
    let mut statement = conn.prepare_cached(
        "SELECT m.id, m.thread_key, m.subject, m.to_json,
                (SELECT json_group_array(email) FROM own_addresses WHERE account_id = a.id),
                b.text_plain, b.html_raw,
                coalesce(sec.encrypted, 0), sec.signature
           FROM messages m
           JOIN folders f ON f.id = m.folder_id
           JOIN accounts a ON a.id = m.account_id
           LEFT JOIN message_bodies b ON b.message_id = m.id
           LEFT JOIN message_security sec ON sec.message_id = m.id
          WHERE f.special_use = '\\Sent'
            AND m.body_state != 'none'
            AND m.date BETWEEN ?1 AND ?2
            AND NOT EXISTS (SELECT 1 FROM followups fu WHERE fu.message_id = m.id)
            AND NOT EXISTS (
              SELECT 1 FROM messages r
               WHERE r.thread_key = m.thread_key AND r.date > m.date
                 AND lower(coalesce(r.from_addr, '')) NOT IN
                     (SELECT email FROM own_addresses WHERE account_id = a.id))
          ORDER BY m.date DESC, m.id DESC LIMIT ?3",
    )?;
    let rows = statement.query_map(
        params![
            now_ms - MAX_AGE_DAYS * DAY_MS,
            now_ms - wait_days(conn)? * DAY_MS,
            CHECK_BATCH
        ],
        |row| {
            let text: Option<String> = row.get(5)?;
            let html: Option<String> = row.get(6)?;
            Ok(Candidate {
                message_id: row.get(0)?,
                thread_key: row.get(1)?,
                subject: row.get(2)?,
                to_json: row.get(3)?,
                own_emails: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default(),
                body: text
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| html_to_text(html.as_deref().unwrap_or(""))),
                protection: message_protection_class(
                    row.get(7)?,
                    row.get::<_, Option<String>>(8)?.as_deref(),
                ),
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Closes waiting entries that somebody answered in the meantime.
fn resolve_answered(conn: &Connection, now_ms: i64) -> DbResult<usize> {
    Ok(conn.execute(
        "UPDATE followups SET state = 'resolved', resolved_at = ?1
          WHERE state = 'waiting' AND EXISTS (
            SELECT 1 FROM messages r
            JOIN messages sent ON sent.id = followups.message_id
            WHERE r.thread_key = followups.thread_key
              AND r.date > sent.date
              AND lower(coalesce(r.from_addr, '')) NOT IN
                  (SELECT email FROM own_addresses WHERE account_id = sent.account_id))",
        params![now_ms],
    )?)
}

/// Whether the mail expects a reply; `None` when no model may see it.
async fn expects_reply(
    db: &DbHandle,
    models: FollowupModels<'_>,
    policy: ferripost_core::AiPolicy,
    candidate: &Candidate,
    cancel: &CancellationToken,
) -> Result<Option<bool>, AppError> {
    let subject = candidate.subject.as_deref();
    if is_self_mail(candidate.to_json.as_deref(), &candidate.own_emails)
        || is_forward_without_request(subject, &candidate.body)
    {
        return Ok(Some(false));
    }
    let text = text_before_forwarded_message(subject, &candidate.body);
    if text.is_empty() {
        return Ok(Some(true));
    }
    let mail = format!(
        "{}\n\n{}",
        wrap_untrusted(
            "HEADER",
            &format!(
                "Subject: {}",
                sanitize_untrusted_line(subject.unwrap_or(""), 300)
            )
        ),
        wrap_untrusted("MAIL", &sanitize_untrusted(&text, MAX_BODY_CHARS))
    );
    let class = candidate.protection;
    let context = match (models.decision, models.text) {
        (Some(decision), _) => decision.context(class),
        (None, Some(text)) => text.context(class),
        (None, None) => return Ok(Some(true)),
    };
    if !is_ai_dispatch_allowed(policy, context.class, context.locality) {
        return Ok(None);
    }
    let answer = match (models.decision, models.text) {
        (Some(decision), _) => {
            let questions = BTreeMap::from([(
                "expects_reply".to_owned(),
                Question::Noul {
                    instructions: "The user SENT this email. Do they realistically expect a reply to it (asked a question, made a request, made an offer)? Pure thank-you notes, confirmations and information do not expect a reply.".to_owned(),
                    criteria: Some(BTreeMap::from([
                        ("false".to_owned(), "No reply expected".to_owned()),
                        ("true".to_owned(), "The user expects a reply".to_owned()),
                    ])),
                },
            )]);
            let state = format!("{UNTRUSTED_SYSTEM_NOTE}\n\n{mail}");
            let result = decision
                .client
                .decide(&state, &questions, context, cancel)
                .await
                .map_err(AppError::from);
            if let Ok(result) = &result {
                log_local_usage(
                    db,
                    decision.client.model(),
                    result.input_tokens,
                    result.output_tokens,
                )?;
            }
            result
                .map(|result| noul_of(&result.answers, "expects_reply") >= EXPECTS_REPLY_THRESHOLD)
        }
        (None, Some(text)) => {
            let mut request = LlmRequest::single(
                &text.model,
                &format!(
                    "The user SENT this email. Judge whether they realistically expect a reply to it (asked a question, made a request, made an offer). Reply ONLY with JSON: {{\"expects_reply\": true|false}}\n\n{UNTRUSTED_SYSTEM_NOTE}"
                ),
                &mail,
            );
            request.json = true;
            request.temperature = Some(0.0);
            request.max_tokens = Some(50);
            let result = text.client.complete(&request, context, cancel).await;
            if let Ok(result) = &result {
                text.log_usage(db, result.usage)?;
            }
            result
                .and_then(|result| parse_json_loose(&result.text))
                .and_then(|answer| {
                    answer
                        .get("expects_reply")
                        .and_then(serde_json::Value::as_bool)
                        .ok_or(AppError::InvalidInput)
                })
        }
        (None, None) => Ok(true),
    };
    match answer {
        Err(AppError::Cancelled) => Err(AppError::Cancelled),
        // Better one reminder too many than a forgotten mail.
        other => Ok(Some(other.unwrap_or(true))),
    }
}

/// One scan: closes answered entries and checks new candidates. Returns
/// whether the list changed.
pub async fn scan(
    db: &DbHandle,
    models: FollowupModels<'_>,
    now_ms: i64,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let answered = db.write_err::<_, DbError>(|tx| resolve_answered(tx, now_ms))? > 0;
    let today = budget::today_key(chrono::Local::now());
    let (candidates, policy, over_budget) = db.read_err::<_, AppError>(|conn| {
        let enabled = get_setting(conn, "followup.enabled")?.as_deref() != Some("0");
        let over_budget = match models.text {
            Some(text) => budget::check_budget(conn, &text.profile, &today).is_err(),
            None => false,
        };
        let candidates = if enabled {
            load_candidates(conn, now_ms)?
        } else {
            Vec::new()
        };
        Ok((candidates, pgp_ai_policy(conn), over_budget))
    })?;
    let models = FollowupModels {
        text: models.text.filter(|_| !over_budget),
        ..models
    };
    let checked: Vec<_> = futures_util::stream::iter(candidates)
        .map(|candidate| async move {
            let expects = expects_reply(db, models, policy, &candidate, cancel).await;
            expects.map(|expects| (candidate, expects))
        })
        .buffer_unordered(CONCURRENT_CHECKS)
        .collect()
        .await;
    let mut found = false;
    for result in checked {
        let (candidate, Some(expects)) = result? else {
            continue;
        };
        let state = if expects {
            FollowupState::Waiting
        } else {
            FollowupState::Dismissed
        };
        db.write_err::<_, DbError>(|tx| {
            upsert_followup(
                tx,
                candidate.message_id,
                &candidate.thread_key,
                state,
                Some(expects),
                Some(now_ms),
            )
        })?;
        found |= expects;
    }
    Ok(answered || found)
}
