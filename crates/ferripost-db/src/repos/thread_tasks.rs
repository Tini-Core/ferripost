//! What Ferris suggests to do about a conversation, and what became of it.
//!
//! The mail list and the open conversation show the same answer. A suggestion
//! only counts when the mail speaks to the account's owner; a task that the
//! user keeps or drops replaces it.

use std::collections::HashMap;

use ferripost_core::mail_request::{
    AddresseeContext, AddresseeVerdict, is_forward_without_request, is_security_notification,
    task_addressee_verdict, text_before_forwarded_message,
};
use rusqlite::{Connection, params};

use super::messages::html_to_text;
use crate::Result;

/// The task of a conversation: suggested by Ferris or already in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadTaskSuggestion {
    pub message_id: i64,
    pub account_id: i64,
    pub label: String,
    pub due: Option<String>,
    /// The task is in the task list, open or done.
    pub accepted: bool,
}

/// The task of one conversation. `None` without one, and after the user
/// dismissed it.
pub fn get_thread_task_suggestion(
    db: &Connection,
    thread_key: &str,
) -> Result<Option<ThreadTaskSuggestion>> {
    let keys = [thread_key.to_owned()];
    Ok(thread_task_suggestions(db, &keys)?.remove(thread_key))
}

/// The tasks of many conversations, by thread key.
pub fn thread_task_suggestions(
    db: &Connection,
    thread_keys: &[String],
) -> Result<HashMap<String, ThreadTaskSuggestion>> {
    let keys = serde_json::to_string(thread_keys).unwrap_or_else(|_| "[]".to_owned());
    let mut found = existing_tasks(db, &keys)?;
    let mut actions = db.prepare_cached(
        "SELECT thread_key, message_id, account_id, label, due, addressed_to_me,
                to_json, cc_json, subject, account_email, own_addresses,
                account_display_name, account_name,
                text_plain, html_raw, latest_subject
         FROM (
           SELECT m.thread_key, m.id message_id, m.account_id,
                  json_extract(a.action_items_json, '$[0].title') label,
                  json_extract(a.action_items_json, '$[0].due') due,
                  a.addressed_to_me, m.to_json, m.cc_json, m.subject,
                  acc.email account_email,
                  (SELECT json_group_array(email) FROM own_addresses o
                   WHERE o.account_id = acc.id) own_addresses,
                  acc.display_name account_display_name,
                  acc.account_name, b.text_plain, b.html_raw,
                  coalesce(f.special_use, '') = '\\Sent'
                    OR lower(m.from_addr) IN (SELECT email FROM own_addresses) own_mail,
                  (SELECT l.subject FROM messages l WHERE l.thread_key = m.thread_key
                   ORDER BY l.date DESC, l.id DESC LIMIT 1) latest_subject,
                  row_number() OVER (PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) rn
           FROM ai_annotations a
           JOIN messages m ON m.id = a.message_id
           JOIN folders f ON f.id = m.folder_id
           LEFT JOIN accounts acc ON acc.id = m.account_id
           LEFT JOIN message_bodies b ON b.message_id = m.id
           WHERE m.thread_key IN (SELECT value FROM json_each(?1))
             AND json_array_length(coalesce(a.action_items_json, '[]')) > 0
         ) WHERE rn = 1 AND NOT own_mail",
    )?;
    let mut rows = actions.query(params![keys])?;
    while let Some(row) = rows.next()? {
        let thread_key: String = row.get("thread_key")?;
        if found.contains_key(&thread_key) {
            continue;
        }
        let label: Option<String> = row.get("label")?;
        let label = label.unwrap_or_default().trim().to_owned();
        let subject: Option<String> = row.get("subject")?;
        let latest: Option<String> = row.get("latest_subject")?;
        let body = body_text(row.get("text_plain")?, row.get("html_raw")?);
        if label.is_empty()
            || is_security_notification(latest.as_deref())
            || is_forward_without_request(subject.as_deref(), &body)
        {
            continue;
        }
        let account_email: Option<String> = row.get("account_email")?;
        let own: Vec<String> = serde_json::from_str(&row.get::<_, String>("own_addresses")?)?;
        let display_name: Option<String> = row.get("account_display_name")?;
        let account_name: Option<String> = row.get("account_name")?;
        let to_json: Option<String> = row.get("to_json")?;
        let cc_json: Option<String> = row.get("cc_json")?;
        let addressed_to_me: Option<bool> = row.get("addressed_to_me")?;
        let verdict = task_addressee_verdict(&AddresseeContext {
            account_email: account_email.as_deref(),
            own_addresses: &own,
            display_name: display_name.as_deref(),
            account_name: account_name.as_deref(),
            to_json: to_json.as_deref(),
            cc_json: cc_json.as_deref(),
            body: &text_before_forwarded_message(subject.as_deref(), &body),
            addressed_to_me: addressed_to_me != Some(false),
        });
        if verdict == AddresseeVerdict::Nobody {
            continue;
        }
        let suggestion = ThreadTaskSuggestion {
            message_id: row.get("message_id")?,
            account_id: row.get("account_id")?,
            label,
            due: row.get("due")?,
            accepted: false,
        };
        found.insert(thread_key, Some(suggestion));
    }
    Ok(found
        .into_iter()
        .filter_map(|(key, suggestion)| Some((key, suggestion?)))
        .collect())
}

/// A suggestion of the task list, with the mail it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSuggestion {
    pub thread_key: String,
    pub subject: String,
    pub task: ThreadTaskSuggestion,
}

/// What Ferris suggests in all conversations since `since`, newest first.
pub fn open_task_suggestions(
    db: &Connection,
    since: i64,
    limit: usize,
) -> Result<Vec<OpenSuggestion>> {
    // `subject` is that of the newest mail, as SQLite defines for max().
    let mut threads = db.prepare_cached(
        "SELECT m.thread_key, m.subject, max(m.date) newest
         FROM ai_annotations a
         CROSS JOIN messages m ON m.id = a.message_id
         JOIN folders f ON f.id = m.folder_id
         WHERE json_array_length(coalesce(a.action_items_json, '[]')) > 0
           AND m.date >= ?1
           AND coalesce(f.special_use, '') NOT IN ('\\Junk', '\\Trash', '\\Sent', '\\Drafts')
           AND NOT EXISTS (SELECT 1 FROM tasks t
                           WHERE t.source_kind = 'mail' AND t.source_id = m.id)
         GROUP BY m.thread_key ORDER BY newest DESC",
    )?;
    let threads: Vec<(String, Option<String>)> = threads
        .query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut open = Vec::new();
    // Many candidates turn out to speak to somebody else, so it goes on until
    // there are enough.
    for some in threads.chunks(limit.max(1)) {
        let keys: Vec<String> = some.iter().map(|(key, _)| key.clone()).collect();
        let mut tasks = thread_task_suggestions(db, &keys)?;
        for (thread_key, subject) in some {
            if let Some(task) = tasks.remove(thread_key).filter(|task| !task.accepted) {
                open.push(OpenSuggestion {
                    thread_key: thread_key.clone(),
                    subject: subject.clone().unwrap_or_default(),
                    task,
                });
            }
        }
        if open.len() >= limit {
            open.truncate(limit);
            break;
        }
    }
    Ok(open)
}

/// The newest task that came from each conversation; `None` for a dismissed
/// one, which also silences the suggestion.
fn existing_tasks(
    db: &Connection,
    keys: &str,
) -> Result<HashMap<String, Option<ThreadTaskSuggestion>>> {
    let mut tasks = db.prepare_cached(
        "SELECT thread_key, message_id, account_id, status, title, due_date, subject,
                text_plain, html_raw
         FROM (
           SELECT m.thread_key, m.id message_id, m.account_id, t.status, t.title, t.due_date,
                  m.subject, b.text_plain, b.html_raw,
                  row_number() OVER (PARTITION BY m.thread_key
                                     ORDER BY t.created_at DESC, t.id DESC) rn
           FROM tasks t
           JOIN messages m ON t.source_kind = 'mail' AND m.id = t.source_id
           JOIN folders f ON f.id = m.folder_id
           LEFT JOIN message_bodies b ON b.message_id = m.id
           WHERE m.thread_key IN (SELECT value FROM json_each(?1))
             AND coalesce(f.special_use, '') <> '\\Sent'
             AND lower(coalesce(m.from_addr, '')) NOT IN (SELECT email FROM own_addresses)
         ) WHERE rn = 1",
    )?;
    let mut rows = tasks.query(params![keys])?;
    let mut found = HashMap::new();
    while let Some(row) = rows.next()? {
        let subject: Option<String> = row.get("subject")?;
        let body = body_text(row.get("text_plain")?, row.get("html_raw")?);
        if is_forward_without_request(subject.as_deref(), &body) {
            continue;
        }
        let status: String = row.get("status")?;
        let task = ThreadTaskSuggestion {
            message_id: row.get("message_id")?,
            account_id: row.get("account_id")?,
            label: row.get("title")?,
            due: row.get("due_date")?,
            accepted: true,
        };
        found.insert(
            row.get("thread_key")?,
            (status != "dismissed").then_some(task),
        );
    }
    Ok(found)
}

fn body_text(plain: Option<String>, html: Option<String>) -> String {
    match plain.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => html_to_text(html.as_deref().unwrap_or_default()),
    }
}
