//! Drafts on disk, with everything the composer holds.
//!
//! The text lies in `drafts`, recipients and options as JSON beside it, added
//! files in `draft_files`. Nothing is shortened. JSON that can't be read never
//! hides the text.

use ferripost_db::{DbError, repos, repos::OutboxRecord};
use ferripost_mail::outbox::OutboxPayload;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::composer::attachments::AttachmentSource;
use crate::composer::{OutgoingAttachment, RestoredDraft};

/// A draft as it lies in the database.
#[derive(Debug)]
pub(crate) struct StoredDraft {
    pub(crate) draft: RestoredDraft,
    /// Whether recipients and subject were stored, not only the text.
    pub(crate) addressed: bool,
    /// The thread that this new mail was meant to answer.
    pub(crate) answers: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredMail {
    account_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    subject: String,
    encrypt: Option<bool>,
    forward_attachments: Vec<StoredForward>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answers: Option<String>,
}

/// A file of a forwarded mail. Its content stays with that mail.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredForward {
    attachment_id: i64,
    filename: String,
    #[serde(default = "unknown_type")]
    mime_type: String,
    #[serde(default)]
    size_bytes: u64,
}

fn unknown_type() -> String {
    "application/octet-stream".to_owned()
}

/// Stores a draft at `key` and leaves an unchanged one alone.
pub(crate) fn save(
    tx: &Connection,
    key: &str,
    draft: &RestoredDraft,
    answers: Option<&str>,
    now_ms: i64,
) -> Result<(), DbError> {
    let mut forward_attachments = Vec::new();
    let mut files = Vec::new();
    for file in &draft.attachments {
        match &file.source {
            AttachmentSource::Forward { attachment_id } => {
                forward_attachments.push(StoredForward {
                    attachment_id: *attachment_id,
                    filename: file.filename.clone(),
                    mime_type: file.mime_type.clone(),
                    size_bytes: file.size_bytes,
                });
            }
            AttachmentSource::InMemory { bytes } => files.push((
                file.key.as_str(),
                file.filename.as_str(),
                file.mime_type.as_str(),
                bytes.as_slice(),
            )),
        }
    }
    let mail = serde_json::to_string(&StoredMail {
        account_id: draft.account_id,
        from: draft.from.clone(),
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        bcc: draft.bcc.clone(),
        subject: draft.subject.clone(),
        encrypt: draft.encrypt,
        forward_attachments,
        answers: answers.map(str::to_owned),
    })?;
    let same = repos::get_draft(tx, key)?.is_some_and(|stored| {
        stored.text == draft.text_body
            && stored.html == draft.html_body
            && stored.mail_json.as_deref() == Some(&mail)
    });
    if !same {
        repos::upsert_draft(tx, key, &draft.text_body, &draft.html_body, now_ms)?;
        let name = draft.to.first().map_or("", String::as_str);
        let label = repos::is_new_mail_key(key).then_some((name, draft.subject.as_str()));
        repos::set_draft_mail(tx, key, &mail, label)?;
    }
    repos::set_draft_files(tx, key, files.into_iter())
}

pub(crate) fn load(conn: &Connection, key: &str) -> Result<Option<StoredDraft>, DbError> {
    let Some(record) = repos::get_draft(conn, key)? else {
        return Ok(None);
    };
    let mail: Option<StoredMail> = record
        .mail_json
        .and_then(|json| serde_json::from_str(&json).ok());
    let addressed = mail.is_some();
    let mail = mail.unwrap_or_default();
    let forwarded = mail.forward_attachments.into_iter().map(|file| {
        OutgoingAttachment::forward(
            format!("fwd-{}", file.attachment_id),
            file.filename,
            file.mime_type,
            file.size_bytes,
            file.attachment_id,
        )
    });
    let added = repos::draft_files(conn, key)?.into_iter().map(|file| {
        OutgoingAttachment::in_memory(file.key, file.filename, file.mime_type, file.content)
    });
    Ok(Some(StoredDraft {
        draft: RestoredDraft {
            account_id: mail.account_id,
            from: mail.from,
            to: mail.to,
            cc: mail.cc,
            bcc: mail.bcc,
            subject: if addressed {
                mail.subject
            } else {
                record.subject.unwrap_or_default()
            },
            text_body: record.text,
            html_body: record.html,
            encrypt: mail.encrypt,
            attachments: forwarded.chain(added).collect(),
        },
        addressed,
        answers: mail.answers,
    }))
}

/// Whether a stored draft answers a thread although it lies among the new
/// mails.
pub(crate) fn answers(record: &repos::DraftRecord) -> Option<String> {
    let mail: StoredMail = serde_json::from_str(record.mail_json.as_deref()?).ok()?;
    mail.answers
}

/// Where the draft of a mail lies that did not go out. No open composer writes
/// there, so its text and another draft can't overwrite each other.
pub(crate) fn unsent_key(row: &OutboxRecord) -> String {
    match &row.message_id {
        Some(id) => format!("new:{id}"),
        None => format!("new:{}-{}", row.id, row.created_at),
    }
}

/// Makes a draft of a mail that did not go out and returns its key. `None` for
/// calendar messages, which the user did not write.
pub(crate) fn put_back(
    tx: &Connection,
    row: &OutboxRecord,
    payload: &OutboxPayload,
    now_ms: i64,
) -> Result<Option<String>, DbError> {
    if payload.calendar.is_some() && payload.draft.is_none() {
        return Ok(None);
    }
    if let Some(sent) = payload.reply_to_message_id {
        repos::forget_nudge(tx, sent)?;
    }
    let key = unsent_key(row);
    let thread = payload.draft.as_ref().and_then(|d| d.thread_key.as_deref());
    save(tx, &key, &unsent(row.account_id, payload), thread, now_ms)?;
    Ok(Some(key))
}

/// The mail as the composer had it, with its files.
fn unsent(account_id: i64, payload: &OutboxPayload) -> RestoredDraft {
    let files = payload.attachments.iter().enumerate();
    let attachments = files.filter_map(|(index, file)| {
        Some(OutgoingAttachment::in_memory(
            format!("unsent-{index}"),
            file.filename.clone(),
            file.mime_type.clone(),
            file.bytes()?,
        ))
    });
    let (text_body, html_body) = match &payload.draft {
        Some(typed) => (typed.text.clone(), typed.html.clone()),
        None => (
            payload.text_body.clone(),
            payload.html_body.clone().unwrap_or_default(),
        ),
    };
    RestoredDraft {
        account_id: Some(account_id),
        from: payload.from.clone(),
        to: payload.to.clone(),
        cc: payload.cc.clone(),
        bcc: payload.bcc.clone(),
        subject: payload.subject.clone(),
        text_body,
        html_body,
        encrypt: payload.encrypt,
        attachments: attachments.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> RestoredDraft {
        RestoredDraft {
            account_id: Some(3),
            from: Some("sales@example.invalid".to_owned()),
            to: vec!["to@example.invalid".to_owned()],
            cc: vec!["cc@example.invalid".to_owned()],
            bcc: vec!["bcc@example.invalid".to_owned()],
            subject: "Plan".to_owned(),
            text_body: "long ".repeat(50_000),
            html_body: format!("<p>{}</p>", "long ".repeat(50_000)),
            encrypt: Some(false),
            attachments: vec![
                OutgoingAttachment::forward("fwd-7".into(), "a.pdf".into(), "x/y".into(), 9, 7),
                OutgoingAttachment::in_memory("k".into(), "b".into(), "x/y".into(), vec![0, 255]),
            ],
        }
    }

    fn changed_at(db: &Connection) -> i64 {
        repos::get_draft(db, "new")
            .expect("read")
            .expect("draft")
            .updated_at
    }

    #[test]
    fn a_draft_comes_back_exactly_as_it_was() {
        let db = ferripost_db::DbHandle::open_in_memory().expect("db");
        db.write_err(|tx| {
            save(tx, "new", &draft(), Some("thread-1"), 1)?;
            save(tx, "new", &draft(), Some("thread-1"), 2)?;
            assert_eq!(changed_at(tx), 1, "nothing changed");
            let stored = load(tx, "new")?.expect("stored");
            assert!(stored.draft == draft());
            assert_eq!(stored.answers.as_deref(), Some("thread-1"));
            assert!(stored.addressed);
            let record = repos::get_draft(tx, "new")?.expect("draft");
            assert_eq!(answers(&record).as_deref(), Some("thread-1"));

            let mut other = draft();
            other.attachments.pop();
            other.encrypt = None;
            save(tx, "new", &other, None, 3)?;
            assert_eq!(changed_at(tx), 3);
            assert!(load(tx, "new")?.expect("stored").draft == other);
            let record = repos::get_draft(tx, "new")?.expect("draft");
            assert_eq!(answers(&record), None);
            Ok::<_, DbError>(())
        })
        .expect("stored");
    }

    #[test]
    fn unreadable_recipients_never_hide_the_text() {
        let db = ferripost_db::DbHandle::open_in_memory().expect("db");
        db.write_err(|tx| {
            repos::upsert_draft(tx, "new", "text", "", 1)?;
            repos::set_draft_mail(tx, "new", "{\"to\": 5", Some(("", "Plan")))?;
            let stored = load(tx, "new")?.expect("stored");
            assert_eq!(stored.draft.text_body, "text");
            assert_eq!(stored.draft.subject, "Plan");
            assert!(!stored.addressed);
            Ok::<_, DbError>(())
        })
        .expect("stored");
    }

    #[test]
    fn two_mails_that_did_not_go_out_become_two_drafts() {
        let db = ferripost_db::DbHandle::open_in_memory().expect("db");
        let row = |id: i64, message_id: Option<&str>| OutboxRecord {
            id,
            account_id: 1,
            payload_json: String::new(),
            send_at: 0,
            state: repos::OutboxState::Error,
            last_error: None,
            created_at: 5,
            message_id: message_id.map(str::to_owned),
            attempts: 1,
            planned: false,
        };
        db.write_err(|tx| {
            let rows = [
                row(1, Some("<a@x>")),
                row(2, Some("<b@x>")),
                row(3, None),
                row(4, None),
            ];
            for row in &rows {
                let payload = serde_json::from_value(serde_json::json!({
                    "to": ["to@example.invalid"], "subject": "s", "textBody": row.id.to_string(),
                }))?;
                let key = put_back(tx, row, &payload, 1)?.expect("a draft");
                assert_eq!(put_back(tx, row, &payload, 2)?, Some(key), "not twice");
            }
            let mut texts: Vec<_> = repos::list_drafts(tx)?
                .into_iter()
                .map(|d| d.text)
                .collect();
            texts.sort();
            assert_eq!(texts, ["1", "2", "3", "4"]);
            Ok::<_, DbError>(())
        })
        .expect("stored");
    }
}
