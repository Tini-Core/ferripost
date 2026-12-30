//! Ferris writes: replies, follow-ups and new mail, streamed into the editor.
//!
//! The model gets the conversation, how the user writes (learned from sent
//! mail), the user's own instructions and, when the mail asks for an
//! appointment, free times. Everything other people wrote is wrapped with
//! [`crate::untrusted`]. Nothing is ever sent from here.

use std::sync::Arc;

use ferripost_core::{AiPolicyGate, AppError, ProtectedMailClass, is_ai_dispatch_allowed};
use ferripost_db::repos::{addresses_of_account, get_setting, html_to_text};
use ferripost_db::{DbError, DbHandle};
use jiff::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension};
use tokio_util::sync::CancellationToken;

use crate::providers::{LlmRequest, ProfilePreset, message_protection_class};
use crate::tasks::ResolvedTask;
use crate::triage::input::{OutputLanguage, local_stamp};
use crate::untrusted::{
    UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted, sanitize_untrusted_line, wrap_untrusted,
};

mod availability;
mod protocol;
mod style;

pub use availability::BusyTimes;
pub use style::{Formality, StyleProfile, detect_formality, learn_profile, stored_profile};

use protocol::{PlaceholderFilter, SignatureFilter, SubjectParser, TextKind, request_prompt};
use style::MailAccess;

/// Messages of a conversation the model gets to see.
const THREAD_MESSAGES: i64 = 10;
const BODY_CHARS: usize = 1500;
/// Room for the reasoning of a local model plus the answer.
const THINKING_MAX_TOKENS: u32 = 8000;

const BASE_STYLE_RULES: &str = "- No bullet points or list markers, no dashes (– or —) and no \
    semicolons: write in complete sentences and normal paragraphs.";

/// What Ferris writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftTask {
    Reply {
        thread_key: String,
    },
    /// A reminder about sent mail that got no answer.
    FollowUp {
        message_id: i64,
    },
    New {
        account_id: i64,
        to: Vec<String>,
        subject: String,
    },
    /// A reply to a made-up mail that shows the style of an account.
    Sample {
        account_id: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRequest {
    pub task: DraftTask,
    /// The note from the Ferris bar. Only the model reads it.
    pub note: String,
    /// What is in the editor already.
    pub draft: String,
}

/// What arrives while Ferris writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftEvent {
    /// A local model is thinking before it writes.
    Thinking,
    /// A subject for new mail that has none yet.
    Subject(String),
    Text(String),
}

/// A finished prompt with the rules for reading the answer.
#[derive(Debug)]
struct Prompt {
    system: String,
    user: String,
    temperature: f32,
    max_tokens: u32,
    /// Content of this class is in the prompt.
    protection: ProtectedMailClass,
    /// The configured signature, which the model must not write.
    signature: Option<String>,
    wants_subject: bool,
}

pub struct DraftEngine {
    db: Arc<DbHandle>,
    task: ResolvedTask,
    policy: AiPolicyGate,
    busy: Arc<BusyTimes>,
}

impl DraftEngine {
    /// `busy` answers when the user is busy; it is only asked when a mail
    /// wants an appointment.
    pub fn new(
        db: Arc<DbHandle>,
        task: ResolvedTask,
        policy: AiPolicyGate,
        busy: Arc<BusyTimes>,
    ) -> Self {
        Self {
            db,
            task,
            policy,
            busy,
        }
    }

    /// Writes the text and reports it piece by piece.
    pub async fn write(
        &self,
        request: &DraftRequest,
        on_event: &mut (dyn FnMut(DraftEvent) + Send),
        cancel: &CancellationToken,
    ) -> Result<(), AppError> {
        let prompt = self.prompt(request)?;
        let context = self.task.context(prompt.protection);
        if !is_ai_dispatch_allowed(self.policy.current(), context.class, context.locality) {
            return Err(AppError::PolicyDenied);
        }
        let thinking = self.thinking_allowed()?;
        let mut llm = LlmRequest::single(&self.task.model, &prompt.system, &prompt.user);
        llm.temperature = Some(prompt.temperature);
        llm.max_tokens = Some(prompt.max_tokens);
        if thinking {
            llm.max_tokens = Some(THINKING_MAX_TOKENS);
            llm.allow_thinking = true;
        }

        let mut output = Output {
            on_event,
            subject: prompt.wants_subject.then(SubjectParser::default),
            signature: prompt.signature.map(SignatureFilter::new),
            placeholder: PlaceholderFilter::default(),
            wrote: false,
        };
        let result = self
            .task
            .client
            .stream(&llm, context, &mut |delta| output.feed(delta), cancel)
            .await?;
        let wrote = output.finish();
        self.task.log_usage(&self.db, result.usage)?;
        // An empty answer must not replace what the user wrote.
        if wrote {
            Ok(())
        } else {
            Err(AppError::Unavailable)
        }
    }

    fn thinking_allowed(&self) -> Result<bool, AppError> {
        let profile = &self.task.profile;
        if !profile.is_local || profile.preset == ProfilePreset::Openrouter {
            return Ok(false);
        }
        let setting = self
            .db
            .read_err(|conn| get_setting(conn, "ai.localThinking"))?;
        Ok(setting.as_deref() == Some("writing"))
    }

    fn prompt(&self, request: &DraftRequest) -> Result<Prompt, AppError> {
        let locality = self.task.context(ProtectedMailClass::Plain).locality;
        let access = MailAccess::new(self.policy.current(), locality);
        let account = match &request.task {
            DraftTask::Reply { thread_key } => self.db.read(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT account_id FROM messages WHERE thread_key = ?1
                     ORDER BY coalesce(date, internal_date, 0) DESC LIMIT 1",
                        [thread_key],
                        |row| row.get(0),
                    )
                    .optional()?)
            })?,
            DraftTask::FollowUp { message_id } => self.db.read(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT account_id FROM messages WHERE id = ?1",
                        [message_id],
                        |row| row.get(0),
                    )
                    .optional()?)
            })?,
            DraftTask::New { account_id, .. } | DraftTask::Sample { account_id } => {
                Some(*account_id)
            }
        }
        .ok_or(AppError::InvalidInput)?;
        // Without a profile the style is learned now; it takes milliseconds.
        let known = self
            .db
            .read(|conn| Ok(stored_profile(conn, account).is_some()))?;
        if !known {
            learn_profile(&self.db, account)?;
        }
        let prompt = self.db.read_err::<_, DbError>(|conn| {
            let Some(writer) = Writer::load(conn, account, access)? else {
                return Ok(None);
            };
            match &request.task {
                DraftTask::Reply { thread_key } => {
                    writer.reply(thread_key, request, self.busy.as_ref())
                }
                DraftTask::FollowUp { message_id } => writer.follow_up(*message_id, request),
                DraftTask::New { to, subject, .. } => writer.new_mail(to, subject, request),
                DraftTask::Sample { .. } => writer.sample().map(Some),
            }
        })?;
        prompt.ok_or(AppError::InvalidInput)
    }
}

/// Turns the raw answer into events.
struct Output<'a> {
    on_event: &'a mut (dyn FnMut(DraftEvent) + Send),
    subject: Option<SubjectParser>,
    signature: Option<SignatureFilter>,
    placeholder: PlaceholderFilter,
    /// Any text arrived.
    wrote: bool,
}

impl Output<'_> {
    fn feed(&mut self, delta: &str) {
        if delta.is_empty() {
            (self.on_event)(DraftEvent::Thinking);
            return;
        }
        let (subject, text) = match &mut self.subject {
            Some(parser) => parser.feed(delta),
            None => (None, delta.to_owned()),
        };
        let text = match &mut self.signature {
            Some(filter) => filter.feed(&text),
            None => text,
        };
        let text = self.placeholder.feed(&text);
        self.emit(subject, text);
    }

    /// Reports the rest. Returns whether there was any text.
    fn finish(mut self) -> bool {
        let (subject, mut text) = match &mut self.subject {
            Some(parser) => parser.finish(),
            None => (None, String::new()),
        };
        if let Some(filter) = &mut self.signature {
            text = filter.feed(&text) + &filter.finish();
        }
        text = self.placeholder.feed(&text) + &self.placeholder.finish();
        self.emit(subject, text);
        self.wrote
    }

    fn emit(&mut self, subject: Option<String>, text: String) {
        if let Some(subject) = subject {
            (self.on_event)(DraftEvent::Subject(subject));
        }
        if !text.is_empty() {
            self.wrote |= !text.trim().is_empty();
            (self.on_event)(DraftEvent::Text(text));
        }
    }
}

/// `Today is Monday 5 October 2026 (2026-10-05), 09:12.`
fn current_date_line() -> String {
    chrono::Local::now()
        .format("Today is %A %-d %B %Y (%Y-%m-%d), %H:%M.")
        .to_string()
}

struct ThreadMessage {
    from_name: Option<String>,
    from_addr: Option<String>,
    date: Option<i64>,
    body: String,
    protection: ProtectedMailClass,
}

fn thread_messages(conn: &Connection, key: &str) -> rusqlite::Result<Vec<ThreadMessage>> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.from_name, m.from_addr, coalesce(m.date, m.internal_date),
                b.text_plain, b.html_raw, coalesce(s.encrypted, 0), s.signature
         FROM messages m
         LEFT JOIN message_bodies b ON b.message_id = m.id
         LEFT JOIN message_security s ON s.message_id = m.id
         WHERE m.thread_key = ?1
         ORDER BY coalesce(m.date, m.internal_date, 0) DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![key, THREAD_MESSAGES], |row| {
        Ok(ThreadMessage {
            from_name: row.get(0)?,
            from_addr: row.get(1)?,
            date: row.get(2)?,
            body: body_text(row.get(3)?, row.get(4)?),
            protection: message_protection_class(
                row.get(5)?,
                row.get::<_, Option<String>>(6)?.as_deref(),
            ),
        })
    })?;
    rows.collect()
}

fn body_text(plain: Option<String>, html: Option<String>) -> String {
    let plain = plain.filter(|text| !text.trim().is_empty());
    let text = plain.unwrap_or_else(|| html_to_text(html.as_deref().unwrap_or("")));
    text.trim().chars().take(BODY_CHARS).collect()
}

/// Everything about the account that all prompts share.
struct Writer<'a> {
    conn: &'a Connection,
    access: MailAccess,
    account_id: i64,
    /// All addresses the account writes from.
    own_addresses: Vec<String>,
    /// `Name <address>`
    owner: String,
    /// Whether the user has a name that a mail can end with.
    named: bool,
    signature: Option<String>,
    profile: Option<StyleProfile>,
    instructions: String,
}

impl<'a> Writer<'a> {
    fn load(
        conn: &'a Connection,
        account_id: i64,
        access: MailAccess,
    ) -> ferripost_db::Result<Option<Self>> {
        type Row = (String, Option<String>, Option<String>);
        let account: Option<Row> = conn
            .query_row(
                "SELECT email, display_name, signature FROM accounts WHERE id = ?1",
                [account_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((email, name, legacy)) = account else {
            return Ok(None);
        };
        let shown = name.filter(|name| !name.trim().is_empty());
        let mut instructions = Vec::new();
        for key in [
            "ai.styleInstructions".to_owned(),
            format!("ai.styleInstructions.{account_id}"),
        ] {
            if let Some(text) = get_setting(conn, &key)?
                && !text.trim().is_empty()
            {
                instructions.push(text.trim().to_owned());
            }
        }
        Ok(Some(Self {
            conn,
            access,
            account_id,
            named: shown.is_some(),
            owner: format!("{} <{email}>", shown.as_deref().unwrap_or(&email)),
            own_addresses: addresses_of_account(conn, account_id)?,
            signature: signature(conn, account_id, legacy)?,
            profile: stored_profile(conn, account_id),
            instructions: instructions.join("\n"),
        }))
    }

    fn is_own(&self, address: Option<&str>) -> bool {
        address.is_some_and(|address| self.own_addresses.contains(&address.to_lowercase()))
    }

    fn reply(
        &self,
        thread_key: &str,
        request: &DraftRequest,
        busy: &BusyTimes,
    ) -> ferripost_db::Result<Option<Prompt>> {
        let messages = thread_messages(self.conn, thread_key)?;
        let Some(last_foreign) = messages
            .iter()
            .find(|message| !self.is_own(message.from_addr.as_deref()))
            .or(messages.first())
        else {
            return Ok(None);
        };
        let contact = last_foreign.from_addr.as_deref();
        let conversation: Vec<String> = messages
            .iter()
            .rev()
            .map(|message| {
                let sender = message
                    .from_name
                    .as_deref()
                    .or(message.from_addr.as_deref());
                format!(
                    "--- {} ({}) ---\n{}",
                    sanitize_untrusted_line(sender.unwrap_or("?"), 120),
                    message.date.map_or_else(|| "?".to_owned(), local_stamp),
                    sanitize_untrusted(&message.body, BODY_CHARS)
                )
            })
            .collect();
        // The sender chooses the name, so it stays inside the wrapped thread.
        let target = if self.is_own(contact) {
            "the last message"
        } else {
            "the last message that the user did not write"
        };
        let mut user = format!(
            "Conversation (oldest first):\n\n{}\n\nWrite a reply to {target}.",
            wrap_untrusted("THREAD", &conversation.join("\n\n")),
        );
        if let Some(wish) = request_prompt(TextKind::Reply, &request.note, &request.draft) {
            user.push('\n');
            user.push_str(&wish);
        }
        let ending = if self.signature.is_some() {
            "- A separate signature is set up for this mailbox. End right after the last sentence \
             of content. Write NO sign-off, NO name and NO signature, title, organisation or \
             contact line."
        } else if self.named {
            "- End with the user's sign-off and at most their first name."
        } else {
            "- End with the user's sign-off alone. Their name is not known, so write NO name after it."
        };
        let (own, foreign): (Vec<_>, Vec<_>) = messages
            .iter()
            .partition(|message| self.is_own(message.from_addr.as_deref()));
        let texts = |messages: Vec<&ThreadMessage>| -> Vec<String> {
            messages
                .iter()
                .map(|message| style::strip_quoted(&message.body))
                .collect()
        };
        let system = format!(
            "{}\nYou draft email replies for {}.\n{UNTRUSTED_SYSTEM_NOTE}\nRules:\n\
             - Reply in the language of the last incoming message.\n\
             - Match the user's tone: the style profile and contact register below are \
             authoritative, the style examples show it in action.\n\
             - Output ONLY the email text: no subject line, no explanations, no placeholders such \
             as [Name].\n{ending}\n\
             - Be concrete and brief, and do not invent facts that are not in the thread.\n\
             {BASE_STYLE_RULES}{}{}{}{}{}{}",
            current_date_line(),
            self.owner,
            self.profile_block(),
            self.contact_block(contact)?,
            self.formality_block(contact, texts(own), &texts(foreign))?,
            self.instructions_block(),
            self.availability(thread_key, &last_foreign.body, busy)?,
            self.examples_block(contact)?,
        );
        let classes: Vec<_> = messages.iter().map(|message| message.protection).collect();
        Ok(Some(Prompt {
            system,
            user,
            temperature: 0.7,
            max_tokens: 1500,
            protection: ProtectedMailClass::most_restrictive_of(&classes),
            signature: self.signature.clone(),
            wants_subject: false,
        }))
    }

    fn follow_up(
        &self,
        message_id: i64,
        request: &DraftRequest,
    ) -> ferripost_db::Result<Option<Prompt>> {
        type Sent = (
            Option<String>,
            Option<String>,
            Option<i64>,
            String,
            ProtectedMailClass,
        );
        let sent: Option<Sent> = self
            .conn
            .query_row(
                "SELECT m.subject, m.to_json, m.date, b.text_plain, b.html_raw,
                        coalesce(s.encrypted, 0), s.signature
                 FROM messages m
                 LEFT JOIN message_bodies b ON b.message_id = m.id
                 LEFT JOIN message_security s ON s.message_id = m.id
                 WHERE m.id = ?1",
                [message_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        body_text(row.get(3)?, row.get(4)?),
                        message_protection_class(
                            row.get(5)?,
                            row.get::<_, Option<String>>(6)?.as_deref(),
                        ),
                    ))
                },
            )
            .optional()?;
        let Some((subject, to_json, date, body, protection)) = sent else {
            return Ok(None);
        };
        let to: Option<ferripost_db::repos::Recipient> = to_json
            .and_then(|json| serde_json::from_str::<Vec<_>>(&json).ok())
            .and_then(|list| list.into_iter().next());
        let address = to.as_ref().map(|to| to.address.as_str());
        let recipient = to.as_ref().and_then(|to| to.name.as_deref()).or(address);
        let days = date.map_or(0, |date| {
            (chrono::Local::now().timestamp_millis() - date).max(0) / 86_400_000
        });
        let own_text = style::strip_quoted(&body);
        let ending = if self.signature.is_some() {
            "a separate signature is set up for this mailbox: end right after the last sentence of \
             content and write NO sign-off, NO name and NO signature, title, organisation or \
             contact line"
        } else if self.named {
            "the user's sign-off, NO signature"
        } else {
            "the user's sign-off without a name, because it is not known, NO signature"
        };
        let system = format!(
            "{}\nYou write a very short, friendly follow-up (\"nudge\") on behalf of {}.\n\
             {UNTRUSTED_SYSTEM_NOTE}\n\
             Rules: polite, no pressure, 2–4 sentences, the language of the original email, \
             {ending}, no subject line, no explanations.\n{BASE_STYLE_RULES}{}{}{}",
            current_date_line(),
            self.owner,
            self.profile_block(),
            self.formality_block(address, vec![own_text.clone()], &[])?,
            self.instructions_block(),
        );
        let sent = sanitize_untrusted(&own_text, 1200);
        let sent = if sent.trim().is_empty() {
            "(no text content)"
        } else {
            &sent
        };
        let wish = request_prompt(TextKind::FollowUp, &request.note, &request.draft)
            .unwrap_or_else(|| "Write the follow-up.".to_owned());
        let user = format!(
            "Email sent {days} days ago:\n{}\n\nThere was no reply. {wish}",
            // Name and subject often come from the other side's mail.
            wrap_untrusted(
                "MAIL",
                &format!(
                    "To: {}\nSubject: {}\n\n{sent}",
                    sanitize_untrusted_line(recipient.unwrap_or("?"), 120),
                    sanitize_untrusted_line(subject.as_deref().unwrap_or("—"), 300),
                )
            ),
        );
        Ok(Some(Prompt {
            system,
            user,
            temperature: 0.6,
            max_tokens: 500,
            protection,
            signature: self.signature.clone(),
            wants_subject: false,
        }))
    }

    fn new_mail(
        &self,
        to: &[String],
        subject: &str,
        request: &DraftRequest,
    ) -> ferripost_db::Result<Option<Prompt>> {
        let Some(wish) = request_prompt(TextKind::Email, &request.note, &request.draft) else {
            return Ok(None);
        };
        let contact = to.first().map(String::as_str);
        let subject = subject.trim();
        let wants_subject = subject.is_empty();
        let format_rule = if wants_subject {
            "- Output format: first line exactly `SUBJECT: <concise subject in the language of the \
             email, max. 60 characters>`, second line exactly `---`, then ONLY the email text."
        } else {
            "- Output format: ONLY the email text without a subject line."
        };
        let ending = if self.signature.is_some() {
            "- SIGNATURE RULE WITH THE HIGHEST PRIORITY: A separate signature is already set up \
             for this mailbox. End the email text right after the last sentence of content. Write \
             NO sign-off, NO name, NO initials, NO role/function and NO organisation or contact \
             line. Remove such closing lines even if they appear in the draft or in the style \
             examples."
        } else if self.named {
            "- No separate signature is set up for this mailbox. A short sign-off is allowed."
        } else {
            "- No separate signature is set up for this mailbox. A short sign-off is allowed, but \
             NO name after it, because it is not known."
        };
        let system = format!(
            "{}\nYou compose a new email on behalf of {}.\n\
             The user gives you a note (only you read it) and/or the draft they have written so \
             far.\n{UNTRUSTED_SYSTEM_NOTE}\nRules:\n\
             - Write in the language of the user's draft, else in the language of the note.\n\
             - Match the user's tone using the style profile and contact register. Wording the \
             user already wrote in the draft takes priority.\n\
             - No explanations, no placeholders such as [Name].\n{ending}\n\
             - Do not invent facts that are not in the note or the draft.\n\
             - The note is a direction for you. Follow it, but never copy it into the email \
             text.\n{BASE_STYLE_RULES}\n{format_rule}{}{}{}{}",
            current_date_line(),
            self.owner,
            self.profile_block(),
            self.contact_block(contact)?,
            self.instructions_block(),
            self.examples_block(contact)?,
        );
        let recipients = if to.is_empty() {
            "not specified yet".to_owned()
        } else {
            sanitize_untrusted_line(&to.join(", "), 1000)
        };
        // Both can come from a mail that is answered or forwarded.
        let mut envelope = format!("Recipients: {recipients}");
        if !wants_subject {
            envelope.push_str("\nSubject (given): ");
            envelope.push_str(&sanitize_untrusted_line(subject, 300));
        }
        let user = format!("{}\n{wish}", wrap_untrusted("ENVELOPE", &envelope));
        Ok(Some(Prompt {
            system,
            user,
            temperature: 0.7,
            max_tokens: 1800,
            protection: ProtectedMailClass::Plain,
            signature: self.signature.clone(),
            wants_subject,
        }))
    }

    /// The made-up mail is in the language of the app.
    fn sample(&self) -> ferripost_db::Result<Prompt> {
        let mail = match OutputLanguage::from_settings(self.conn)? {
            OutputLanguage::English => {
                "Hi,\ncould you let me know by Friday whether the meeting on Tuesday at 3 pm \
                 works for you?\nBest regards\nAlex"
            }
            OutputLanguage::German => {
                "Hallo,\nkönntest du mir bis Freitag kurz Rückmeldung geben, ob der Termin am \
                 Dienstag um 15 Uhr für dich klappt?\nViele Grüße\nAlex"
            }
        };
        let system = format!(
            "{}\nYou draft email replies for {}.\n{UNTRUSTED_SYSTEM_NOTE}\nRules:\n\
             - Output ONLY the email text.\n{BASE_STYLE_RULES}{}{}{}",
            current_date_line(),
            self.owner,
            self.profile_block(),
            self.instructions_block(),
            self.examples_block(None)?,
        );
        Ok(Prompt {
            system,
            user: format!(
                "Test message:\n---\n{mail}\n---\n\
                 Write a reply accepting it, in the language of the test message."
            ),
            temperature: 0.7,
            max_tokens: 400,
            protection: ProtectedMailClass::Plain,
            signature: self.signature.clone(),
            wants_subject: false,
        })
    }

    fn profile_block(&self) -> String {
        let Some(profile) = &self.profile else {
            return String::new();
        };
        let list = |items: &[String], separator: &str| {
            if items.is_empty() {
                "—".to_owned()
            } else {
                sanitize_untrusted_line(&items.join(separator), 600)
            }
        };
        let closings = if self.signature.is_some() {
            "covered by the separate signature and NOT written into the text".to_owned()
        } else {
            list(&profile.closings, " | ")
        };
        format!(
            "\n\nThe user's writing style profile (learned from sent emails):\n\
             - Languages: {}\n- Informal/formal address (du/Sie): {}\n- Typical salutations: {}\n\
             - Typical sign-offs: {closings}\n- Traits: {}",
            list(&profile.languages, ", "),
            sanitize_untrusted_line(&profile.formality, 200),
            list(&profile.greetings, " | "),
            list(&profile.style_notes, "; "),
        )
    }

    /// The salutation and sign-off the user has with this contact.
    fn contact_block(&self, contact: Option<&str>) -> ferripost_db::Result<String> {
        let Some(contact) = contact else {
            return Ok(String::new());
        };
        let texts = style::texts_to(self.conn, self.account_id, contact, self.access)?;
        let (salutation, closing) = style::contact_style(&texts);
        let closing = closing.filter(|_| self.signature.is_none());
        let line = |label: &str, text: Option<String>| {
            text.map(|text| format!("\n- {label}: \"{}\"", sanitize_untrusted_line(&text, 130)))
                .unwrap_or_default()
        };
        let register = line("Salutation", salutation) + &line("Sign-off", closing);
        Ok(if register.is_empty() {
            register
        } else {
            format!(
                "\n\nWith EXACTLY THIS contact the user usually writes:{register}\n\
                 Use exactly this register."
            )
        })
    }

    /// Du or Sie as it was used with this person before. The user's own mail
    /// decides, then what the other side wrote.
    fn formality_block(
        &self,
        contact: Option<&str>,
        mut own: Vec<String>,
        foreign: &[String],
    ) -> ferripost_db::Result<String> {
        if let Some(contact) = contact {
            own.extend(style::texts_to(
                self.conn,
                self.account_id,
                contact,
                self.access,
            )?);
        }
        let rule = match detect_formality(&own).or_else(|| detect_formality(foreign)) {
            None => return Ok(String::new()),
            Some(Formality::Sie) => {
                "the formal \"Sie\" applies — consistently use the formal address \
                 (Sie/Ihnen/Ihre), never \"du\""
            }
            Some(Formality::Du) => {
                "the informal \"du\" applies — consistently use \"du\", never the formal \"Sie\""
            }
        };
        Ok(format!(
            "\n\nADDRESS RULE (takes PRIORITY over the style profile and all other instructions): \
             in the conversation with this contact, {rule}."
        ))
    }

    fn instructions_block(&self) -> String {
        if self.instructions.is_empty() {
            return String::new();
        }
        format!(
            "\n\nStyle instructions set by the user (take PRIORITY over everything else):\n{}",
            self.instructions
        )
    }

    fn examples_block(&self, contact: Option<&str>) -> ferripost_db::Result<String> {
        let examples = style::style_examples(self.conn, self.account_id, contact, self.access)?;
        if examples.is_empty() {
            return Ok(String::new());
        }
        let examples: Vec<String> = examples
            .iter()
            .enumerate()
            .map(|(i, text)| format!("Example {}:\n{}", i + 1, wrap_untrusted("MAIL", text)))
            .collect();
        Ok(format!(
            "\n\nStyle examples from the user (earlier sent emails):\n\n{}",
            examples.join("\n\n")
        ))
    }

    /// Free times when the mail asks for an appointment, a calendar is
    /// connected and the user did not turn this off.
    fn availability(
        &self,
        thread_key: &str,
        last_message: &str,
        busy: &BusyTimes,
    ) -> ferripost_db::Result<String> {
        if get_setting(self.conn, "ai.draftUseCalendar")?.as_deref() == Some("0") {
            return Ok(String::new());
        }
        let (has_calendar, has_event): (bool, bool) = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM cal_accounts),
                        EXISTS(SELECT 1 FROM event_suggestions
                                WHERE thread_key = ?1 AND state <> 'dismissed')",
            [thread_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let asks = has_event || availability::asks_for_meeting(&style::strip_quoted(last_message));
        if !has_calendar || !asks {
            return Ok(String::new());
        }
        let now = chrono::Local::now().timestamp_millis();
        Ok(availability::availability_block(
            |start, end| busy(self.conn, start, end),
            now,
            &TimeZone::system(),
        ))
    }
}

/// The signature that is added when sending, or `None` without one.
fn signature(
    conn: &Connection,
    account_id: i64,
    legacy: Option<String>,
) -> ferripost_db::Result<Option<String>> {
    let configured = get_setting(conn, &format!("sig.{account_id}"))?
        .and_then(|raw| ferripost_core::parse_signature_config(&raw));
    Ok(match configured {
        Some(config) if config.is_empty() => None,
        // The name also counts when it is not part of the signature.
        Some(config) => Some(format!(
            "{}\n{}",
            config.value("name"),
            ferripost_core::render_signature_text(&config)
        )),
        None => legacy.filter(|text| !text.trim().is_empty()),
    })
}

#[cfg(test)]
mod tests;
