//! Comprehensive tests for the typed repositories, using
//! `crate::open_in_memory()` with synthetic data only.

use crate::repos::*;

mod accounts_folders;
mod ai_state;
mod contacts_rules_tasks;
mod drafts_outbox;
mod headers_security;
mod mail_actions;
mod messages;
mod threads;

// ---------------------------------------------------------------------------
// Helpers (shared by all submodules via `use super::*`)
// ---------------------------------------------------------------------------

pub(crate) fn now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn make_account(db: &rusqlite::Connection, email: &str, name: &str) -> i64 {
    insert_account(
        db,
        &NewAccount {
            email: email.to_string(),
            account_name: name.to_string(),
            display_name: Some("Test User".to_string()),
            provider: Provider::Imap,
            credential_type: CredentialType::Password,
            imap_host: "imap.example.com".to_string(),
            imap_port: 993,
            smtp_host: "smtp.example.com".to_string(),
            smtp_port: 465,
            tls_fingerprint256: None,
            ai_enabled: true,
            color: Some("#7c7ff2".to_string()),
            signature: None,
            sync_days: None,
            created_at: now(),
        },
    )
    .expect("insert account")
}

pub(crate) fn make_folder(
    db: &rusqlite::Connection,
    account_id: i64,
    path: &str,
    role: Option<&str>,
) -> i64 {
    upsert_folder(
        db,
        &UpsertFolder {
            account_id,
            path: path.to_string(),
            delimiter: Some("/".to_string()),
            role: role.map(str::to_string),
            sync_mode: SyncMode::Full,
        },
    )
    .expect("upsert folder")
}

pub(crate) fn make_envelope(uid: i64, thread_key: &str, subject: &str, date: i64) -> EnvelopeInput {
    EnvelopeInput {
        uid,
        thread_key: thread_key.to_string(),
        subject: Some(subject.to_string()),
        from_addr: Some("alice@example.com".to_string()),
        from_name: Some("Alice".to_string()),
        to: vec![Recipient {
            name: Some("Bob".to_string()),
            address: "bob@example.com".to_string(),
        }],
        date: Some(date),
        internal_date: Some(date),
        ..Default::default()
    }
}

/// Insert an envelope and return the new message id.
pub(crate) fn insert_envelope(
    db: &rusqlite::Connection,
    account_id: i64,
    folder_id: i64,
    env: &EnvelopeInput,
) -> i64 {
    match upsert_envelope(db, account_id, folder_id, env).expect("upsert envelope") {
        EnvelopeOutcome::Inserted { message_id, .. } => message_id,
        other => panic!("expected Inserted, got {other:?}"),
    }
}

pub(crate) fn store_body(
    db: &rusqlite::Connection,
    message_id: i64,
    body: &BodyInput,
) -> crate::Result<()> {
    let tx = db.unchecked_transaction()?;
    store_body_in_tx(&tx, message_id, body)?;
    Ok(tx.commit()?)
}

pub(crate) fn make_headers(raw: &str) -> MessageHeaderDetails {
    MessageHeaderDetails {
        message_id: 1,
        raw_headers: raw.to_string(),
        raw_headers_truncated: false,
        ..Default::default()
    }
}

/// Model-style annotation input (no user override — that is a separate
/// write path via `set_user_override_category`).
pub(crate) fn annotation_input(message_id: i64, category: &str) -> AiAnnotationInput {
    AiAnnotationInput {
        message_id,
        category: category.to_string(),
        priority: 3,
        summary: Some("Summary".to_string()),
        action_items_json: None,
        needs_reply: false,
        confidence: Some(0.9),
        model: Some("test-model".to_string()),
        prompt_version: 1,
        input_tokens: Some(100),
        output_tokens: Some(50),
        cost_usd: Some(0.01),
        addressed_to_me: true,
        created_at: now(),
    }
}
