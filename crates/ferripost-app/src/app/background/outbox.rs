//! The network side of the outbox: builds, protects and delivers each mail,
//! and books what came of it.

use ferripost_core::now_ms;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ferripost_core::{AppError, AppEvent, MailOutcome};
use ferripost_dav::itip::{DeliveryState, record_mail_outcome, record_refusal};
use ferripost_db::{
    DbError,
    repos::{OutboxRecord, Sender},
};
use ferripost_mail::imap::probe_loopback_smtp_implicit_tls;
use ferripost_mail::mime_builder::{OutgoingMessageInput, build_rfc5322_message};
use ferripost_mail::outbox::{Courier, OutboxPayload, SendFuture, SendOutcome, file_sent_copy};
use ferripost_mail::smtp::{
    DeliveryPhase, OutgoingEnvelope, SendFailure, SendFailureKind, SmtpConfig, SmtpTransport,
    WireSmtpTransport, can_reach,
};
use ferripost_security::mail_security::OutgoingRecipients;
use rusqlite::Connection;
use tokio_util::sync::CancellationToken;

use super::super::draft_store;
use super::super::services::LiveAppServices;
use super::network::build_smtp_config;
use super::{SUPERVISE_MIN_BACKOFF, supervise};

/// A mail that is ready for the wire.
struct PreparedDelivery {
    config: SmtpConfig,
    envelope: OutgoingEnvelope,
    raw_wire_message: Vec<u8>,
}

/// Maps a preparation error onto a typed send failure: transient
/// unavailability retries, everything else fails permanently pre-DATA.
fn send_failure(error: AppError) -> SendFailure {
    let kind = match error {
        AppError::Unavailable | AppError::Cancelled => SendFailureKind::Retry,
        _ => SendFailureKind::Permanent,
    };
    SendFailure::new(
        kind,
        DeliveryPhase::PreData,
        "outbox preparation failed".to_owned(),
    )
}

/// Parses address lists into typed `EmailAddress`es; unparsable entries
/// are skipped (the envelope validation is the hard gate).
fn parse_addresses(values: &[String]) -> Vec<ferripost_core::EmailAddress> {
    values
        .iter()
        .filter_map(|value| ferripost_core::EmailAddress::parse(value).ok())
        .collect()
}

/// The async prepare step: SMTP config from the vault (with the
/// loopback greeting probe), the canonical RFC 5322 wire entity from
/// `ferripost_mail::mime_builder` (Date, In-Reply-To, References,
/// RFC 2047 headers, CSPRNG boundaries, real attachments, zero Bcc), routed
/// through the mail-security planner with a real `.await` (no
/// `block_on_ready`).
async fn prepare_delivery_async(
    services: Arc<LiveAppServices>,
    account_id: i64,
    sender: &Sender,
    payload: &OutboxPayload,
    message_id: Option<&str>,
    cancel: CancellationToken,
) -> Result<PreparedDelivery, SendFailure> {
    let account = services
        .account_records()
        .map_err(send_failure)?
        .into_iter()
        .find(|record| record.id == account_id)
        .ok_or_else(|| send_failure(AppError::Unavailable))?;

    services
        .oauth
        .refresh(&account)
        .await
        .map_err(send_failure)?;
    // Probe the SMTP greeting for loopback hosts (Proton Bridge
    // 1025 speaks STARTTLS, not implicit TLS).
    let probed_implicit = if ferripost_core::is_loopback_host(&account.smtp_host) {
        let port =
            u16::try_from(account.smtp_port).map_err(|_| send_failure(AppError::InvalidInput))?;
        Some(
            probe_loopback_smtp_implicit_tls(
                &account.smtp_host,
                port,
                std::time::Duration::from_secs(10),
                &cancel,
            )
            .await,
        )
    } else {
        None
    };
    let config = build_smtp_config(&services, &account, probed_implicit).map_err(send_failure)?;
    let envelope = OutgoingEnvelope::new(
        &sender.email,
        payload.to.clone(),
        payload.cc.clone(),
        payload.bcc.clone(),
    )
    .map_err(send_failure)?;

    // The canonical MIME builder — Date, In-Reply-To, References,
    // RFC 2047 headers, CSPRNG boundaries, <=998-octet encoding, real
    // attachments, ZERO Bcc by construction.
    // Never invent a different Message-ID on a retry.
    let message_id = message_id.ok_or_else(|| send_failure(AppError::InvalidInput))?;
    let date_unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let wire_entity = build_rfc5322_message(&OutgoingMessageInput {
        from_name: sender
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty()),
        from_addr: &sender.email,
        to: &payload.to,
        cc: &payload.cc,
        subject: &payload.subject,
        message_id,
        in_reply_to: payload.in_reply_to.as_deref(),
        references: &payload.references,
        date_unix_secs,
        text_body: &payload.text_body,
        html_body: payload.html_body.as_deref(),
        attachments: &payload.attachments,
        calendar: payload.calendar.as_ref(),
    })
    .map_err(send_failure)?;

    let recipients = OutgoingRecipients {
        to: parse_addresses(&payload.to),
        cc: parse_addresses(&payload.cc),
        bcc: parse_addresses(&payload.bcc),
    };
    // Looking up keys and encrypting block, so they leave the async workers.
    let encrypt = payload.encrypt;
    let protected = tokio::task::spawn_blocking(move || {
        services.protect_outgoing(&account, &recipients, encrypt, &wire_entity)
    })
    .await
    .map_err(|_| send_failure(AppError::Unavailable))?
    .map_err(send_failure)?;
    if payload.encrypt == Some(true) && !protected.plan_summary.encrypt {
        return Err(send_failure(AppError::PolicyDenied));
    }
    Ok(PreparedDelivery {
        config,
        envelope,
        raw_wire_message: protected.raw_bytes,
    })
}

/// Whether there is a way to the mail server of an account. `true` when the
/// account can't be read, so that sending finds out what is wrong.
async fn server_in_reach(
    services: Arc<LiveAppServices>,
    account_id: i64,
    cancel: CancellationToken,
) -> bool {
    let Ok(accounts) = services.account_records() else {
        return true;
    };
    let account = accounts.into_iter().find(|record| record.id == account_id);
    match account.map(|account| (u16::try_from(account.smtp_port), account.smtp_host)) {
        Some((Ok(port), host)) => can_reach(&host, port, &cancel).await,
        _ => true,
    }
}

/// Delivers the mail of all accounts.
pub(crate) struct AccountCourier {
    services: Arc<LiveAppServices>,
    transport: Arc<WireSmtpTransport>,
    cancel: CancellationToken,
}

impl AccountCourier {
    pub(crate) fn new(services: Arc<LiveAppServices>, cancel: CancellationToken) -> Self {
        Self {
            services,
            transport: Arc::new(WireSmtpTransport::new()),
            cancel,
        }
    }
}

impl Courier for AccountCourier {
    fn send(&self, row: &OutboxRecord, payload: &OutboxPayload) -> SendFuture {
        let services = Arc::clone(&self.services);
        let transport = Arc::clone(&self.transport);
        let cancel = self.cancel.clone();
        let (row, payload) = (row.clone(), payload.clone());
        Box::pin(async move {
            let _span = ferripost_core::span("mail.send");
            // Without its sender the mail comes back as a draft, also while the
            // server is out of reach.
            let sender = services
                .sender_of(row.account_id, payload.from.clone())
                .map_err(send_failure)?;
            let prepared = prepare_delivery_async(
                Arc::clone(&services),
                row.account_id,
                &sender,
                &payload,
                row.message_id.as_deref(),
                cancel.clone(),
            )
            .await;
            let delivery = match prepared {
                Ok(delivery) => delivery,
                // Signing in and looking up keys need the network, too. Nothing
                // of the mail has left yet.
                Err(_) if !server_in_reach(services, row.account_id, cancel.clone()).await => {
                    return Err(SendFailure::no_connection("no connection to prepare"));
                }
                Err(failure) => return Err(failure),
            };
            transport
                .send_mail(
                    &delivery.config,
                    &delivery.envelope,
                    &delivery.raw_wire_message,
                    &cancel,
                )
                .await
        })
    }

    fn book(
        &self,
        tx: &Connection,
        row: &OutboxRecord,
        payload: &OutboxPayload,
        outcome: &SendOutcome,
    ) -> Result<(), DbError> {
        book_outcome(tx, row, payload, outcome, now_ms())
    }

    fn can_reach(&self, account_id: i64) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let services = Arc::clone(&self.services);
        Box::pin(server_in_reach(services, account_id, self.cancel.clone()))
    }

    fn waits(&self, account_id: i64, outbox_ids: Vec<i64>, news: bool) {
        self.services
            .events()
            .publish(AppEvent::MailWaitsForConnection {
                account_id,
                outbox_ids,
                news,
            });
    }

    fn overdue(&self) {
        self.services.events().publish(AppEvent::MailOverdue);
    }

    fn finished(&self, outbox_id: i64, payload: &OutboxPayload, outcome: &SendOutcome) {
        let refused = match outcome {
            SendOutcome::Sent(result) => {
                let refused = result.rejected.iter();
                refused.map(|refused| refused.address.clone()).collect()
            }
            _ => Vec::new(),
        };
        let outcome = match outcome {
            SendOutcome::Sent(_) => MailOutcome::Sent,
            SendOutcome::Unknown(_) => MailOutcome::Unknown,
            SendOutcome::Failed(_) => MailOutcome::Failed,
        };
        let events = self.services.events();
        events.publish(AppEvent::MailFinished {
            outbox_id,
            outcome,
            invitation: payload.calendar.is_some(),
            refused,
        });
        // Files the copy and fetches the server's one.
        if outcome == MailOutcome::Sent {
            events.publish(AppEvent::SyncRequested);
        }
    }
}

/// What follows from the outcome of a mail: the copy in Sent, the delivery
/// state of an invitation, the draft of a mail that failed.
pub(crate) fn book_outcome(
    tx: &Connection,
    row: &OutboxRecord,
    payload: &OutboxPayload,
    outcome: &SendOutcome,
    now: i64,
) -> Result<(), DbError> {
    let state = match outcome {
        SendOutcome::Sent(result) => {
            if let Some(copy) = &result.sent_copy {
                file_sent_copy(tx, row.account_id, copy)?;
            }
            if let Some(left) = &payload.unsubscribes {
                ferripost_db::repos::mark_unsubscribed(tx, row.account_id, &left.sender, now)?;
            }
            DeliveryState::Sent
        }
        SendOutcome::Unknown(_) => DeliveryState::Unknown,
        SendOutcome::Failed(_) => {
            draft_store::put_back(tx, row, payload, now)?;
            DeliveryState::Failed
        }
    };
    if payload.calendar.is_some() {
        let detail = match outcome {
            SendOutcome::Sent(_) => None,
            SendOutcome::Unknown(why) | SendOutcome::Failed(why) => Some(why.as_str()),
        };
        record_mail_outcome(tx, row.id, state, None, detail, now)?;
        if let SendOutcome::Sent(result) = outcome {
            for refused in &result.rejected {
                record_refusal(
                    tx,
                    row.id,
                    &refused.address,
                    refused.code,
                    &refused.response,
                    now,
                )?;
            }
        }
    }
    Ok(())
}

/// The Network stage's outbox loop: the event-driven worker over the wired
/// SMTP transport, woken after each committed enqueue. Supervised: a transient DB error
/// backs off and re-enters instead of killing sending until relaunch.
pub(crate) async fn run_outbox_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let courier = Arc::new(AccountCourier::new(Arc::clone(&services), cancel.clone()));
        // Compose and delivery share the same Notify, including across retries.
        let worker = &services.outbox;
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = worker.run(services.db().clone(), courier) => result,
        };
        let mapped = result.map_err(|error| {
            services.report("outbox worker", &error);
            AppError::Unavailable
        });
        if !supervise(&services, &cancel, &mut backoff, "outbox", mapped).await {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use ferripost_db::repos;
    use zeroize::Zeroizing;

    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services};

    /// What the server is told, and what the recipient sees.
    #[test]
    fn a_mail_goes_out_under_its_own_address_or_not_at_all() {
        let dir = tempfile::tempdir().expect("dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        let (account, ..) = seed_mail(&db).expect("seed");
        let sales = db
            .write(|tx| {
                tx.execute(
                    "UPDATE accounts SET smtp_host = 'smtp.example.invalid', display_name = 'Lena'",
                    [],
                )?;
                repos::add_sender_address(tx, account, "sales@linden.example", "Linden Sales")
            })
            .expect("sales");
        let label = crate::app::accounts::password_label(account);
        let password = Zeroizing::new(b"synthetic".to_vec());
        services.vault().put(&label, password).expect("password");

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let mail = |from: Option<&str>| -> OutboxPayload {
            serde_json::from_value(serde_json::json!({
                "from": from, "to": ["tom@orchard.example"], "subject": "Offer", "textBody": "Hi",
            }))
            .expect("payload")
        };
        for (from, envelope, header) in [
            (
                Some("sales@linden.example"),
                "sales@linden.example",
                "Linden Sales",
            ),
            (None, "synthetic@example.invalid", "Lena"),
        ] {
            let payload = mail(from);
            let sender = services
                .sender_of(account, payload.from.clone())
                .expect("sender");
            let ready = runtime.block_on(prepare_delivery_async(
                services.clone(),
                account,
                &sender,
                &payload,
                Some("<1@example.invalid>"),
                CancellationToken::new(),
            ));
            let ready = ready.expect("prepared");
            assert_eq!(ready.envelope.from, envelope);
            // Signing in is always done as the account.
            let user = ready.config.username.as_deref();
            assert_eq!(user, Some("synthetic@example.invalid"));
            let raw = String::from_utf8_lossy(&ready.raw_wire_message).into_owned();
            let line = raw.lines().find(|line| line.starts_with("From:"));
            let line = line.expect("From");
            assert!(line.contains(envelope) && line.contains(header), "{line}");
        }

        // Removed while the mail waited.
        db.write(|tx| repos::remove_sender_address(tx, sales))
            .expect("removed");
        let payload = mail(Some("sales@linden.example"));
        let id = db
            .write_err(|tx| repos::enqueue_outbox(tx, account, "{}", 1, "<2@example.invalid>"))
            .expect("queued");
        let row = db.read_err(|conn| repos::get_outbox(conn, id));
        let row = row.expect("read").expect("row");
        let courier = AccountCourier::new(services, CancellationToken::new());
        let failure = runtime.block_on(courier.send(&row, &payload));
        let failure = failure.expect_err("refused");
        assert_eq!(failure.kind, SendFailureKind::Permanent);
        assert_eq!(failure.phase, DeliveryPhase::PreData);
    }
}
