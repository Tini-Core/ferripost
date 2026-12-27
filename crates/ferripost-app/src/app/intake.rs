//! From the mail server to the reader: fetches whole messages, opens PGP and
//! S/MIME, stores text, headers, attachments and invitations, and runs the
//! user's rules.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use ferripost_ai::rules::RulesEngine;
use ferripost_core::{AppError, AppEvent, MessageId, contained};
use ferripost_db::repos::{self, MessageHeaderDetails, Recipient};
use ferripost_mail::imap::{ImapSession, ImapTlsMode, WireImapSession, probe_loopback_tls_mode};
use ferripost_mail::mime::{
    ParsedAddress, RichMimeParser, RichParsedMessage, is_visible_attachment, raw_header_block,
};
use ferripost_security::InlineImage;
use ferripost_security::mail_security::{IncomingSecurity, SecureMail, parse_secure_mail};
use ferripost_security::security_types::{
    DecryptionStatus, MailSecurityVerdict, SecurityFormat, SignatureStatus,
};
use ferripost_security::smime::chain::MacOsTrustRoots;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tokio_util::sync::CancellationToken;

use super::background::network::resolve_imap_config;
use super::services::LiveAppServices;

/// Longer header blocks are cut and then no longer count as verified.
const MAX_RAW_HEADER_BYTES: usize = 512 * 1024;
/// Larger inline images stay hidden.
const MAX_INLINE_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Mail connections for what the user is waiting for. Background sync has its
/// own, so opening a mail never queues behind it.
#[derive(Default)]
pub(crate) struct MailSessions {
    open: Mutex<HashMap<i64, Arc<dyn ImapSession>>>,
    /// How local bridges speak TLS; found out once per account.
    tls_modes: Mutex<HashMap<i64, ImapTlsMode>>,
}

impl MailSessions {
    /// A new connection with current credentials.
    pub(crate) async fn connect(
        &self,
        services: &LiveAppServices,
        account: &repos::AccountRecord,
        cancel: &CancellationToken,
    ) -> Result<Arc<dyn ImapSession>, AppError> {
        services
            .oauth
            .refresh(account)
            .await
            .map_err(|error| match error {
                AppError::PolicyDenied => ferripost_mail::imap::sign_in_rejected(),
                error => error,
            })?;
        let mode = self.tls_mode(account, cancel).await;
        let config = resolve_imap_config(services, account, mode)?;
        Ok(Arc::new(WireImapSession::new(config)))
    }

    async fn tls_mode(
        &self,
        account: &repos::AccountRecord,
        cancel: &CancellationToken,
    ) -> Option<ImapTlsMode> {
        if !ferripost_core::is_loopback_host(&account.imap_host) {
            return None;
        }
        let known = lock(&self.tls_modes).get(&account.id).copied();
        if known.is_some() {
            return known;
        }
        let port = u16::try_from(account.imap_port).ok()?;
        let timeout = ferripost_mail::imap::IMAP_CONNECT_TIMEOUT;
        let mode = probe_loopback_tls_mode(&account.imap_host, port, timeout, cancel).await;
        lock(&self.tls_modes).insert(account.id, mode);
        Some(mode)
    }

    /// Closes the connections, for example after an account changed.
    pub(crate) fn reset(&self) {
        lock(&self.open).clear();
        lock(&self.tls_modes).clear();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a message lies on the server.
struct MailLocation {
    account_id: i64,
    path: String,
    uid: u32,
    uid_validity: Option<i64>,
}

fn locate(services: &LiveAppServices, message_id: i64) -> Result<MailLocation, AppError> {
    services
        .db()
        .read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT m.account_id, f.path, m.uid, f.uidvalidity
                 FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
                    [message_id],
                    |row| {
                        Ok(MailLocation {
                            account_id: row.get(0)?,
                            path: row.get(1)?,
                            uid: row.get(2)?,
                            uid_validity: row.get(3)?,
                        })
                    },
                )
                .optional()?)
        })?
        .ok_or(AppError::InvalidInput)
}

/// Fetches a whole message for the user. A connection that went stale is
/// replaced once.
pub(crate) async fn fetch_raw_mail(
    services: &LiveAppServices,
    message_id: i64,
) -> Result<Vec<u8>, AppError> {
    let mail = locate(services, message_id)?;
    let account = services
        .db()
        .read_err::<_, ferripost_db::DbError>(|conn| repos::get_account(conn, mail.account_id))?
        .ok_or(AppError::InvalidInput)?;
    let sessions = services.mail_sessions();
    let cancel = CancellationToken::new();
    let reused = lock(&sessions.open).get(&account.id).cloned();
    if let Some(session) = reused
        && let Ok(raw) = fetch_from(session.as_ref(), &mail, &cancel).await
    {
        return Ok(raw);
    }
    let session = sessions.connect(services, &account, &cancel).await?;
    let raw = fetch_from(session.as_ref(), &mail, &cancel).await?;
    lock(&sessions.open).insert(account.id, session);
    Ok(raw)
}

/// Fetches a whole message on a connection of the caller.
pub(crate) async fn fetch_raw_mail_on(
    services: &LiveAppServices,
    session: &dyn ImapSession,
    message_id: i64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, AppError> {
    fetch_from(session, &locate(services, message_id)?, cancel).await
}

/// The mail behind its encryption, or the mail itself.
pub(crate) fn decrypted(services: &LiveAppServices, raw: &[u8]) -> Vec<u8> {
    open_secure(services, raw, false).source
}

async fn fetch_from(
    session: &dyn ImapSession,
    mail: &MailLocation,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, AppError> {
    // After a mailbox was rebuilt the UID belongs to another message.
    let current = session.current_uidvalidity(&mail.path, cancel).await?;
    if mail
        .uid_validity
        .is_some_and(|known| u64::try_from(known) != Ok(current))
    {
        return Err(AppError::Unavailable);
    }
    session.fetch_raw(&mail.path, mail.uid, cancel).await
}

/// Decrypts and verifies a raw message. What cannot be opened comes back as
/// it was, with a verdict that says so.
fn open_secure(services: &LiveAppServices, raw: &[u8], sender_verified: bool) -> SecureMail {
    parse_secure_mail(
        raw,
        &IncomingSecurity {
            pgp_store: services.pgp_key_store().as_ref(),
            vault: services.vault().as_ref(),
            cert_store: services.cert_store().as_ref(),
            trust_roots: &MacOsTrustRoots,
            sender_domain_verified: sender_verified,
            now: SystemTime::now(),
        },
    )
}

fn recipients(addresses: &[ParsedAddress]) -> String {
    let list: Vec<Recipient> = addresses
        .iter()
        .map(|address| Recipient {
            name: address.name.clone(),
            address: address.address.clone(),
        })
        .collect();
    repos::recipients_json(&list)
}

fn header_details(
    raw: &[u8],
    outer: &RichParsedMessage,
    message_id: i64,
    now: i64,
) -> MessageHeaderDetails {
    let block = raw_header_block(raw);
    let kept = &block[..block.len().min(MAX_RAW_HEADER_BYTES)];
    MessageHeaderDetails {
        message_id,
        from_json: recipients(outer.from.as_slice()),
        sender_json: recipients(outer.sender.as_slice()),
        to_json: recipients(&outer.to),
        cc_json: recipients(&outer.cc),
        bcc_json: recipients(&outer.bcc),
        reply_to_json: recipients(&outer.reply_to),
        // Headers are ASCII; other bytes keep their value (Latin-1).
        raw_headers: kept.iter().map(|byte| char::from(*byte)).collect(),
        raw_headers_truncated: block.len() > kept.len(),
        fetched_at: now,
    }
}

/// Stores a fetched message and applies the rules that need no AI. A mail
/// that crashes the reading of it fails like any other.
pub(crate) fn store_raw_mail(
    services: &LiveAppServices,
    message_id: i64,
    raw: &[u8],
) -> Result<(), AppError> {
    contained(|| read_and_store(services, message_id, raw)).unwrap_or(Err(AppError::Unavailable))
}

fn read_and_store(services: &LiveAppServices, message_id: i64, raw: &[u8]) -> Result<(), AppError> {
    let now = chrono::Utc::now().timestamp_millis();
    let outer = RichMimeParser::new().parse_rich(raw);
    let headers = header_details(raw, &outer, message_id, now);
    let sender_verified = services.db().read_err::<_, ferripost_db::DbError>(|conn| {
        let mail: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT account_id, from_addr FROM messages WHERE id = ?1",
                [message_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((account_id, from)) = mail else {
            return Ok(false);
        };
        let trusted = repos::own_authserv_ids(conn, account_id)?;
        let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();
        Ok(repos::is_sender_domain_verified(
            &headers,
            from.as_deref(),
            &trusted,
        ))
    })?;
    let secure = open_secure(services, raw, sender_verified);
    let parsed = if secure.source == raw {
        outer
    } else {
        RichMimeParser::new().parse_rich(&secure.source)
    };
    services
        .db()
        .write_refetchable::<_, ferripost_db::DbError>(|tx| {
            store_parsed(
                tx,
                message_id,
                &parsed,
                secure.verdict.as_ref(),
                &headers,
                now,
            )?;
            let parts: Vec<ferripost_dav::itip::CalendarPart<'_>> = parsed
                .calendar_parts
                .iter()
                .map(|part| ferripost_dav::itip::CalendarPart {
                    method: part.method.as_deref(),
                    content: &part.content,
                })
                .collect();
            // A broken invitation never keeps the mail from being read.
            if let Err(error) =
                ferripost_dav::itip::store_invitations(tx, message_id, &parts, sender_verified, now)
            {
                eprintln!("ferripost invitation not stored: {error}");
            }
            Ok(())
        })?;
    RulesEngine::new(Arc::clone(services.db()))
        .apply_ingest_with_actions(MessageId::try_from(message_id)?)?;
    if !parsed.attachments.is_empty() {
        services
            .attachment_texts
            .offer(services, message_id, secure.source);
    }
    Ok(())
}

fn store_parsed(
    tx: &Transaction<'_>,
    message_id: i64,
    parsed: &RichParsedMessage,
    verdict: Option<&MailSecurityVerdict>,
    headers: &MessageHeaderDetails,
    now: i64,
) -> Result<(), ferripost_db::DbError> {
    let html = parsed.untrusted_html.as_deref();
    let body = repos::BodyInput {
        text_plain: parsed.plain_text.clone(),
        html_raw: parsed.untrusted_html.clone(),
        snippet: parsed.snippet.clone(),
        has_visible_attachments: parsed.attachments.iter().any(|part| {
            is_visible_attachment(
                part.mime_type.as_deref(),
                part.filename.as_deref(),
                part.content_id.as_deref(),
                html,
            )
        }),
        attachments: parsed
            .attachments
            .iter()
            .map(|part| repos::AttachmentMeta {
                part_id: part.part_id.clone(),
                filename: part.filename.clone(),
                mime_type: part.mime_type.clone(),
                size: i64::try_from(part.size).ok(),
                content_id: part.content_id.clone(),
            })
            .collect(),
    };
    if let Some(subject) = verdict.and_then(|verdict| verdict.protected_subject.as_deref()) {
        tx.execute(
            "UPDATE messages SET subject = ?1 WHERE id = ?2",
            params![subject, message_id],
        )?;
    }
    store_verdict(tx, message_id, verdict, now)?;
    repos::store_body_in_tx(tx, message_id, &body)?;
    repos::store_message_header_details(tx, message_id, headers)
}

fn store_verdict(
    tx: &Transaction<'_>,
    message_id: i64,
    verdict: Option<&MailSecurityVerdict>,
    now: i64,
) -> Result<(), ferripost_db::DbError> {
    let Some(verdict) = verdict else {
        tx.execute(
            "DELETE FROM message_security WHERE message_id = ?1",
            [message_id],
        )?;
        return Ok(());
    };
    let format = match verdict.format {
        SecurityFormat::PgpMime => "pgp-mime",
        SecurityFormat::Inline => "inline",
        SecurityFormat::Smime => "smime",
    };
    let decryption = match verdict.decryption {
        DecryptionStatus::None => "none",
        DecryptionStatus::Ok => "ok",
        DecryptionStatus::Failed => "failed",
    };
    let signature = match verdict.signature {
        SignatureStatus::None => "none",
        SignatureStatus::Valid => "valid",
        SignatureStatus::Invalid => "invalid",
        SignatureStatus::UnknownKey => "unknown_key",
        SignatureStatus::Mismatch => "mismatch",
    };
    tx.execute(
        "INSERT INTO message_security (message_id, format, encrypted, decryption, signature,
                                       signer_fingerprint, signer_address, checked_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(message_id) DO UPDATE SET
           format = excluded.format, encrypted = excluded.encrypted,
           decryption = excluded.decryption, signature = excluded.signature,
           signer_fingerprint = excluded.signer_fingerprint,
           signer_address = excluded.signer_address, checked_at = excluded.checked_at",
        params![
            message_id,
            format,
            i64::from(verdict.encrypted),
            decryption,
            signature,
            verdict.signer_fingerprint,
            verdict.signer_address,
            now
        ],
    )?;
    Ok(())
}

/// Loads mails whose text is not stored yet. Returns whether any arrived.
pub(crate) async fn load_missing_bodies(services: &LiveAppServices, ids: &[i64]) -> bool {
    let mut loaded = false;
    for id in ids {
        let stored = match fetch_raw_mail(services, *id).await {
            Ok(raw) => store_raw_mail(services, *id, &raw),
            Err(error) => Err(error),
        };
        match stored {
            Ok(()) => loaded = true,
            Err(error) => services.report("mail text", &error),
        }
    }
    if loaded {
        services.events().publish(AppEvent::AnnotationsChanged);
    }
    loaded
}

/// Name and content of an attachment.
pub(crate) async fn load_attachment(
    services: &LiveAppServices,
    attachment_id: i64,
) -> Result<(Option<String>, Vec<u8>), AppError> {
    type Stored = (i64, String, Option<String>, Option<String>);
    let (message_id, part_id, filename, local_path): Stored = services
        .db()
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT message_id, part_id, filename, local_path FROM attachments WHERE id = ?1",
                [attachment_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?)
        })?
        .ok_or(AppError::InvalidInput)?;
    if let Some(path) = local_path.filter(|path| !path.trim().is_empty())
        && let Ok(content) = tokio::fs::read(path).await
    {
        return Ok((filename, content));
    }
    let raw = fetch_raw_mail(services, message_id).await?;
    // Attachments of an encrypted mail lie inside the ciphertext.
    let source = decrypted(services, &raw);
    let content = RichMimeParser::new()
        .extract_attachment(&source, &part_id, filename.as_deref())
        .ok_or(AppError::Unavailable)?;
    Ok((filename, content))
}

/// Whether the mail shows images that travel inside it.
pub(crate) fn has_inline_images(conn: &Connection, message_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM attachments a JOIN message_bodies b USING (message_id)
                       WHERE a.message_id = ?1 AND a.content_id <> ''
                         AND (a.mime_type LIKE 'image/%' OR a.mime_type = 'application/octet-stream')
                         AND b.html_raw LIKE '%cid:%')",
        [message_id],
        |row| row.get(0),
    )
}

/// The images inside a mail, by the `cid:` name its text uses.
pub(crate) async fn load_inline_images(
    services: &LiveAppServices,
    message_id: i64,
) -> Result<HashMap<String, InlineImage>, AppError> {
    let raw = fetch_raw_mail(services, message_id).await?;
    let source = decrypted(services, &raw);
    let parser = RichMimeParser::new();
    let mut images = HashMap::new();
    for part in parser.parse_rich(&source).attachments {
        let (Some(content_id), Some(mime_type)) = (part.content_id, part.mime_type) else {
            continue;
        };
        // Some programs do not say that a picture is one. The mail view looks
        // at the content anyway.
        let may_be_image =
            mime_type.starts_with("image/") || mime_type == "application/octet-stream";
        if !may_be_image || part.size > MAX_INLINE_IMAGE_BYTES {
            continue;
        }
        if let Some(bytes) = parser.extract_attachment(&source, &part.part_id, None) {
            images.insert(content_id, InlineImage { mime_type, bytes });
        }
    }
    Ok(images)
}

#[cfg(test)]
#[path = "intake_tests.rs"]
mod tests;
