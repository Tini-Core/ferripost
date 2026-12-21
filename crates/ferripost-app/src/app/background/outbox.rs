//! The Network stage's outbox side: the event-driven worker over the wired
//! SMTP transport. Review 4 fixes: the canonical `ferripost_mail` MIME builder
//! replaces the hand-rolled wire entity (P1-7 — Date, In-Reply-To,
//! References, RFC 2047, CSPRNG boundaries, real attachments, zero Bcc), the
//! send callback is fully async (P1-15 — no more `block_on_ready`
//! single-poll hack), loopback SMTP hosts use the greeting probe (P1-9),
//! and the loop is supervised (P1-14).

use std::sync::Arc;

use ferripost_core::{AccountId, AppError};
use ferripost_mail::imap::probe_loopback_smtp_implicit_tls;
use ferripost_mail::mime_builder::{OutgoingMessageInput, build_rfc5322_message};
use ferripost_mail::outbox::{
    OutboxPayload, PreparedDelivery, SendCallback, SendFuture, SharedSmtpTransport,
};
use ferripost_mail::smtp::{
    DeliveryPhase, OutgoingEnvelope, SendFailure, SendFailureKind, WireSmtpTransport,
};
use ferripost_security::MailSecurityService;
use ferripost_security::mail_security::{MailSecurityServiceImpl, OutgoingRecipients};
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::network::build_smtp_config;
use super::{SUPERVISE_MIN_BACKOFF, supervise};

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

/// The async prepare step (P1-15): SMTP config from the vault (with the
/// loopback greeting probe, P1-9), the canonical RFC 5322 wire entity from
/// `ferripost_mail::mime_builder` (P1-7 — Date, In-Reply-To, References,
/// RFC 2047 headers, CSPRNG boundaries, real attachments, zero Bcc), routed
/// through the mail-security planner with a real `.await` (no
/// `block_on_ready`).
async fn prepare_delivery_async(
    services: Arc<LiveAppServices>,
    account_id: i64,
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
    // P1-9: probe the SMTP greeting for loopback hosts (Proton Bridge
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
        &account.email,
        payload.to.clone(),
        payload.cc.clone(),
        payload.bcc.clone(),
    )
    .map_err(send_failure)?;

    // P1-7: the canonical MIME builder — Date, In-Reply-To, References,
    // RFC 2047 headers, CSPRNG boundaries, <=998-octet encoding, real
    // attachments, ZERO Bcc by construction.
    // Never invent a different Message-ID on a retry.
    let message_id = message_id.ok_or_else(|| send_failure(AppError::InvalidInput))?;
    let date_unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let wire_entity = build_rfc5322_message(&OutgoingMessageInput {
        from_name: None,
        from_addr: &account.email,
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
    })
    .map_err(send_failure)?;

    let recipients = OutgoingRecipients {
        to: parse_addresses(&payload.to),
        cc: parse_addresses(&payload.cc),
        bcc: parse_addresses(&payload.bcc),
    };
    let account_key = AccountId::try_from(account.id).map_err(send_failure)?;
    let service = MailSecurityServiceImpl::new(
        services.pgp_key_store().as_ref(),
        services.vault().as_ref(),
        services.cert_store().as_ref(),
    );
    // P1-15: a real .await on the planner — no single-poll hack.
    // `plan_and_protect_envelope` returns `Result<ProtectedWireMessage, AppError>`.
    let protected = service
        .plan_and_protect_envelope(account_key, &recipients, &wire_entity)
        .await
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

/// Builds the fully-async [`SendCallback`] (P1-15): the prepare step
/// `.await`s the security planner directly instead of the old
/// `block_on_ready` single-poll hack.
fn build_async_send_callback(
    services: Arc<LiveAppServices>,
    transport: SharedSmtpTransport,
    cancel: CancellationToken,
) -> SendCallback {
    Arc::new(move |account_id, _outbox_id, payload, message_id| {
        let services = Arc::clone(&services);
        let transport = Arc::clone(&transport);
        let cancel = cancel.clone();
        let payload = payload.clone();
        let message_id = message_id.map(str::to_owned);
        let future: SendFuture = Box::pin(async move {
            let delivery = prepare_delivery_async(
                services,
                account_id,
                &payload,
                message_id.as_deref(),
                cancel.clone(),
            )
            .await?;
            transport
                .send_mail(
                    &delivery.config,
                    &delivery.envelope,
                    &delivery.raw_wire_message,
                    &cancel,
                )
                .await
                .map(|_| ())
        });
        future
    })
}

/// The Network stage's outbox loop: the event-driven worker over the wired
/// SMTP transport, woken after each committed enqueue (P1-5). Supervised (P1-14): a transient DB error
/// backs off and re-enters instead of killing sending until relaunch.
pub(crate) async fn run_outbox_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let transport: SharedSmtpTransport = Arc::new(WireSmtpTransport::new());
        let send = build_async_send_callback(Arc::clone(&services), transport, cancel.clone());
        // Compose and delivery share the same Notify, including across retries.
        let worker = &services.outbox;
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = worker.run_with_handle(services.db().clone(), send) => result,
        };
        let mapped = result.map_err(|error| {
            eprintln!("outbox worker stopped: {error}");
            AppError::Unavailable
        });
        if !supervise(&cancel, &mut backoff, "outbox", mapped).await {
            return;
        }
    }
}
