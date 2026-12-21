//! Tests for `outbox.rs` (extracted to keep `outbox.rs` under 900 lines).

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::AccountId;
use ferripost_db::DbHandle;
use ferripost_db::repos::drafts_outbox as outbox_repo;
use rusqlite::Connection;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::OutboxWorker;
use crate::loopback_tls::{MemoryPinStore, PinningLoopbackVerifier};
use crate::smtp::WireSmtpTransport;

fn seed_db() -> (Connection, i64) {
    let db = ferripost_db::open_in_memory().expect("db");
    db.execute(
        "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
         VALUES('t','t@example.invalid','imap','password','localhost',993,'localhost',465,0)",
        [],
    )
    .expect("account");
    let account = db.last_insert_rowid();
    (db, account)
}

fn payload() -> OutboxPayload {
    OutboxPayload {
        encrypt: None,
        to: vec!["bob@example.invalid".to_owned()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".to_owned(),
        text_body: "Hello".to_owned(),
        html_body: None,
        reply_to_message_id: None,
        in_reply_to: None,
        references: vec![],
        attachments: vec![],
    }
}

#[test]
fn retry_backoff_doubles() {
    assert_eq!(retry_delay_ms(1), 30_000);
    assert_eq!(retry_delay_ms(2), 60_000);
    assert_eq!(retry_delay_ms(3), 120_000);
    assert_eq!(retry_delay_ms(4), 240_000);
}

#[test]
fn undo_seconds_clamped() {
    assert_eq!(clamp_undo_seconds(0), 0);
    assert_eq!(clamp_undo_seconds(30), 30);
    assert_eq!(clamp_undo_seconds(120), 120);
    assert_eq!(clamp_undo_seconds(999), 120);
}

#[test]
fn enqueue_generates_stable_message_id() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(30);
    let (id, send_at) = worker
        .enqueue(&db, account, &payload(), "example.invalid", false)
        .expect("enqueue");
    let row = outbox_repo::get_outbox(&db, id).expect("get").expect("row");
    assert!(row.message_id.is_some());
    let mid = row.message_id.expect("message_id");
    assert!(mid.starts_with('<'));
    assert!(mid.ends_with("@example.invalid>"));
    assert!(send_at > now_ms());
}

#[test]
fn cancel_atomic_only_pending() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(30);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", false)
        .expect("enqueue");
    assert!(worker.cancel(&db, id).expect("cancel").is_some());
    assert!(worker.cancel(&db, id).expect("cancel2").is_none());
}

#[test]
fn send_now_only_for_fresh_pending() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(30);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", false)
        .expect("enqueue");
    assert!(worker.send_now(&db, id).expect("send_now"));
    let claimed = outbox_repo::claim_due_outbox(&db, now_ms() + 1000, 1).expect("claim");
    assert_eq!(claimed.len(), 1);
    outbox_repo::retry_outbox(&db, id, now_ms(), 1000, "x").expect("retry");
    assert!(!worker.send_now(&db, id).expect("send_now2"));
}

/// P1-5: `enqueue_in_tx` enqueues the outbox row and deletes the draft in
/// the SAME transaction, returning a wake handle that fires AFTER commit.
#[test]
fn enqueue_in_tx_enqueues_and_deletes_draft_atomically() {
    let (mut db, account) = seed_db();
    // Seed a draft row.
    db.execute(
        "INSERT INTO drafts(thread_key,display_name,subject,text,html,updated_at)
         VALUES('thread-1','Draft','Hi','Hello','',0)",
        [],
    )
    .expect("draft");
    let worker = EventDrivenOutboxWorker::new(30);
    let tx = db.transaction().expect("tx");
    let (outbox_id, _send_at, wake) = worker
        .enqueue_in_tx(
            &tx,
            account,
            &payload(),
            "example.invalid",
            false,
            Some("thread-1"),
        )
        .expect("enqueue_in_tx");
    // Inside the transaction: both the outbox row and the draft deletion
    // are visible.
    assert!(
        outbox_repo::get_outbox(&tx, outbox_id)
            .expect("get")
            .is_some()
    );
    let draft_count: i64 = tx
        .query_row(
            "SELECT count(*) FROM drafts WHERE thread_key='thread-1'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(draft_count, 0, "draft deleted in same transaction");
    tx.commit().expect("commit");
    // After commit: the wake handle is the worker's notifier.
    wake.notify_one();
    // Rollback case: nothing persists.
    let tx2 = db.transaction().expect("tx2");
    let (id2, _, _) = worker
        .enqueue_in_tx(&tx2, account, &payload(), "example.invalid", false, None)
        .expect("enqueue2");
    tx2.rollback().expect("rollback");
    assert!(
        outbox_repo::get_outbox(&db, id2).expect("get2").is_none(),
        "rolled-back enqueue must not persist"
    );
}

/// `OutboxPayload` with only the original fields must still deserialize
/// (backward compatibility with existing JSON rows).
#[test]
fn outbox_payload_backward_compatible_deserialize() {
    let legacy = r#"{"to":["a@b.cd"],"subject":"Hi","textBody":"Hello"}"#;
    let payload: OutboxPayload = serde_json::from_str(legacy).expect("deserialize legacy");
    assert_eq!(payload.to, vec!["a@b.cd".to_owned()]);
    assert!(payload.cc.is_empty());
    assert!(payload.bcc.is_empty());
    assert!(payload.html_body.is_none());
    assert!(payload.reply_to_message_id.is_none());
    assert!(payload.in_reply_to.is_none());
    assert!(payload.references.is_empty());
    assert!(payload.attachments.is_empty());
}

/// `OutboxAttachment` Debug must never leak base64 content.
#[test]
fn outbox_attachment_debug_redacted() {
    let att = OutboxAttachment {
        filename: "secret.pdf".to_owned(),
        mime_type: "application/pdf".to_owned(),
        bytes_b64: base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"TOP-SECRET-CONTENT",
        ),
    };
    let debug = format!("{att:?}");
    assert!(!debug.contains("TOP-SECRET"), "content leaked: {debug}");
    assert!(!debug.contains("VFBP"), "base64 leaked: {debug}");
    assert!(debug.contains("secret.pdf"));
    assert!(debug.contains("application/pdf"));
}

#[tokio::test]
async fn event_driven_sends_due_mail() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue");

    let sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent_clone = Arc::clone(&sent);
    let send_fn: SendCallback = Arc::new(move |_acc, _id, _payload, _mid| {
        let sent = Arc::clone(&sent_clone);
        Box::pin(async move {
            sent.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    });

    worker.drain_once(&db, send_fn).await.expect("drain");
    assert!(sent.load(std::sync::atomic::Ordering::SeqCst));
    let row = outbox_repo::get_outbox(&db, id).expect("get").expect("row");
    assert_eq!(row.state, outbox_repo::OutboxState::Sent);
}

#[tokio::test]
async fn transient_error_retries_with_backoff() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue");

    let send_fn: SendCallback = Arc::new(move |_acc, _id, _p, _m| {
        Box::pin(async move {
            Err(SendFailure::new(
                SendFailureKind::Retry,
                DeliveryPhase::PreData,
                "connection reset".to_owned(),
            ))
        })
    });

    worker.drain_once(&db, send_fn).await.expect("drain");
    let row = outbox_repo::get_outbox(&db, id).expect("get").expect("row");
    assert_eq!(row.state, outbox_repo::OutboxState::Pending);
    assert!(row.send_at > now_ms());
    assert_eq!(row.attempts, 1);
}

#[tokio::test]
async fn post_data_disconnect_marks_unknown() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue");

    let send_fn: SendCallback = Arc::new(move |_acc, _id, _p, _m| {
        Box::pin(async move {
            Err(SendFailure::from_response(
                None,
                DeliveryPhase::PostData,
                "socket drop during DATA",
            ))
        })
    });

    worker.drain_once(&db, send_fn).await.expect("drain");
    let row = outbox_repo::get_outbox(&db, id).expect("get").expect("row");
    assert_eq!(row.state, outbox_repo::OutboxState::Unknown);
}

#[tokio::test]
async fn permanent_error_marks_error() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue");

    let send_fn: SendCallback = Arc::new(move |_acc, _id, _p, _m| {
        Box::pin(async move {
            Err(SendFailure::from_response(
                Some(550),
                DeliveryPhase::PreData,
                "550 mailbox unavailable",
            ))
        })
    });

    worker.drain_once(&db, send_fn).await.expect("drain");
    let row = outbox_repo::get_outbox(&db, id).expect("get").expect("row");
    assert_eq!(row.state, outbox_repo::OutboxState::Error);
}

#[tokio::test]
async fn recovery_runs_before_claiming() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (stuck_id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue stuck");
    outbox_repo::claim_due_outbox(&db, now_ms(), 1).expect("claim stuck");
    let (fresh_id, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue fresh");

    let send_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let send_clone = Arc::clone(&send_count);
    let send_fn: SendCallback = Arc::new(move |_acc, _id, _p, _m| {
        let count = Arc::clone(&send_clone);
        Box::pin(async move {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    });

    worker.drain_once(&db, send_fn).await.expect("drain");
    assert_eq!(send_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        outbox_repo::get_outbox(&db, stuck_id)
            .expect("get")
            .expect("row")
            .state,
        outbox_repo::OutboxState::Unknown
    );
    assert_eq!(
        outbox_repo::get_outbox(&db, fresh_id)
            .expect("get")
            .expect("row")
            .state,
        outbox_repo::OutboxState::Sent
    );
}

#[tokio::test]
async fn claims_one_row_at_a_time() {
    let (db, account) = seed_db();
    let worker = EventDrivenOutboxWorker::new(0);
    let (id1, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue 1");
    let (id2, _) = worker
        .enqueue(&db, account, &payload(), "example.invalid", true)
        .expect("enqueue 2");

    let claimed = outbox_repo::claim_due_outbox(&db, now_ms(), 1).expect("claim");
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, id1);
    assert_eq!(
        outbox_repo::get_outbox(&db, id2)
            .expect("get")
            .expect("row")
            .state,
        outbox_repo::OutboxState::Pending
    );
}

/// End-to-end: WireSmtpTransport -> smtp_send_callback ->
/// EventDrivenOutboxWorker::drain over a real loopback TLS server that
/// drops the socket right after DATA body (PostData) MUST mark the outbox
/// row `Unknown` (never auto-resent).
#[tokio::test]
async fn wired_wire_smtp_transport_post_data_drop_marks_outbox_unknown() {
    ferripost_core::ensure_hybrid_tls_provider().expect("hybrid tls");

    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
    let cert_der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
    let key_der =
        rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).expect("key");
    let server_cfg =
        rustls::ServerConfig::builder_with_provider(ferripost_core::hybrid_crypto_provider())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)
            .expect("server cert");
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let port = listener.local_addr().expect("addr").port();

    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.expect("accept");
        let tls = acceptor.accept(tcp).await.expect("tls accept");
        let mut reader = BufReader::new(tls);
        reader
            .get_mut()
            .write_all(b"220 127.0.0.1 ESMTP\r\n")
            .await
            .expect("greeting");
        reader.get_mut().flush().await.expect("flush greeting");
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.expect("read");
            if n == 0 {
                break;
            }
            let upper = line.trim().to_ascii_uppercase();
            if upper.starts_with("EHLO")
                || upper.starts_with("MAIL FROM")
                || upper.starts_with("RCPT TO")
            {
                reader
                    .get_mut()
                    .write_all(b"250 OK\r\n")
                    .await
                    .expect("250");
                reader.get_mut().flush().await.expect("flush 250");
            } else if upper == "DATA" {
                reader
                    .get_mut()
                    .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await
                    .expect("354");
                reader.get_mut().flush().await.expect("flush 354");
                loop {
                    line.clear();
                    let m = reader.read_line(&mut line).await.expect("body");
                    if m == 0 || line == ".\r\n" {
                        break;
                    }
                }
                break;
            }
        }
    });

    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let account_id: i64 = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                 VALUES('t','t@example.invalid','imap','password','127.0.0.1',993,'127.0.0.1',?1,0)",
                [i64::from(port)],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .expect("account");
    let acc = AccountId::try_from(account_id).expect("acc");
    let pin_store = Arc::new(MemoryPinStore::new());
    let verifier = Arc::new(PinningLoopbackVerifier::new(
        acc,
        "127.0.0.1".to_owned(),
        port,
        pin_store,
    ));
    let smtp_cfg = SmtpConfig {
        host: "127.0.0.1".to_owned(),
        port,
        implicit_tls: true,
        username: None,
        credential: None,
        xoauth2: false,
        loopback_verifier: Some(verifier),
    };
    let transport: SharedSmtpTransport = Arc::new(WireSmtpTransport::new());
    let send_cb = smtp_send_callback(transport, CancellationToken::new(), move |_, _, p, _| {
        let envelope = OutgoingEnvelope::new(
            "t@example.invalid",
            p.to.clone(),
            p.cc.clone(),
            p.bcc.clone(),
        )
        .map_err(|_| {
            SendFailure::new(
                SendFailureKind::Permanent,
                DeliveryPhase::PreData,
                "invalid envelope".to_owned(),
            )
        })?;
        let raw = format!(
            "From: t@example.invalid\r\nTo: {}\r\nSubject: {}\r\n\r\n{}\r\n",
            p.to.join(", "),
            p.subject,
            p.text_body
        )
        .into_bytes();
        Ok(PreparedDelivery {
            config: smtp_cfg.clone(),
            envelope,
            raw_wire_message: raw,
        })
    });

    let worker = EventDrivenOutboxWorker::with_wired_sender(0, Arc::clone(&db), send_cb);
    let outbox_id = db
        .write(|tx| {
            let (id, _) = worker
                .enqueue(tx, account_id, &payload(), "example.invalid", true)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok(id)
        })
        .expect("enqueue");

    worker.drain(acc).await.expect("wired drain");
    let row = db
        .read(|conn| {
            outbox_repo::get_outbox(conn, outbox_id).map_err(|_| rusqlite::Error::InvalidQuery)
        })
        .expect("read")
        .expect("row");
    assert_eq!(
        row.state,
        outbox_repo::OutboxState::Unknown,
        "post-DATA disconnect through WireSmtpTransport must mark outbox row Unknown"
    );
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("server must finish")
        .expect("server join");
}
