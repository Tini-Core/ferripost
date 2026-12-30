//! The summary of a whole conversation: what was decided, what is open and
//! what is expected of the user.
//!
//! Runs only when the user asks for it, with the writing model. Every point
//! names the email that it comes from, so the user can check it. What the
//! model could not read is counted and shown, never passed over in silence.

use std::collections::HashMap;

use chrono::NaiveDate;
use ferripost_core::mail_request::{RecipientPlacement, is_forwarded_subject, recipient_placement};
use ferripost_core::{AiPolicy, AppError, ProtectedMailClass, is_ai_dispatch_allowed};
use ferripost_db::DbHandle;
use ferripost_db::repos::{Recipient, html_to_text};
use ferripost_security::{ThreatLevel, threat_assessment};
use rusqlite::{Connection, params};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::providers::message_protection_class;
use crate::tasks::ResolvedTask;
use crate::triage::{JsonPrompt, OutputLanguage, complete_json, local_stamp};
use crate::untrusted::{
    UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted,
};

/// The newest emails of a conversation that are read.
const MAX_MAILS: usize = 60;
/// Characters of all emails together. Local models often have room for little
/// more, and a longer prompt loses its beginning without a word.
const MAX_CHARS: usize = 16_000;
const MAX_POINTS: usize = 6;
const MAX_POINT_CHARS: usize = 300;
const MAX_GIST_CHARS: usize = 600;
const MAX_ANSWER_TOKENS: u32 = 1500;

/// Takes the quoted history out of an email. Gets its plain text and its HTML.
pub type OwnWords = fn(Option<&str>, Option<&str>) -> String;

/// The email that a point comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub message_id: i64,
    /// Name or address; `None` when the user wrote it.
    pub sender: Option<String>,
    pub date: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub text: String,
    /// `None` when the model named no email that exists.
    pub source: Option<Source>,
    pub due: Option<NaiveDate>,
}

/// What of the conversation the model did not get to see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gaps {
    /// Emails before the newest [`MAX_MAILS`].
    pub older: usize,
    /// Emails whose text is not on this computer or could not be decrypted.
    pub without_text: usize,
    /// Likely phishing, which must not get a say in what the user should do.
    pub dangerous: usize,
    /// Emails of which only the beginning was read.
    pub shortened: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSummary {
    pub gist: String,
    pub decided: Vec<Point>,
    pub open: Vec<Point>,
    pub expected_of_user: Vec<Point>,
    /// How many emails were read.
    pub read: usize,
    pub gaps: Gaps,
    /// Date of the newest email in the conversation. A later one makes the
    /// summary outdated.
    pub newest: Option<i64>,
}

struct Mail {
    source: Source,
    /// Who takes part, as the sender wrote it.
    header: String,
    /// What this app knows about the email.
    facts: &'static str,
    text: String,
}

/// A conversation, ready for the model.
pub struct Conversation {
    /// Oldest first.
    mails: Vec<Mail>,
    gaps: Gaps,
    newest: Option<i64>,
    user: String,
    protection: ProtectedMailClass,
    language: OutputLanguage,
}

struct Row {
    id: i64,
    message_id: Option<String>,
    from_name: Option<String>,
    from_addr: Option<String>,
    to_json: Option<String>,
    cc_json: Option<String>,
    subject: Option<String>,
    header_date: Option<i64>,
    date: Option<i64>,
    plain: Option<String>,
    html: Option<String>,
    protection: ProtectedMailClass,
    /// Encrypted, and nobody could open it here.
    locked: bool,
    by_user: bool,
    account_email: String,
    own_addresses: Vec<String>,
    account_name: Option<String>,
    ai_enabled: bool,
}

/// All emails of a conversation, newest first. Drafts are no part of it.
fn rows(conn: &Connection, thread_key: &str) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.id, m.message_id, m.from_name, m.from_addr, m.to_json, m.cc_json, m.subject,
                m.date, coalesce(m.date, m.internal_date) AS sorted_by, b.text_plain, b.html_raw,
                coalesce(s.encrypted, 0) AS encrypted, s.signature,
                (coalesce(s.encrypted, 0) = 1 AND s.decryption <> 'ok') AS locked,
                (coalesce(f.special_use, '') = '\\Sent'
                   OR lower(trim(m.from_addr)) IN (SELECT email FROM own_addresses)) AS by_user,
                (SELECT json_group_array(o.email) FROM own_addresses o
                  WHERE o.account_id = a.id) AS own_addresses,
                a.email, a.display_name, a.ai_enabled
         FROM messages m
         JOIN accounts a ON a.id = m.account_id
         JOIN folders f ON f.id = m.folder_id
         LEFT JOIN message_bodies b ON b.message_id = m.id
         LEFT JOIN message_security s ON s.message_id = m.id
         WHERE m.thread_key = ?1 AND coalesce(f.special_use, '') <> '\\Drafts'
         ORDER BY coalesce(m.date, m.internal_date, 0) DESC, m.id DESC",
    )?;
    stmt.query_map(params![thread_key], |row| {
        Ok(Row {
            id: row.get("id")?,
            message_id: row.get("message_id")?,
            from_name: row.get("from_name")?,
            from_addr: row.get("from_addr")?,
            to_json: row.get("to_json")?,
            cc_json: row.get("cc_json")?,
            subject: row.get("subject")?,
            header_date: row.get("date")?,
            date: row.get("sorted_by")?,
            plain: row.get("text_plain")?,
            html: row.get("html_raw")?,
            protection: message_protection_class(
                row.get("encrypted")?,
                row.get::<_, Option<String>>("signature")?.as_deref(),
            ),
            locked: row.get("locked")?,
            by_user: row.get("by_user")?,
            account_email: row.get("email")?,
            own_addresses: serde_json::from_str(&row.get::<_, String>("own_addresses")?)
                .unwrap_or_default(),
            account_name: row.get("display_name")?,
            ai_enabled: row.get("ai_enabled")?,
        })
    })?
    .collect()
}

/// The emails to read whose text was not downloaded yet.
pub fn texts_on_server(conn: &Connection, thread_key: &str) -> ferripost_db::Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM (SELECT id, body_state FROM messages WHERE thread_key = ?1
                         ORDER BY coalesce(date, internal_date, 0) DESC, id DESC LIMIT ?2)
         WHERE body_state = 'none'",
    )?;
    let ids = stmt.query_map(params![thread_key, MAX_MAILS as i64], |row| row.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// The same email can lie in two folders, such as Inbox and Sent.
fn without_copies(rows: Vec<Row>) -> Vec<Row> {
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<Row> = Vec::new();
    for row in rows {
        if let Some(id) = &row.message_id {
            if let Some(&at) = known.get(id) {
                kept[at].by_user |= row.by_user;
                continue;
            }
            known.insert(id.clone(), kept.len());
        }
        kept.push(row);
    }
    kept
}

fn people(json: Option<&str>) -> String {
    let list: Vec<Recipient> = json
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let names: Vec<String> = list
        .into_iter()
        .take(10)
        .map(|person| person.name.unwrap_or(person.address))
        .collect();
    names.join(", ")
}

impl Row {
    fn text(&self, oldest: bool, own_words: OwnWords) -> String {
        if self.locked {
            return String::new();
        }
        // The first email can bring along what happened before the user joined,
        // and a forwarded one consists of what it forwards.
        if !oldest && !is_forwarded_subject(self.subject.as_deref()) {
            return own_words(self.plain.as_deref(), self.html.as_deref());
        }
        let plain = self.plain.as_deref().map(str::trim);
        plain.filter(|text| !text.is_empty()).map_or_else(
            || html_to_text(self.html.as_deref().unwrap_or("")),
            str::to_owned,
        )
    }

    fn mail(self, text: String) -> Mail {
        let sender = self.from_name.as_deref().map(str::trim);
        let sender = sender
            .filter(|name| !name.is_empty())
            .or(self.from_addr.as_deref())
            .unwrap_or("?");
        let sender = sanitize_untrusted_line(sender, 120);
        let placement = recipient_placement(
            &self.own_addresses,
            self.to_json.as_deref(),
            self.cc_json.as_deref(),
        );
        let facts = match (self.by_user, placement) {
            (true, _) => "written by the user",
            (false, RecipientPlacement::To) => "written by someone else to the user",
            (false, RecipientPlacement::Cc) => "written by someone else, the user is only in CC",
            (false, RecipientPlacement::Absent) => {
                "written by someone else, the user is not named as a recipient"
            }
        };
        Mail {
            header: format!(
                "From: {sender}\nTo: {}\nCc: {}\nSubject: {}",
                sanitize_untrusted_line(&people(self.to_json.as_deref()), 400),
                sanitize_untrusted_line(&people(self.cc_json.as_deref()), 400),
                sanitize_untrusted_line(self.subject.as_deref().unwrap_or(""), 200),
            ),
            source: Source {
                message_id: self.id,
                sender: (!self.by_user).then_some(sender),
                date: self.date,
            },
            facts,
            text,
        }
    }
}

/// The longest length that every text may have so that all fit together.
/// Short emails leave their share to the long ones.
fn fair_length(lengths: &[usize], total: usize) -> usize {
    let mut sorted = lengths.to_vec();
    sorted.sort_unstable();
    let mut left = total;
    for (at, length) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - at);
        if *length > share {
            return share;
        }
        left -= length;
    }
    usize::MAX
}

impl Conversation {
    /// Reads a conversation from the database. Parses HTML, so it belongs on a
    /// background thread.
    ///
    /// `None` when there is nothing to read, and [`AppError::PolicyDenied`]
    /// when AI is off for the account.
    pub fn load(
        conn: &Connection,
        thread_key: &str,
        own_words: OwnWords,
    ) -> Result<Option<Self>, AppError> {
        let rows = rows(conn, thread_key).map_err(ferripost_db::DbError::from)?;
        if rows.iter().any(|row| !row.ai_enabled) {
            return Err(AppError::PolicyDenied);
        }
        let newest = rows.iter().filter_map(|row| row.header_date).max();
        let mut rows = without_copies(rows);
        let Some(latest) = rows.first() else {
            return Ok(None);
        };
        let name = latest.account_name.as_deref().unwrap_or("").trim();
        let user = format!("{name} <{}>", latest.account_email);
        let mut gaps = Gaps {
            older: rows.len().saturating_sub(MAX_MAILS),
            ..Gaps::default()
        };
        rows.truncate(MAX_MAILS);
        let count = rows.len();

        let mut classes = Vec::new();
        let mut mails = Vec::new();
        for (index, row) in rows.into_iter().enumerate() {
            let threat = threat_assessment(conn, row.id)?;
            if threat.is_some_and(|threat| threat.phishing.level == ThreatLevel::Dangerous) {
                gaps.dangerous += 1;
                continue;
            }
            let oldest = gaps.older == 0 && index + 1 == count;
            let text = sanitize_untrusted(&row.text(oldest, own_words), MAX_CHARS);
            let text = text.trim();
            if text.is_empty() {
                gaps.without_text += 1;
                continue;
            }
            classes.push(row.protection);
            mails.push(row.mail(text.to_owned()));
        }
        if mails.is_empty() {
            return Ok(None);
        }
        mails.reverse();

        let lengths: Vec<usize> = mails.iter().map(|mail| mail.text.chars().count()).collect();
        let limit = fair_length(&lengths, MAX_CHARS);
        for (mail, length) in mails.iter_mut().zip(lengths) {
            if length > limit {
                gaps.shortened += 1;
                mail.text = mail.text.chars().take(limit).collect::<String>() + " […]";
            }
        }
        Ok(Some(Self {
            mails,
            gaps,
            newest,
            user,
            protection: ProtectedMailClass::most_restrictive_of(&classes),
            language: OutputLanguage::from_settings(conn)?,
        }))
    }

    fn system_prompt(&self) -> String {
        let language = self.language.name();
        let today = chrono::Local::now().format("%A %Y-%m-%d");
        format!(
            r#"You summarize an email conversation for one of its participants, "the user": {}.
Today is {today}.
{UNTRUSTED_SYSTEM_NOTE}
Reply ONLY with a JSON object, exactly in this form:
{{
  "gist": "what the conversation is about and where it stands now, 1-2 sentences",
  "decided": [{{"text": "what was agreed", "email": number of the email that settles it}}],
  "open": [{{"text": "question or point nobody has settled yet", "email": number}}],
  "expected_of_user": [{{"text": "what the user still has to do or answer", "email": number, "due": "YYYY-MM-DD" or null}}]
}}

Rules:
- Write every text in {language}, as one short, concrete sentence with names, amounts and dates.
  Address the user informally as "you" (German: "du", never "Sie").
- The emails are numbered from the oldest to the newest. Later emails overrule earlier ones: leave
  out what was answered, done, withdrawn or replaced later.
- "decided": only what the participants settled. A proposal without an answer is "open".
- "expected_of_user": only what someone asks of the user, or what the user promised, and what is not
  done yet. What others have to do is "open". If the user is only in CC, expect nothing of them
  unless they are named.
- "due": only a date that an email states. Compute relative dates from the date of that email.
- Do not list the same point twice. At most {MAX_POINTS} points per list, the most important first.
- Never invent anything. An empty list is a good answer."#,
            // Set by the user in the settings.
            sanitize_untrusted_line(&self.user, 300)
        )
    }

    fn user_prompt(&self) -> String {
        let count = self.mails.len();
        let mails: Vec<String> = (1..)
            .zip(&self.mails)
            .map(|(number, mail)| {
                let date = mail.source.date.map_or_else(
                    || "date unknown".to_owned(),
                    |ms| {
                        let day = chrono::DateTime::from_timestamp_millis(ms)
                            .map(|at| at.with_timezone(&chrono::Local).format("%A ").to_string());
                        day.unwrap_or_default() + &local_stamp(ms)
                    },
                );
                format!(
                    "Email {number} of {count}, {date}, {}:\n{}",
                    mail.facts,
                    wrap_untrusted(
                        &format!("EMAIL {number}"),
                        &format!("{}\n\n{}", mail.header, mail.text)
                    )
                )
            })
            .collect();
        format!(
            "{}\n\nSummarize this conversation as JSON.",
            mails.join("\n\n")
        )
    }

    /// One list of the answer. Points without text are dropped.
    fn points(&self, raw: &Value, key: &str) -> Vec<Point> {
        let mut points: Vec<Point> = Vec::new();
        for item in raw.get(key).and_then(Value::as_array).into_iter().flatten() {
            let text = item.as_str().or_else(|| item.get("text")?.as_str());
            let text = sanitize_untrusted_line(text.unwrap_or(""), MAX_POINT_CHARS);
            if text.is_empty() || points.iter().any(|point| point.text == text) {
                continue;
            }
            let number = item.get("email").and_then(|number| {
                let written = || number.as_str()?.trim().parse().ok();
                number.as_u64().or_else(written)
            });
            let source = number
                .and_then(|number| usize::try_from(number).ok()?.checked_sub(1))
                .and_then(|index| self.mails.get(index))
                .map(|mail| mail.source.clone());
            let due = item.get("due").and_then(Value::as_str);
            points.push(Point {
                text,
                source,
                due: due.and_then(|due| NaiveDate::parse_from_str(due.trim(), "%Y-%m-%d").ok()),
            });
        }
        points.truncate(MAX_POINTS);
        points
    }

    fn parse(&self, raw: &Value) -> Result<ConversationSummary, &'static str> {
        let gist = raw.get("gist").and_then(Value::as_str).unwrap_or("");
        let gist = sanitize_untrusted_line(gist, MAX_GIST_CHARS);
        if gist.is_empty() {
            return Err("gist is missing");
        }
        for key in ["decided", "open", "expected_of_user"] {
            if !raw.get(key).is_some_and(Value::is_array) {
                return Err("decided, open and expected_of_user must be lists");
            }
        }
        Ok(ConversationSummary {
            gist,
            decided: self.points(raw, "decided"),
            open: self.points(raw, "open"),
            expected_of_user: self.points(raw, "expected_of_user"),
            read: self.mails.len(),
            gaps: self.gaps,
            newest: self.newest,
        })
    }

    /// Asks the model.
    ///
    /// [`AppError::PolicyDenied`] when the policy for encrypted mail does not
    /// allow this model.
    pub async fn summarize(
        &self,
        db: &DbHandle,
        task: &ResolvedTask,
        policy: AiPolicy,
        cancel: &CancellationToken,
    ) -> Result<ConversationSummary, AppError> {
        let context = task.context(self.protection);
        if !is_ai_dispatch_allowed(policy, context.class, context.locality) {
            return Err(AppError::PolicyDenied);
        }
        let prompt = JsonPrompt {
            system: &self.system_prompt(),
            user: &self.user_prompt(),
            class: self.protection,
            max_tokens: MAX_ANSWER_TOKENS,
        };
        let (summary, _) = complete_json(db, task, prompt, |raw| self.parse(raw), cancel).await?;
        Ok(summary)
    }
}

#[cfg(test)]
mod tests;
