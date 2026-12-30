//! What the models get to see of one mail.

use ferripost_core::mail_request::{
    RecipientPlacement, Salutation, is_forward_without_request, recipient_placement, salutation,
    text_before_forwarded_message,
};
use ferripost_core::{AppError, ProtectedMailClass};
use ferripost_db::repos::html_to_text;
use ferripost_security::{MailSignals, load_threat_input, mail_signals};
use rusqlite::{Connection, OptionalExtension};

use crate::providers::message_protection_class;
use crate::untrusted::{sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted};

/// Characters of the mail text a model gets.
const MAX_BODY_CHARS: usize = 6000;
/// Excerpt for the phishing question, which looks at links and warning signs.
const SHORT_BODY_CHARS: usize = 2000;

/// Language of the texts a model writes for the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputLanguage {
    #[default]
    German,
    English,
}

impl OutputLanguage {
    /// Follows `ui.language`; German unless English is set.
    pub fn from_settings(conn: &Connection) -> ferripost_db::Result<Self> {
        let language = ferripost_db::repos::get_setting(conn, "ui.language")?;
        Ok(match language.as_deref() {
            Some("en") => Self::English,
            _ => Self::German,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::German => "German",
            Self::English => "English",
        }
    }
}

/// Local time as `2026-07-16 09:12`. UTC would shift dates around midnight.
pub fn local_stamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map_or_else(
        || "unknown".to_owned(),
        |at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

/// A stored mail with everything sorting needs to know about it.
#[derive(Clone, Debug)]
pub struct TriageInput {
    pub message_id: i64,
    pub account_id: i64,
    pub account_email: String,
    /// All addresses the account writes from, in lower case.
    pub own_addresses: Vec<String>,
    pub account_name: Option<String>,
    pub display_name: Option<String>,
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub reply_to: Vec<String>,
    pub to_json: Option<String>,
    pub cc_json: Option<String>,
    pub date: Option<i64>,
    /// The mail text: `text/plain`, or derived from the HTML.
    pub body: String,
    pub list_unsubscribe: bool,
    /// How often the owner has written to this sender.
    pub sent_count: i64,
    /// Most frequent category of earlier mail from this sender.
    pub previous_category: Option<String>,
    /// Written by the owner: Sent folder or any connected address.
    pub user_authored: bool,
    /// Arrived before the account was set up. Such mail creates no tasks.
    pub historical: bool,
    pub protection: ProtectedMailClass,
    /// Local spam and phishing signals.
    pub signals: MailSignals,
}

impl TriageInput {
    /// The sender's own words, without a forwarded original.
    pub fn own_text(&self) -> String {
        text_before_forwarded_message(self.subject.as_deref(), &self.body)
    }

    /// The mail asks for nothing: written by the owner or merely forwarded.
    pub fn asks_for_nothing(&self) -> bool {
        self.user_authored || is_forward_without_request(self.subject.as_deref(), &self.body)
    }
}

/// IMAP dates have whole seconds, so mail from the second in which the account
/// was created is not older than the account.
fn is_historical(arrived_at: Option<i64>, account_created_at: Option<i64>) -> bool {
    match (arrived_at, account_created_at) {
        (Some(arrived), Some(created)) => arrived < created.div_euclid(1000) * 1000,
        _ => false,
    }
}

fn addresses(json: Option<&str>) -> Vec<String> {
    json.and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| Some(entry.get("address")?.as_str()?.to_owned()))
        .collect()
}

/// Loads a mail for sorting; `None` when it no longer exists.
pub fn load_input(conn: &Connection, message_id: i64) -> Result<Option<TriageInput>, AppError> {
    load(conn, message_id).map_err(AppError::from)
}

fn load(conn: &Connection, message_id: i64) -> ferripost_db::Result<Option<TriageInput>> {
    let input = conn
        .query_row(
            "SELECT m.id, m.account_id, m.subject, m.from_name, m.from_addr, m.reply_to,
                    m.to_json, m.cc_json, m.date, m.internal_date, m.list_unsubscribe,
                    a.email AS account_email,
                    (SELECT json_group_array(o.email) FROM own_addresses o
                      WHERE o.account_id = a.id) AS own_addresses,
                    a.account_name, a.display_name,
                    a.created_at AS account_created_at,
                    b.text_plain, b.html_raw,
                    coalesce(sec.encrypted, 0) AS encrypted, sec.signature,
                    coalesce((SELECT cs.sent_count FROM contact_stats cs
                               WHERE cs.account_id = m.account_id
                                 AND cs.addr = lower(m.from_addr)), 0) AS sent_count,
                    (SELECT coalesce(an.user_override_category, an.category)
                       FROM ai_annotations an JOIN messages other ON other.id = an.message_id
                      WHERE other.account_id = m.account_id AND other.from_addr = m.from_addr
                      GROUP BY 1 ORDER BY count(*) DESC LIMIT 1) AS previous_category,
                    (coalesce(f.special_use, '') IN ('\\Sent', '\\Drafts')
                       OR lower(trim(m.from_addr)) IN (SELECT email FROM own_addresses))
                      AS user_authored
               FROM messages m
               JOIN accounts a ON a.id = m.account_id
               JOIN folders f ON f.id = m.folder_id
               LEFT JOIN message_bodies b ON b.message_id = m.id
               LEFT JOIN message_security sec ON sec.message_id = m.id
              WHERE m.id = ?1",
            [message_id],
            |row| {
                let text: Option<String> = row.get("text_plain")?;
                let html: Option<String> = row.get("html_raw")?;
                let date: Option<i64> = row.get("date")?;
                let arrived: Option<i64> = row.get("internal_date")?;
                Ok(TriageInput {
                    message_id: row.get("id")?,
                    account_id: row.get("account_id")?,
                    account_email: row.get("account_email")?,
                    own_addresses: serde_json::from_str(&row.get::<_, String>("own_addresses")?)
                        .unwrap_or_default(),
                    account_name: row.get("account_name")?,
                    display_name: row.get("display_name")?,
                    subject: row.get("subject")?,
                    from_name: row.get("from_name")?,
                    from_addr: row.get("from_addr")?,
                    reply_to: addresses(row.get::<_, Option<String>>("reply_to")?.as_deref()),
                    to_json: row.get("to_json")?,
                    cc_json: row.get("cc_json")?,
                    date,
                    body: text
                        .map(|text| text.trim().to_owned())
                        .filter(|text| !text.is_empty())
                        .unwrap_or_else(|| html_to_text(html.as_deref().unwrap_or(""))),
                    list_unsubscribe: row.get("list_unsubscribe")?,
                    sent_count: row.get("sent_count")?,
                    previous_category: row.get("previous_category")?,
                    user_authored: row.get("user_authored")?,
                    historical: is_historical(arrived.or(date), row.get("account_created_at")?),
                    protection: message_protection_class(
                        row.get("encrypted")?,
                        row.get::<_, Option<String>>("signature")?.as_deref(),
                    ),
                    signals: MailSignals::default(),
                })
            },
        )
        .optional()?;
    let Some(mut input) = input else {
        return Ok(None);
    };
    if let Some(threat) = load_threat_input(conn, message_id)? {
        input.signals = mail_signals(&threat);
    }
    Ok(Some(input))
}

/// Prepared prompt parts. Everything a sender controls is already wrapped.
#[derive(Clone, Debug)]
pub struct PromptBlocks {
    pub header: String,
    pub reply_to: Option<String>,
    pub recipient: String,
    pub signals: Option<String>,
    pub security: Option<String>,
    pub body: String,
    pub body_short: String,
}

fn or_placeholder(text: String, placeholder: &str) -> String {
    if text.is_empty() {
        placeholder.to_owned()
    } else {
        text
    }
}

/// From and Subject lines, wrapped as untrusted.
pub fn header_block(
    from_name: Option<&str>,
    from_addr: Option<&str>,
    subject: Option<&str>,
) -> String {
    wrap_untrusted(
        "HEADER",
        &format!(
            "From: {} <{}>\nSubject: {}",
            sanitize_untrusted_line(from_name.unwrap_or(""), 120),
            sanitize_untrusted_line(from_addr.unwrap_or("unknown"), 200),
            or_placeholder(
                sanitize_untrusted_line(subject.unwrap_or(""), 300),
                "(no subject)"
            ),
        ),
    )
}

/// The mail text, wrapped as untrusted.
pub fn body_block(text: &str) -> String {
    wrap_untrusted(
        "MAIL",
        &or_placeholder(
            sanitize_untrusted(text, MAX_BODY_CHARS),
            "(no text content)",
        ),
    )
}

/// Names whom the salutation addresses. Names come from the mail, so they are
/// quoted and capped.
fn salutation_label(text: &str) -> String {
    match salutation(text) {
        Salutation::Named(names) => {
            let quoted: Vec<String> = names
                .iter()
                .take(5)
                .map(|name| format!("{:?}", sanitize_untrusted_line(name, 60)))
                .collect();
            format!("names: {}", quoted.join(", "))
        }
        Salutation::Group => "group salutation (e.g. \"Hello everyone\")".to_owned(),
        Salutation::None => "no recognisable salutation".to_owned(),
    }
}

impl PromptBlocks {
    pub fn new(input: &TriageInput) -> Self {
        let text = sanitize_untrusted(&input.own_text(), MAX_BODY_CHARS);
        let owner = [&input.display_name, &input.account_name]
            .into_iter()
            .flatten()
            .map(|name| name.trim())
            .find(|name| !name.is_empty())
            .map_or_else(String::new, |name| format!("{name} "));
        let placement = match recipient_placement(
            &input.own_addresses,
            input.to_json.as_deref(),
            input.cc_json.as_deref(),
        ) {
            RecipientPlacement::To => "is in To",
            RecipientPlacement::Cc => "is only in CC",
            RecipientPlacement::Absent => "is neither in To nor CC (mailing list / Bcc delivery)",
        };
        let mut signals = Vec::new();
        if input.list_unsubscribe {
            signals.push("List-Unsubscribe header present (bulk mail signal)".to_owned());
        }
        if input.sent_count > 0 {
            signals.push(format!(
                "The recipient has written to this sender {} times before (known contact)",
                input.sent_count
            ));
        }
        if let Some(category) = &input.previous_category {
            signals.push(format!(
                "Earlier emails from this sender were classified as \"{category}\""
            ));
        }
        let warnings: Vec<String> = input
            .signals
            .signals
            .iter()
            .map(|signal| format!("- {}", sanitize_untrusted_line(&signal.line, 240)))
            .collect();
        Self {
            header: format!(
                "{}\nDate: {}",
                header_block(
                    input.from_name.as_deref(),
                    input.from_addr.as_deref(),
                    input.subject.as_deref()
                ),
                input.date.map_or_else(|| "unknown".to_owned(), local_stamp)
            ),
            reply_to: (!input.reply_to.is_empty()).then(|| {
                wrap_untrusted(
                    "REPLY-TO",
                    &format!(
                        "Reply-To: {}",
                        sanitize_untrusted_line(&input.reply_to.join(", "), 300)
                    ),
                )
            }),
            recipient: format!(
                "RECIPIENT (account owner): {owner}<{}>; {placement}; salutation of the email: {}",
                input.account_email,
                salutation_label(&text)
            ),
            signals: (!signals.is_empty()).then(|| format!("Signals: {}", signals.join("; "))),
            security: (!warnings.is_empty()).then(|| {
                format!(
                    "Security check (computed locally before the analysis):\n{}",
                    warnings.join("\n")
                )
            }),
            body: format!("Content:\n{}", body_block(&text)),
            body_short: format!(
                "Content (excerpt):\n{}",
                body_block(&text.chars().take(SHORT_BODY_CHARS).collect::<String>())
            ),
        }
    }

    /// The user prompt of the text models.
    pub fn user_prompt(&self) -> String {
        [
            Some(&self.header),
            Some(&self.recipient),
            self.signals.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .chain(["", &self.body])
        .collect::<Vec<_>>()
        .join("\n")
    }
}
