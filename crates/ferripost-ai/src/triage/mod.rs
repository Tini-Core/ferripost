//! AI triage.
//!
//! Three execution modes (see [`models`]):
//! - System One hybrid: decision-model questions + write-gates +
//!   deterministic [`extractive_summary`],
//! - Apple FM two-stage: gate question + guided triage with guardrail
//!   neutrality,
//! - Classic JSON: one chat completion with balanced-brace
//!   [`parse_json_loose`] + one repair retry.
//!
//! All modes share the deterministic post-processing ([`post_process`]):
//! rules beat model subtleties. PGP AI policy is enforced BEFORE dispatch
//! ([`encrypted_mail_ai_allowed`]).

pub mod models;

use ferripost_core::{
    AiPolicy, AppError, MessageId, ProtectedMailClass, ServiceFuture, TargetLocality,
    is_ai_dispatch_allowed, parse_ai_policy,
};
use ferripost_db::DbHandle;
use ferripost_db::repos::settings_ai;
use ferripost_db::repos::settings_ai::AiAnnotationInput;
use ferripost_db::repos::tasks::NewTask;
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::Arc;

use crate::providers::message_protection_class;
pub use models::{AppleFmModel, ChatComplete, ClassicJsonModel, SystemOneHybridModel, TriageModel};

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

impl Default for TriageVerdict {
    /// The neutral verdict (guardrail refusals, unparseable answers).
    fn default() -> Self {
        Self {
            category: "other".to_owned(),
            priority: 1,
            summary: String::new(),
            action_items: Vec::new(),
            needs_reply: false,
            addressed_to_me: false,
            confidence: 0.0,
        }
    }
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

/// Sanitizes a raw model verdict deterministically (ref: `sanitizeAppleVerdict`
/// + the classic parse).
///
/// Category is validated against the CHECK constraint, priority clamped
/// 1..=5, titles capped, due dates validated, confidence clamped 0..=1.
pub fn sanitize_verdict(raw: &serde_json::Value) -> TriageVerdict {
    let category = raw
        .get("category")
        .and_then(serde_json::Value::as_str)
        .filter(|c| CATEGORIES.contains(c))
        .unwrap_or("other")
        .to_owned();
    let priority = raw
        .get("priority")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(3)
        .clamp(1, 5);
    let summary = raw
        .get("summary")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .chars()
        .take(500)
        .collect();
    let action_items = raw
        .get("action_items")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let title = item
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if title.is_empty() {
                        return None;
                    }
                    let due = item
                        .get("due")
                        .and_then(serde_json::Value::as_str)
                        .filter(|d| is_iso_date(d))
                        .map(str::to_owned);
                    Some(ActionItem {
                        title: title.chars().take(200).collect(),
                        due,
                    })
                })
                .take(10)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let needs_reply = raw
        .get("needs_reply")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let addressed_to_me = raw
        .get("addressed_to_me")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let confidence = raw
        .get("confidence")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    TriageVerdict {
        category,
        priority,
        summary,
        action_items,
        needs_reply,
        addressed_to_me,
        confidence,
    }
}

// --- Extractive summary -----------------------

const SUMMARY_MAX_LEN: usize = 140;

/// Compiled once per process (LazyLock), never per line.
static URL_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"https?://\S+").expect("valid regex"));
static BRACKETS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\[[^\]]*\]").expect("valid regex"));
static GREETING_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(?:hallo|hi|hey|moin|servus|guten (?:morgen|tag|abend)|liebe[rs]?|sehr geehrte[rs]?|hello|dear|good (?:morning|afternoon|evening))\b[^.!?\n]{0,60}[,!:]?\s*$",
    )
    .expect("valid regex")
});
static NOISE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(?:--+|__+|==+|\*\*+|von:|from:|an:|to:|cc:|datum:|date:|betreff:|subject:|gesendet:|sent:|view (?:this )?(?:email )?in (?:your )?browser|im browser (?:ansehen|anzeigen)|unsubscribe|abmelden|diese e-?mail wurde)",
    )
    .expect("valid regex")
});
static LETTERS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\p{L}{3,}").expect("valid regex"));

/// Cleans one line: URLs and bracket content removed, invisibles stripped,
/// whitespace collapsed.
fn clean_line(line: &str) -> String {
    let step = URL_RE.replace_all(line, "");
    let step = BRACKETS_RE.replace_all(&step, " ");
    let step = crate::untrusted::strip_invisible(&step);
    step.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Shortens to SUMMARY_MAX_LEN chars at a word boundary with an ellipsis.
fn shorten(text: &str) -> String {
    if text.chars().count() <= SUMMARY_MAX_LEN {
        return text.to_owned();
    }
    let cut: String = text.chars().take(SUMMARY_MAX_LEN - 1).collect();
    let cut = match cut.rfind(' ') {
        Some(space) if space > 80 => &cut[..space],
        _ => &cut,
    };
    let trimmed = cut
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '–' | '-'));
    format!("{trimmed}…")
}

/// Deterministic summary without AI: the first meaningful sentence of the
/// body, cleaned, at most 140 characters. Falls back to the subject.
pub fn extractive_summary(subject: Option<&str>, body: Option<&str>) -> String {
    let fallback_raw = clean_line(subject.unwrap_or(""));
    let fallback = {
        let s = shorten(&fallback_raw);
        if s.is_empty() {
            "Kein Textinhalt".to_owned()
        } else {
            s
        }
    };
    let body = body.unwrap_or("").replace("\r\n", "\n").replace('\r', "\n");
    for raw in body.split('\n') {
        // Quotes are skipped; a signature separator ends the search.
        if raw.trim_start().starts_with('>') {
            continue;
        }
        if raw.trim() == "--" {
            break;
        }
        let line = clean_line(raw);
        if line.chars().count() < 20 {
            continue;
        }
        if GREETING_RE.is_match(&line) || NOISE_RE.is_match(&line) {
            continue;
        }
        if !LETTERS_RE.is_match(&line) {
            continue;
        }
        // First sentence of the line.
        let sentence = first_sentence(&line);
        let picked = if sentence.chars().count() >= 20 {
            sentence
        } else {
            line
        };
        return shorten(&picked);
    }
    fallback
}

/// The first sentence of a line (period/!/? followed by whitespace and an
/// uppercase letter, digit or quote).
fn first_sentence(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'.' || c == b'!' || c == b'?' {
            // Look ahead: whitespace then uppercase/digit/quote.
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() {
                let next = line[j..].chars().next().unwrap_or(' ');
                if next.is_uppercase() || next.is_ascii_digit() || next == '"' || next == '„' {
                    return line[..=i].to_owned();
                }
            }
        }
        i += 1;
    }
    line.to_owned()
}

// --- Loose JSON extraction ---------------------------

/// Extracts the first balanced JSON object or array from model output.
/// Tracks string literals and escapes so braces inside strings do not
/// confuse the scan. Returns the extracted slice.
pub fn extract_json_slice(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    for (open, close) in [(b'{', b'}'), (b'[', b']')] {
        let Some(start) = bytes.iter().position(|b| *b == open) else {
            continue;
        };
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (i, b) in bytes.iter().enumerate().skip(start) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if *b == b'\\' {
                    escaped = true;
                } else if *b == b'"' {
                    in_string = false;
                }
                continue;
            }
            match *b {
                b'"' => in_string = true,
                b if b == open => depth += 1,
                b if b == close => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return text.get(start..=i);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Parses the first balanced JSON value out of loose model output.
pub fn parse_json_loose(text: &str) -> Result<serde_json::Value, AppError> {
    // Fast path: the whole text is JSON.
    if let Ok(value) = serde_json::from_str(text.trim()) {
        return Ok(value);
    }
    let slice = extract_json_slice(text).ok_or(AppError::InvalidInput)?;
    serde_json::from_str(slice).map_err(|_| AppError::InvalidInput)
}

// --- Forwarded-mail helpers -----------------------

/// Subject is a forward (`Fwd:`, `WG:`, `Wtr:`, …).
pub fn is_forwarded_subject(subject: Option<&str>) -> bool {
    let re = regex::Regex::new(r"(?i)^\s*(?:fwd?|wg|wtr)\s*(?:\[\d+\])?\s*:").expect("regex");
    re.is_match(subject.unwrap_or(""))
}

/// For a forward, only the text the current sender added before the embedded
/// original counts.
pub fn text_before_forwarded_message(subject: Option<&str>, text: &str) -> String {
    let clean = crate::untrusted::strip_invisible(text);
    let clean = clean.trim();
    if !is_forwarded_subject(subject) {
        return clean.to_owned();
    }
    let marker = regex::Regex::new(
        r"(?i)(?:^|\s)(?:>+\s*)?[-–—\s]*(?:anfang der weitergeleiteten nachricht|begin forwarded message|weitergeleitete nachricht|forwarded message)[-–—\s]*\s*:?\s*",
    )
    .expect("regex");
    let Some(found) = marker.find(clean) else {
        return clean.to_owned();
    };
    clean[..found.start()]
        .trim_matches(|c: char| c.is_whitespace() || c == '>')
        .to_owned()
}

/// Forward without a request: empty or merely FYI.
pub fn is_forward_without_request(subject: Option<&str>, text: &str) -> bool {
    if !is_forwarded_subject(subject) {
        return false;
    }
    let own = text_before_forwarded_message(subject, text);
    if own.is_empty() {
        return true;
    }
    let fyi = regex::Regex::new(
        r"(?i)^(?:fyi|(?:nur\s+)?zur\s+(?:info(?:rmation)?|kenntnis(?:nahme)?))\s*[.!,:;–—-]*$",
    )
    .expect("regex");
    fyi.is_match(&own)
}

/// True when the mail was authored by the account owner (own address or
/// Sent/Drafts folder) — such mails never get tasks or reply requests.
pub fn is_user_authored(
    from_addr: Option<&str>,
    account_email: &str,
    folder_special_use: &str,
) -> bool {
    if folder_special_use == "\\Sent" || folder_special_use == "\\Drafts" {
        return true;
    }
    from_addr
        .map(|a| a.eq_ignore_ascii_case(account_email))
        .unwrap_or(false)
}

// --- Deterministic post-processing -------------------------------------------

/// Context for [`post_process`] — all deterministic signals around the mail.
#[derive(Clone, Debug, Default)]
pub struct TriageContext {
    /// The recipient has written to this sender before (contact_stats).
    pub known_contact: bool,
    pub list_unsubscribe: bool,
    pub self_authored: bool,
    pub forward_without_request: bool,
    /// Mail arrived before the account was created (history import).
    pub historical: bool,
    /// The salutation/recipient check says the mail is NOT meant personally.
    pub addressee_ok: bool,
}

/// Deterministic post-processing — the same for all three modes: rules beat
/// model subtleties.
///
/// - known contact: priority +1 (max 5)
/// - List-Unsubscribe: priority -1 (min 1)
/// - self-authored / forward-without-request / historical mail: task and
///   reply suppression
/// - addressee check: `addressed_to_me` is ANDed with the deterministic check
pub fn post_process(verdict: &TriageVerdict, ctx: &TriageContext) -> TriageVerdict {
    let mut out = verdict.clone();
    if ctx.known_contact {
        out.priority = (out.priority + 1).min(5);
    }
    if ctx.list_unsubscribe {
        out.priority = (out.priority - 1).max(1);
    }
    let suppress_requests = ctx.self_authored || ctx.forward_without_request || ctx.historical;
    if suppress_requests {
        out.action_items = Vec::new();
        out.needs_reply = false;
    }
    if !ctx.addressee_ok {
        out.addressed_to_me = false;
    }
    out
}

// --- Canonical PGP/S/MIME AI policy adapters (P0-1, P2 #1) ------------------

/// Settings key of the PGP AI policy.
pub const PGP_AI_POLICY_KEY: &str = "pgp.aiPolicy";

/// May encrypted mail go to the AI that serves these tasks? Delegates directly
/// to the single canonical [`ferripost_core::is_ai_dispatch_allowed`] gate.
pub fn encrypted_mail_ai_allowed(policy: AiPolicy, tasks_local: &[bool]) -> bool {
    tasks_local.iter().all(|&local| {
        let locality = if local {
            TargetLocality::Local
        } else {
            TargetLocality::Remote
        };
        is_ai_dispatch_allowed(policy, ProtectedMailClass::Encrypted, locality)
    })
}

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

// --- Service -----------------------------------------------------------------

/// The input a triage model classifies.
#[derive(Clone, Debug)]
pub struct TriageInput {
    pub message_id: i64,
    pub account_id: i64,
    pub account_email: String,
    pub account_name: Option<String>,
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub date: Option<i64>,
    pub body: String,
    pub to_json: Option<String>,
    pub list_unsubscribe: bool,
    pub known_contact: bool,
    pub folder_special_use: String,
    pub account_created_at: Option<i64>,
    pub encrypted: bool,
    pub protection: ProtectedMailClass,
}

impl TriageInput {
    /// Effective protection class: combines `protection` and legacy `encrypted`
    /// flag fail-closed so encrypted or signed mail can never be downgraded.
    pub fn protection_class(&self) -> ProtectedMailClass {
        let from_flag = if self.encrypted {
            ProtectedMailClass::Encrypted
        } else {
            ProtectedMailClass::Plain
        };
        ProtectedMailClass::most_restrictive(self.protection, from_flag)
    }
}

/// Loads the triage input of a message.
pub fn load_input(conn: &Connection, message_id: i64) -> Result<TriageInput, AppError> {
    let row = conn
        .query_row(
            "SELECT m.id, m.account_id, a.email AS account_email, a.account_name,
                    m.subject, m.from_name, m.from_addr, m.date, m.to_json,
                    m.list_unsubscribe, m.folder_id,
                    coalesce(b.text_plain, '') AS body,
                    f.special_use AS folder_special_use,
                    a.created_at AS account_created_at,
                    EXISTS(SELECT 1 FROM contact_stats cs
                            WHERE cs.account_id = m.account_id
                              AND cs.addr = lower(coalesce(m.from_addr, ''))
                              AND cs.sent_count > 0) AS known_contact,
                    coalesce(sec.encrypted, 0) AS encrypted,
                    sec.signature AS signature
               FROM messages m
               JOIN accounts a ON a.id = m.account_id
               JOIN folders f ON f.id = m.folder_id
               LEFT JOIN message_bodies b ON b.message_id = m.id
               LEFT JOIN message_security sec ON sec.message_id = m.id
              WHERE m.id = ?1",
            params![message_id],
            |r| {
                let encrypted = r.get::<_, i64>("encrypted")? != 0;
                let signature: Option<String> = r.get("signature")?;
                let protection = message_protection_class(encrypted, signature.as_deref());
                Ok(TriageInput {
                    message_id: r.get("id")?,
                    account_id: r.get("account_id")?,
                    account_email: r.get("account_email")?,
                    account_name: r.get("account_name")?,
                    subject: r.get("subject")?,
                    from_name: r.get("from_name")?,
                    from_addr: r.get("from_addr")?,
                    date: r.get("date")?,
                    body: r.get("body")?,
                    to_json: r.get("to_json")?,
                    list_unsubscribe: r.get::<_, i64>("list_unsubscribe")? != 0,
                    known_contact: r.get::<_, i64>("known_contact")? != 0,
                    folder_special_use: r
                        .get::<_, Option<String>>("folder_special_use")?
                        .unwrap_or_default(),
                    account_created_at: r.get("account_created_at")?,
                    encrypted,
                    protection,
                })
            },
        )
        .optional()
        .map_err(|_| AppError::Unavailable)?;
    row.ok_or(AppError::InvalidInput)
}

/// Builds the deterministic context of an input.
pub fn context_of(input: &TriageInput) -> TriageContext {
    let self_authored = is_user_authored(
        input.from_addr.as_deref(),
        &input.account_email,
        &input.folder_special_use,
    );
    let forward_without_request = is_forward_without_request(input.subject.as_deref(), &input.body);
    // Historical mail: arrived before the account was created (ms vs s).
    let historical = match (input.date, input.account_created_at) {
        (Some(arrived), Some(created)) => arrived < (created / 1000) * 1000,
        _ => false,
    };
    TriageContext {
        known_contact: input.known_contact,
        list_unsubscribe: input.list_unsubscribe,
        self_authored,
        forward_without_request,
        historical,
        addressee_ok: true,
    }
}

/// Triage service: loads a message, enforces the PGP AI policy before
/// dispatch, classifies, post-processes deterministically and persists the
/// annotation + derived tasks.
pub struct TriageServiceImpl {
    db: Arc<DbHandle>,
    model: Arc<dyn TriageModel>,
    /// Whether the model's profile is local (for the PGP policy).
    model_is_local: bool,
    prompt_version: i64,
}

impl TriageServiceImpl {
    pub fn new(db: Arc<DbHandle>, model: Arc<dyn TriageModel>, model_is_local: bool) -> Self {
        Self {
            db,
            model,
            model_is_local,
            prompt_version: 5,
        }
    }

    /// Classifies one message end to end. Returns the persisted verdict.
    pub async fn classify_message(
        &self,
        message: MessageId,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<TriageVerdict, AppError> {
        let input = self
            .db
            .read(|conn| {
                load_input(conn, message.0.get()).map_err(|_| rusqlite::Error::InvalidQuery)
            })
            .map_err(|_| AppError::Unavailable)?;
        // Canonical AI privacy gate BEFORE dispatch: protected (encrypted or
        // signed) mail never leaves the device unless the live policy allows it.
        let class = input.protection_class();
        if class != ProtectedMailClass::Plain {
            let locality = if self.model_is_local {
                TargetLocality::Local
            } else {
                TargetLocality::Remote
            };
            let allowed = self
                .db
                .read(|conn| Ok(is_ai_dispatch_allowed(pgp_ai_policy(conn), class, locality)))
                .map_err(|_| AppError::Unavailable)?;
            if !allowed {
                return Err(AppError::PolicyDenied);
            }
        }
        let raw = self.model.classify(&input, cancel).await?;
        let ctx = context_of(&input);
        let verdict = post_process(&raw, &ctx);
        self.persist(&input, &verdict, cancel).await?;
        Ok(verdict)
    }

    /// Persists the annotation and derives tasks from the action items
    /// (suppressed items never reach this point).
    async fn persist(
        &self,
        input: &TriageInput,
        verdict: &TriageVerdict,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(), AppError> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let action_items_json = serde_json::to_string(
            &verdict
                .action_items
                .iter()
                .map(|item| serde_json::json!({ "title": item.title, "due": item.due }))
                .collect::<Vec<_>>(),
        )
        .ok();
        let annotation = AiAnnotationInput {
            message_id: input.message_id,
            category: verdict.category.clone(),
            priority: verdict.priority,
            summary: Some(verdict.summary.clone()),
            action_items_json,
            needs_reply: verdict.needs_reply,
            confidence: Some(verdict.confidence),
            model: Some("ferripost-ai".to_owned()),
            prompt_version: self.prompt_version,
            input_tokens: None,
            output_tokens: None,
            cost_usd: None,
            addressed_to_me: verdict.addressed_to_me,
            created_at: now_millis(),
        };
        let tasks: Vec<NewTask> = verdict
            .action_items
            .iter()
            .map(|item| NewTask {
                source_kind: "mail".to_owned(),
                source_id: Some(input.message_id),
                account_id: Some(input.account_id),
                title: item.title.clone(),
                notes: None,
                due_date: item.due.clone(),
                created_at: now_millis(),
            })
            .collect();
        self.db
            .write(|tx| {
                settings_ai::save_ai_annotation(tx, &annotation).map_err(sq)?;
                for task in &tasks {
                    ferripost_db::repos::tasks::insert_task(tx, task).map_err(sq)?;
                }
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)
    }
}

fn sq(error: ferripost_db::DbError) -> rusqlite::Error {
    match error {
        ferripost_db::DbError::Sql(inner) => inner,
        _ => rusqlite::Error::InvalidQuery,
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl crate::TriageService for TriageServiceImpl {
    fn classify(&self, message: MessageId) -> ServiceFuture<'_, ()> {
        Box::pin(async move {
            self.classify_message(message, &tokio_util::sync::CancellationToken::new())
                .await?;
            Ok(())
        })
    }
}

impl ferripost_core::AiService for TriageServiceImpl {
    /// Deterministic extractive summary — no AI dispatch needed for the
    /// service-level summarize.
    fn summarize(&self, message: MessageId) -> ServiceFuture<'_, String> {
        Box::pin(async move {
            let input = self
                .db
                .read(|conn| {
                    load_input(conn, message.0.get()).map_err(|_| rusqlite::Error::InvalidQuery)
                })
                .map_err(|_| AppError::Unavailable)?;
            Ok(extractive_summary(
                input.subject.as_deref(),
                Some(&input.body),
            ))
        })
    }
}

#[cfg(test)]
mod tests;
