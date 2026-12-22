//! AI mail drafts.
//!
//! Streaming replies, follow-ups and new drafts support cancellation, subject
//! parsing, signature removal and German formality detection. Wrap all sent
//! examples with [`crate::untrusted::wrap_untrusted`]. Free-time suggestions
//! expose only start and end times.

use ferripost_core::{
    AiPolicy, AiPolicyGate, AppError, DispatchContext, DraftId, ProtectedMailClass, ServiceFuture,
    TargetLocality, ThreadKey, is_ai_dispatch_allowed,
};
use ferripost_db::DbHandle;
use ferripost_db::repos::drafts_outbox;
use rusqlite::{OptionalExtension, params};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::events::FreeBusySlot;
use crate::providers::{LlmRequest, message_protection_class};
use crate::tasks::ResolvedTask;
use crate::triage::models::ChatComplete;
use crate::triage::pgp_ai_policy;
use crate::untrusted::{
    UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted,
};

/// One message of a thread for the draft context.
#[derive(Clone, Debug)]
pub struct ThreadMessage {
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    /// Milliseconds timestamp.
    pub date: Option<i64>,
    pub body: String,
    /// True when the account owner wrote this message.
    pub own: bool,
    /// Protection class of this message (loaded from `message_security`).
    pub protection: ProtectedMailClass,
}

/// Input for a reply draft.
#[derive(Clone, Debug)]
pub struct DraftInput {
    pub thread: Vec<ThreadMessage>,
    /// Earlier SENT mails of the user as style examples (untrusted!).
    pub sent_examples: Vec<String>,
    /// Most restrictive protection class among `sent_examples`.
    pub sent_examples_class: ProtectedMailClass,
    pub instructions: String,
    /// Optional free-time slots (start/end only).
    pub free_slots: Vec<FreeBusySlot>,
    pub account_name: Option<String>,
    /// A separate signature is configured: the model writes no sign-off.
    pub signature_configured: bool,
}

impl Default for DraftInput {
    fn default() -> Self {
        Self {
            thread: Vec::new(),
            sent_examples: Vec::new(),
            sent_examples_class: ProtectedMailClass::Plain,
            instructions: String::new(),
            free_slots: Vec::new(),
            account_name: None,
            signature_configured: false,
        }
    }
}

impl DraftInput {
    /// Most restrictive protection class across the thread and style examples.
    pub fn protection_class(&self) -> ProtectedMailClass {
        let mut classes: Vec<ProtectedMailClass> =
            self.thread.iter().map(|m| m.protection).collect();
        if !self.sent_examples.is_empty() {
            classes.push(self.sent_examples_class);
        }
        if classes.is_empty() {
            ProtectedMailClass::Plain
        } else {
            ProtectedMailClass::most_restrictive_of(&classes)
        }
    }
}

/// The parsed draft header.
#[derive(Clone, Debug, PartialEq)]
pub struct DraftHeader {
    pub subject: Option<String>,
    pub body: String,
}

/// Parses the draft protocol: an optional `SUBJECT:` first line and an
/// optional `---` separator line before the body.
pub fn parse_draft_header(text: &str) -> DraftHeader {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return DraftHeader {
            subject: None,
            body: String::new(),
        };
    };
    let mut subject = None;
    let mut rest: Vec<&str> = Vec::new();
    if let Some(raw) = first.strip_prefix("SUBJECT:") {
        let value = raw.trim();
        if !value.is_empty() {
            subject = Some(value.chars().take(300).collect());
        }
        // Optional --- separator line.
        let remaining: Vec<&str> = lines.collect();
        if remaining.first().map(|l| l.trim()) == Some("---") {
            rest.extend(remaining.iter().skip(1).copied());
        } else {
            rest.extend(remaining);
        }
    } else {
        rest.push(first);
        rest.extend(lines);
    }
    // A leading --- separator without a SUBJECT line is also accepted.
    if subject.is_none() && rest.first().map(|l| l.trim()) == Some("---") {
        rest.remove(0);
    }
    DraftHeader {
        subject,
        body: rest.join("\n").trim().to_owned(),
    }
}

/// Lines that look like a signature closing.
fn is_closing_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    let closings = [
        "mit freundlichen grüßen",
        "viele grüße",
        "liebe grüße",
        "best regards",
        "kind regards",
        "many thanks",
        "danke und gruß",
        "herzliche grüße",
        "beste grüße",
    ];
    closings.iter().any(|c| lower.contains(c))
}

/// Lines that look like signature contact data.
fn is_contact_line(line: &str) -> bool {
    line.contains('@')
        || line.contains("http")
        || line.contains("Tel")
        || line.contains("Telefon")
        || line.contains("Mobil")
        || line.contains("Fax")
        || line.contains("www.")
        || line.contains("+49")
        || line.contains("+43")
        || line.contains("+41")
}

/// Strips a signature tail from generated draft text. The tail is searched
/// in a rolling window of the last [`SIGNATURE_WINDOW`] lines:
/// 1. a `--` separator line inside the window starts the tail,
/// 2. the last closing line (="Mit freundlichen Grüßen" etc.) starts the
///    tail when every line after it is signature-ish (empty, contact data,
///    or a short line without terminal punctuation) and at least one such
///    line follows,
/// 3. otherwise a trailing run of >= 2 contact lines starts the tail.
pub const SIGNATURE_WINDOW: usize = 13;

pub fn strip_signature_tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 1 {
        return text.to_owned();
    }
    let window_start = lines.len().saturating_sub(SIGNATURE_WINDOW);

    // 1. "--" separator inside the window.
    for i in window_start..lines.len() {
        if lines[i].trim() == "--" {
            return lines[..i].join("\n").trim_end().to_owned();
        }
    }

    // Signature-ish trailing line: empty, contact data, or a short line
    // without terminal punctuation (names, organisations).
    let signature_ish = |line: &str| {
        let trimmed = line.trim();
        trimmed.is_empty()
            || is_contact_line(trimmed)
            || (trimmed.chars().count() < 60 && !trimmed.ends_with(['.', '!', '?']))
    };

    // 2. Last closing line with only signature-ish lines after it.
    let mut closing_idx = None;
    for i in (window_start..lines.len()).rev() {
        if is_closing_line(lines[i].trim()) {
            closing_idx = Some(i);
            break;
        }
    }
    if let Some(i) = closing_idx {
        let after = &lines[i + 1..];
        let meaningful_after = after.iter().filter(|l| !l.trim().is_empty()).count();
        if meaningful_after >= 1 && after.iter().all(|l| signature_ish(l)) {
            return lines[..i].join("\n").trim_end().to_owned();
        }
    }

    // 3. Trailing run of >= 2 contact lines.
    let mut run_start = lines.len();
    while run_start > window_start {
        let line = lines[run_start - 1].trim();
        if line.is_empty() {
            run_start -= 1;
            continue;
        }
        if is_contact_line(line) {
            run_start -= 1;
            continue;
        }
        break;
    }
    let run_len = lines.len() - run_start;
    let meaningful = lines[run_start..]
        .iter()
        .filter(|l| !l.trim().is_empty())
        .count();
    if run_len > 0 && meaningful >= 2 {
        return lines[..run_start].join("\n").trim_end().to_owned();
    }
    text.to_owned()
}

/// German address formality.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Formality {
    Du,
    Sie,
    Unknown,
}

/// Detects the du/Sie formality from the user's earlier Sent mails: du-words
/// vs (capitalized) Sie-words; the majority wins.
pub fn detect_formality(sent_examples: &[String]) -> Formality {
    let du_words =
        regex::Regex::new(r"(?i)\b(du|dein\w*|dich|dir|deine\w*|euch|euer\w*)\b").expect("regex");
    // Sie-words are capitalized in German; match case-sensitively.
    let sie_words =
        regex::Regex::new(r"\b(Sie|Ihnen|Ihre\w*|Ihrer\w*|Ihren\w*|Ihrem\w*)\b").expect("regex");
    let mut du = 0usize;
    let mut sie = 0usize;
    for example in sent_examples {
        du += du_words.find_iter(example).count();
        sie += sie_words.find_iter(example).count();
    }
    if du == 0 && sie == 0 {
        Formality::Unknown
    } else if du > sie {
        Formality::Du
    } else if sie > du {
        Formality::Sie
    } else {
        Formality::Unknown
    }
}

impl Formality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Du => "du",
            Self::Sie => "Sie",
            Self::Unknown => "unknown",
        }
    }
}

/// The draft engine: builds prompts and streams completions.
pub struct DraftEngine {
    chat: Arc<dyn ChatComplete>,
    model: String,
    ai_policy: AiPolicyGate,
    target_locality: TargetLocality,
}

impl DraftEngine {
    pub fn new(chat: Arc<dyn ChatComplete>, model: &str) -> Self {
        Self {
            chat,
            model: model.to_owned(),
            ai_policy: AiPolicyGate::new(AiPolicy::Local),
            target_locality: TargetLocality::Remote,
        }
    }

    /// The engine for the writing model from the settings.
    pub fn for_task(task: &ResolvedTask, policy: AiPolicyGate) -> Self {
        Self::new(Arc::clone(&task.client), &task.model)
            .with_ai_policy(policy)
            .with_target_locality(task.context(ProtectedMailClass::Plain).locality)
    }

    pub fn with_ai_policy(mut self, gate: AiPolicyGate) -> Self {
        self.ai_policy = gate;
        self
    }

    pub fn with_target_locality(mut self, locality: TargetLocality) -> Self {
        self.target_locality = locality;
        self
    }

    fn dispatch_context(&self, class: ProtectedMailClass) -> Result<DispatchContext, AppError> {
        let ctx = DispatchContext::new(class, self.target_locality);
        if !is_ai_dispatch_allowed(self.ai_policy.current(), ctx.class, ctx.locality) {
            return Err(AppError::PolicyDenied);
        }
        Ok(ctx)
    }

    /// Builds the reply prompt. EVERY Sent example is wrapped individually.
    pub fn reply_prompt(&self, input: &DraftInput) -> String {
        let mut prompt = String::new();
        prompt.push_str(UNTRUSTED_SYSTEM_NOTE);
        prompt.push_str(
            "\n\nWrite a reply to the wrapped thread in the language of the last foreign message. ",
        );
        if input.signature_configured {
            prompt.push_str("A separate signature is configured: end right after the last sentence of content; write NO sign-off, NO name, NO signature. ");
        }
        let formality = detect_formality(&input.sent_examples);
        prompt.push_str(&format!("\nFormality: {}", formality.as_str()));
        if let Some(name) = &input.account_name {
            prompt.push_str(&format!(
                "\nAccount owner: {}",
                sanitize_untrusted_line(name, 120)
            ));
        }
        if !input.instructions.trim().is_empty() {
            prompt.push_str(&format!(
                "\nInstructions: {}",
                sanitize_untrusted_line(&input.instructions, 500)
            ));
        }
        if !input.free_slots.is_empty() {
            prompt.push_str(&crate::events::free_busy_block(&input.free_slots));
        }
        // The thread is wrapped as ONE untrusted block.
        prompt.push_str("\n\nThread:\n");
        prompt.push_str(&wrap_untrusted("THREAD", &prompt_thread_body(input)));
        if !input.sent_examples.is_empty() {
            prompt.push_str("\n\nStyle examples from the user (earlier sent emails):\n");
            for (i, example) in input.sent_examples.iter().enumerate() {
                // SEC: every example is wrapped — no unescaped Sent content.
                prompt.push_str(&format!(
                    "Example {}:\n{}\n\n",
                    i + 1,
                    wrap_untrusted("MAIL", &sanitize_untrusted(example, 1500))
                ));
            }
        }
        prompt.push_str("\nReply with the draft only. Start with 'SUBJECT: <subject>' then '---' then the body.");
        prompt
    }

    /// Streams a reply draft; `on_delta` receives text as it arrives.
    /// Mid-stream cancellation aborts immediately.
    pub async fn draft_reply(
        &self,
        input: &DraftInput,
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<String, AppError> {
        let ctx = self.dispatch_context(input.protection_class())?;
        let prompt = self.reply_prompt(input);
        let req = LlmRequest::single(&self.model, "You are Ferripost's draft assistant.", &prompt);
        let result = self.chat.stream(&req, ctx, on_delta, cancel).await?;
        let header = parse_draft_header(&result.text);
        let body = strip_signature_tail(&header.body);
        Ok(match header.subject {
            Some(subject) => format!("SUBJECT: {subject}\n---\n{body}"),
            None => body,
        })
    }

    /// Streams a nudge draft (a polite follow-up to the user's own sent mail).
    pub async fn draft_nudge(
        &self,
        input: &DraftInput,
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<String, AppError> {
        let ctx = self.dispatch_context(input.protection_class())?;
        let mut nudge = input.clone();
        nudge.instructions = format!(
            "Polite follow-up, no pressure, 2-4 sentences, the language of the original mail. {}",
            input.instructions
        );
        let prompt = self.reply_prompt(&nudge);
        let req = LlmRequest::single(&self.model, "You are Ferripost's draft assistant.", &prompt);
        let result = self.chat.stream(&req, ctx, on_delta, cancel).await?;
        Ok(strip_signature_tail(&parse_draft_header(&result.text).body))
    }

    /// Streams a new-mail draft (no thread).
    pub async fn draft_new(
        &self,
        instructions: &str,
        sent_examples: &[String],
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &CancellationToken,
    ) -> Result<String, AppError> {
        let input = DraftInput {
            instructions: instructions.to_owned(),
            sent_examples: sent_examples.to_vec(),
            ..DraftInput::default()
        };
        let ctx = self.dispatch_context(input.protection_class())?;
        let prompt = self.reply_prompt(&input);
        let req = LlmRequest::single(&self.model, "You are Ferripost's draft assistant.", &prompt);
        let result = self.chat.stream(&req, ctx, on_delta, cancel).await?;
        let header = parse_draft_header(&result.text);
        let body = strip_signature_tail(&header.body);
        Ok(match header.subject {
            Some(subject) => format!("SUBJECT: {subject}\n---\n{body}"),
            None => body,
        })
    }
}

/// The thread body alone (for the wrapped block).
fn prompt_thread_body(input: &DraftInput) -> String {
    input
        .thread
        .iter()
        .map(|m| {
            format!(
                "--- {} ---\n{}",
                sanitize_untrusted_line(
                    m.from_name
                        .as_deref()
                        .or(m.from_addr.as_deref())
                        .unwrap_or("?"),
                    120
                ),
                sanitize_untrusted(&m.body, 1500)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Draft service: generates a reply draft for a thread and stores it.
pub struct DraftServiceImpl {
    db: Arc<DbHandle>,
    engine: Arc<DraftEngine>,
}

impl DraftServiceImpl {
    pub fn new(db: Arc<DbHandle>, engine: Arc<DraftEngine>) -> Self {
        Self { db, engine }
    }

    /// Loads the thread messages of a thread key.
    fn load_thread(&self, thread_key: &str) -> Result<Vec<ThreadMessage>, AppError> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT m.from_name, m.from_addr, m.date,
                            coalesce(b.text_plain, '') AS body,
                            lower(coalesce(m.from_addr, '')) = lower(a.email) AS own,
                            coalesce(sec.encrypted, 0) AS encrypted,
                            sec.signature AS signature
                       FROM messages m
                       JOIN accounts a ON a.id = m.account_id
                       LEFT JOIN message_bodies b ON b.message_id = m.id
                       LEFT JOIN message_security sec ON sec.message_id = m.id
                      WHERE m.thread_key = ?1
                      ORDER BY m.date",
                )?;
                let rows = stmt.query_map(params![thread_key], |r| {
                    let encrypted = r.get::<_, i64>("encrypted")? != 0;
                    let signature: Option<String> = r.get("signature")?;
                    Ok(ThreadMessage {
                        from_name: r.get("from_name")?,
                        from_addr: r.get("from_addr")?,
                        date: r.get("date")?,
                        body: r.get("body")?,
                        own: r.get::<_, i64>("own")? != 0,
                        protection: message_protection_class(encrypted, signature.as_deref()),
                    })
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Reads the current draft revision (updated_at) for a thread, if any.
    /// P0 #10: used to detect user edits during generation.
    fn draft_revision(&self, thread_key: &str) -> Result<Option<i64>, AppError> {
        self.db
            .read(|conn| {
                conn.query_row(
                    "SELECT updated_at FROM drafts WHERE thread_key = ?1",
                    params![thread_key],
                    |r| r.get(0),
                )
                .optional()
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Generates and stores a reply draft for the thread.
    ///
    /// P0 #10: the starting draft revision is read BEFORE generation and
    /// re-checked at commit. A newer user edit made while generation ran is
    /// NEVER overwritten — the commit is skipped and the existing draft is
    /// returned. An empty or incomplete stream is never persisted.
    pub async fn draft_reply_for_thread(
        &self,
        thread: &ThreadKey,
        instructions: &str,
        cancel: &CancellationToken,
    ) -> Result<DraftId, AppError> {
        let messages = self.load_thread(&thread.0)?;
        if messages.is_empty() {
            return Err(AppError::InvalidInput);
        }
        // P0-1: enforce live DB AI policy before invoking the engine.
        let input = DraftInput {
            thread: messages,
            instructions: instructions.to_owned(),
            ..DraftInput::default()
        };
        let policy = self
            .db
            .read(|conn| Ok(pgp_ai_policy(conn)))
            .map_err(|_| AppError::Unavailable)?;
        if !is_ai_dispatch_allowed(
            policy,
            input.protection_class(),
            self.engine.target_locality,
        ) {
            return Err(AppError::PolicyDenied);
        }
        // P0 #10: capture the starting draft revision before generation.
        let start_revision = self.draft_revision(&thread.0)?;
        let mut collected = String::new();
        let text = self
            .engine
            .draft_reply(&input, &mut |delta| collected.push_str(delta), cancel)
            .await?;
        let header = parse_draft_header(&text);
        // P0 #10: never persist an empty stream result.
        if header.body.trim().is_empty() {
            return Err(AppError::Unavailable);
        }
        self.db
            .write(|tx| {
                // P0 #10: re-check the revision inside the write transaction.
                // If the user edited the draft while generation ran, skip the
                // commit — the newer user edit wins.
                let current: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM drafts WHERE thread_key = ?1",
                        params![thread.0],
                        |r| r.get(0),
                    )
                    .optional()?;
                if current != start_revision {
                    // Draft changed during generation: do NOT overwrite.
                    return Ok(false);
                }
                drafts_outbox::upsert_draft(tx, &thread.0, &header.body, "", now_millis())
                    .map_err(|e| match e {
                        ferripost_db::DbError::Sql(inner) => inner,
                        _ => rusqlite::Error::InvalidQuery,
                    })?;
                Ok(true)
            })
            .map_err(|_| AppError::Unavailable)?;
        Ok(DraftId(thread.clone()))
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl crate::DraftService for DraftServiceImpl {
    fn draft(&self, thread: ThreadKey, instructions: String) -> ServiceFuture<'_, DraftId> {
        Box::pin(async move {
            self.draft_reply_for_thread(&thread, &instructions, &CancellationToken::new())
                .await
        })
    }
}

#[cfg(test)]
mod tests;
