//! AI triage: category, priority, summary and tasks for incoming mail.
//!
//! A decision model decides first when one is set up, and the text model only
//! writes what the decision asks for. Without one the text model answers
//! everything in one JSON object. Apple's on-device model first answers one
//! narrow question, because it extracts tasks unreliably otherwise.
//!
//! All ways share the same deterministic rules ([`store`]): rules beat model
//! subtleties. The policy for encrypted mail is enforced before anything is
//! sent.

pub mod decision;
mod engine;
pub(crate) mod input;
mod json;
pub mod models;
mod store;
mod summary;

use ferripost_core::{AiPolicy, parse_ai_policy};
use ferripost_db::repos::settings_ai;
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) use engine::MAX_ANSWER_TOKENS;
pub use engine::{TriageEngine, TriageOutcome, run_triage};
pub use ferripost_core::mail_request::{
    is_forward_without_request, is_forwarded_subject, text_before_forwarded_message,
};
pub use input::{
    OutputLanguage, PromptBlocks, TriageInput, body_block, header_block, load_input, local_stamp,
};
pub use json::{JsonPrompt, complete_json, extract_json_slice, parse_json_loose};
pub use models::ChatComplete;
pub use store::{PROMPT_VERSION, TriageUsage, store_triage};
pub use summary::extractive_summary;

// --- Decision thresholds --------------

pub const HAS_REQUEST_THRESHOLD: f64 = 0.5;
pub const NEEDS_REPLY_THRESHOLD: f64 = 0.6;
pub const ADDRESSED_TO_ME_THRESHOLD: f64 = 0.5;
pub const SUMMARY_MIN_PRIORITY: i64 = 3;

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

// --- Verdict types -----------------------------------------------------------

/// One action item extracted from a mail.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionItem {
    pub title: String,
    /// `YYYY-MM-DD` or None.
    pub due: Option<String>,
}

/// The sanitized triage result of one message.
#[derive(Clone, Debug, PartialEq)]
pub struct TriageVerdict {
    pub category: String,
    /// 1 (ignorable) ..= 5 (urgent).
    pub priority: i64,
    pub summary: String,
    pub action_items: Vec<ActionItem>,
    pub needs_reply: bool,
    pub addressed_to_me: bool,
    pub confidence: f64,
}

/// True for a strict `YYYY-MM-DD` date.
fn is_iso_date(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Longest stored summary and task title.
const MAX_TEXT_CHARS: usize = 200;
/// Most tasks one mail can create.
const MAX_ACTION_ITEMS: usize = 5;

fn capped(text: &str) -> String {
    text.trim().chars().take(MAX_TEXT_CHARS).collect()
}

/// The action items of an answer: objects with a title and optional due date,
/// or plain strings. Unusable entries are dropped.
pub(crate) fn action_items(raw: &serde_json::Value) -> Vec<ActionItem> {
    raw.get("action_items")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let title = capped(item.as_str().or_else(|| item.get("title")?.as_str())?);
            let due = item
                .get("due")
                .and_then(serde_json::Value::as_str)
                .filter(|due| is_iso_date(due))
                .map(str::to_owned);
            (!title.is_empty()).then_some(ActionItem { title, due })
        })
        .take(MAX_ACTION_ITEMS)
        .collect()
}

/// Checks the answer of a text model. The three core fields must be there,
/// otherwise the model gets a second try; the rest has defaults.
pub fn parse_verdict(raw: &serde_json::Value) -> Result<TriageVerdict, &'static str> {
    let text = |key: &str| raw.get(key).and_then(serde_json::Value::as_str);
    if !text("category").is_some_and(|category| CATEGORIES.contains(&category)) {
        return Err("category is missing or unknown");
    }
    if !raw
        .get("priority")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|priority| (1..=5).contains(&priority))
    {
        return Err("priority must be an integer from 1 to 5");
    }
    if text("summary").is_none() {
        return Err("summary is missing");
    }
    Ok(sanitize_verdict(raw))
}

/// Forces an answer into range. Used for Apple's guided generation, which
/// guarantees the structure but not the values.
pub fn sanitize_verdict(raw: &serde_json::Value) -> TriageVerdict {
    let flag = |key: &str| raw.get(key).and_then(serde_json::Value::as_bool);
    let number = |key: &str| raw.get(key).and_then(serde_json::Value::as_f64);
    let text = |key: &str| raw.get(key).and_then(serde_json::Value::as_str);
    TriageVerdict {
        category: text("category")
            .filter(|category| CATEGORIES.contains(category))
            .unwrap_or("other")
            .to_owned(),
        priority: number("priority").unwrap_or(3.0).round().clamp(1.0, 5.0) as i64,
        summary: capped(text("summary").unwrap_or("")),
        action_items: action_items(raw),
        needs_reply: flag("needs_reply").unwrap_or(false),
        addressed_to_me: flag("addressed_to_me").unwrap_or(true),
        confidence: number("confidence").unwrap_or(0.5).clamp(0.0, 1.0),
    }
}

// --- Canonical PGP/S/MIME AI policy adapters (P0-1, P2 #1) ------------------

/// Settings key of the PGP AI policy.
pub const PGP_AI_POLICY_KEY: &str = "pgp.aiPolicy";

/// Reads the PGP AI policy from settings using the canonical
/// [`ferripost_core::parse_ai_policy`] parser (default: `local`).
pub fn pgp_ai_policy(conn: &Connection) -> AiPolicy {
    let raw = settings_ai::get_setting(conn, PGP_AI_POLICY_KEY)
        .ok()
        .flatten();
    parse_ai_policy(raw.as_deref())
}

/// True when the message is PGP/S/MIME-encrypted (`message_security.encrypted`).
pub fn is_encrypted_message(conn: &Connection, message_id: i64) -> bool {
    conn.query_row(
        "SELECT 1 FROM message_security WHERE message_id = ?1 AND encrypted = 1",
        params![message_id],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .unwrap_or(false)
}

#[cfg(test)]
mod tests;
