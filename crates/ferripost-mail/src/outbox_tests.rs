//! Tests for `outbox.rs` (extracted to keep `outbox.rs` under 900 lines).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ferripost_core::AccountId;
use ferripost_db::repos::outbox as outbox_repo;
use ferripost_db::{DbError, DbHandle};
use rusqlite::Connection;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::loopback_tls::{MemoryPinStore, PinningLoopbackVerifier};
use crate::smtp::{OutgoingEnvelope, SmtpConfig, SmtpTransport, WireSmtpTransport};

fn seed_db(port: i64) -> (Arc<DbHandle>, i64) {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let account = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                 VALUES('t','t@example.invalid','imap','password','127.0.0.1',993,'127.0.0.1',?1,0)",
                [port],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .expect("account");
    (db, account)
}

fn payload() -> OutboxPayload {
    OutboxPayload {
        from: None,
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
        draft: None,
        calendar: None,
        unsubscribes: None,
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
fn the_undo_window_follows_the_setting_within_limits() {
    assert_eq!(undo_window(None), Duration::from_secs(30));
    assert_eq!(undo_window(Some("x")), Duration::from_secs(30));
    assert_eq!(undo_window(Some("0")), Duration::ZERO);
    assert_eq!(undo_window(Some("999")), Duration::from_secs(120));
}

fn enqueue(db: &DbHandle, worker: &EventDrivenOutboxWorker, account: i64, undo: u64) -> i64 {
    db.write_err::<_, ferripost_db::DbError>(|tx| {
        Ok(worker
            .enqueue(tx, account, &payload(), Duration::from_secs(undo))
            .expect("enqueue")
            .0)
    })
    .expect("write")
}

fn row(db: &DbHandle, id: i64) -> OutboxRecord {
    db.read_err(|conn| outbox_repo::get_outbox(conn, id))
        .expect("read")
        .expect("row")
}

/// Answers every send with the same result and notes what it was told.
struct TestCourier {
    result: Result<SendResult, SendFailureKind>,
    sent: std::sync::Mutex<Vec<i64>>,
    told: std::sync::Mutex<Vec<String>>,
    booking_fails: bool,
    in_reach: std::sync::atomic::AtomicBool,
}

impl TestCourier {
    fn new(result: Result<(), SendFailureKind>) -> Arc<Self> {
        Arc::new(Self {
            result: result.map(|()| SendResult::default()),
            sent: std::sync::Mutex::default(),
            told: std::sync::Mutex::default(),
            booking_fails: false,
            in_reach: true.into(),
        })
    }
}

impl Courier for TestCourier {
    fn send(&self, row: &OutboxRecord, _payload: &OutboxPayload) -> SendFuture {
        self.sent.lock().expect("sent").push(row.id);
        let result = if self.in_reach.load(Ordering::SeqCst) {
            self.result.clone().map_err(|kind| {
                SendFailure::new(kind, DeliveryPhase::PreData, "synthetic".to_owned())
            })
        } else {
            Err(SendFailure::no_connection("synthetic"))
        };
        Box::pin(async move { result })
    }

    fn book(
        &self,
        tx: &Connection,
        row: &OutboxRecord,
        payload: &OutboxPayload,
        _outcome: &SendOutcome,
    ) -> Result<(), DbError> {
        tx.execute(
            "INSERT INTO drafts(thread_key,display_name,subject,text,html,updated_at)
             VALUES(?1,'',?2,?3,'',0)",
            [
                format!("booked-{}", row.id),
                payload.subject.clone(),
                payload.text_body.clone(),
            ],
        )?;
        if self.booking_fails {
            return Err(DbError::InvalidInput("synthetic"));
        }
        Ok(())
    }

    fn can_reach(&self, account_id: i64) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let mut told = self.told.lock().expect("told");
        told.push(format!("look for {account_id}"));
        Box::pin(std::future::ready(self.in_reach.load(Ordering::SeqCst)))
    }

    fn waits(&self, _account_id: i64, outbox_ids: Vec<i64>, news: bool) {
        let mut told = self.told.lock().expect("told");
        told.push(format!("{outbox_ids:?} wait, news: {news}"));
    }

    fn overdue(&self) {
        self.told.lock().expect("told").push("overdue".to_owned());
    }

    fn finished(&self, id: i64, _payload: &OutboxPayload, outcome: &SendOutcome) {
        let outcome = match outcome {
            SendOutcome::Sent(_) => "sent",
            SendOutcome::Unknown(_) => "unknown",
            SendOutcome::Failed(_) => "failed",
        };
        self.told
            .lock()
            .expect("told")
            .push(format!("{id} {outcome}"));
    }
}

fn booked(db: &DbHandle) -> i64 {
    db.read(|conn| Ok(conn.query_row("SELECT count(*) FROM drafts", [], |r| r.get(0))?))
        .expect("count")
}

/// Sends what is due and stops.
async fn drain(db: &Arc<DbHandle>, courier: &Arc<TestCourier>) {
    let worker = EventDrivenOutboxWorker::new();
    let courier: Arc<dyn Courier> = courier.clone();
    worker
        .settle_interrupted(db, &courier)
        .await
        .expect("settle");
    worker.send_due(db, &courier).await.expect("send");
}

#[test]
fn a_queued_mail_has_a_stable_message_id_and_can_be_taken_back_once() {
    let (db, account) = seed_db(465);
    let worker = EventDrivenOutboxWorker::new();
    let id = enqueue(&db, &worker, account, 30);
    let queued = row(&db, id);
    let message_id = queued.message_id.expect("message id");
    assert!(message_id.starts_with('<') && message_id.ends_with("@example.invalid>"));
    assert!(queued.send_at > now_ms());
    db.write_err::<_, ferripost_db::DbError>(|tx| {
        assert!(worker.cancel(tx, id).expect("cancel").is_some());
        assert!(worker.cancel(tx, id).expect("again").is_none());
        Ok(())
    })
    .expect("write");
}

#[tokio::test]
async fn a_sent_mail_is_booked_and_reported() {
    let (db, account) = seed_db(465);
    let worker = EventDrivenOutboxWorker::new();
    let first = enqueue(&db, &worker, account, 0);
    let second = enqueue(&db, &worker, account, 0);
    let later = enqueue(&db, &worker, account, 60);
    let courier = TestCourier::new(Ok(()));
    drain(&db, &courier).await;
    assert_eq!(*courier.sent.lock().expect("sent"), [first, second]);
    assert_eq!(
        *courier.told.lock().expect("told"),
        [format!("{first} sent"), format!("{second} sent")]
    );
    assert_eq!(row(&db, first).state, outbox_repo::OutboxState::Sent);
    assert_eq!(row(&db, later).state, outbox_repo::OutboxState::Pending);
    assert_eq!(booked(&db), 2);
}

#[tokio::test]
async fn a_mail_stays_sent_when_booking_the_result_fails() {
    let (db, account) = seed_db(465);
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
    let mut courier = TestCourier::new(Ok(()));
    Arc::get_mut(&mut courier).expect("own").booking_fails = true;
    drain(&db, &courier).await;
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Sent);
    assert_eq!(booked(&db), 0, "half a booking must not stay");
}

/// The Sent list keeps a mail of unknown fate and can make it a draft later.
#[tokio::test]
async fn a_failed_mail_without_a_draft_stays_within_reach() {
    let (db, account) = seed_db(465);
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
    let mut courier = TestCourier::new(Err(SendFailureKind::Permanent));
    Arc::get_mut(&mut courier).expect("own").booking_fails = true;
    drain(&db, &courier).await;
    drain(&db, &courier).await;
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Unknown);
    assert_eq!(courier.sent.lock().expect("sent").len(), 1);
    assert_eq!(
        *courier.told.lock().expect("told"),
        [format!("{id} unknown")]
    );
}

fn damage(db: &DbHandle, json: &str) {
    db.write(|tx| Ok(tx.execute("UPDATE outbox SET payload_json = ?1", [json])?))
        .expect("damage");
}

#[tokio::test]
async fn a_damaged_mail_is_never_sent_but_reported_and_kept() {
    let cut = r#"{"encrypt":true,"to":["bob@example.invalid"],"subject":"Hi","textBody":"Hel"#;
    let odd = r#"{"to":["bob@example.invalid"],"subject":"Hi","textBody":"Hello","cc":7}"#;
    for (json, subject, text) in [(cut, "", cut), (odd, "Hi", "Hello")] {
        let (db, account) = seed_db(465);
        let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
        damage(&db, json);
        let courier = TestCourier::new(Ok(()));
        drain(&db, &courier).await;
        assert!(courier.sent.lock().expect("sent").is_empty());
        assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Error);
        assert_eq!(
            *courier.told.lock().expect("told"),
            [format!("{id} failed")]
        );
        let kept: (String, String) = db
            .read(|conn| {
                Ok(conn.query_row("SELECT subject, text FROM drafts", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?)
            })
            .expect("draft");
        assert_eq!(kept, (subject.to_owned(), text.to_owned()));
    }
}

#[tokio::test]
async fn a_damaged_mail_that_was_being_sent_is_reported_as_unknown() {
    let (db, account) = seed_db(465);
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
    db.write_err(|tx| outbox_repo::claim_due_outbox(tx, now_ms(), 1))
        .expect("claim");
    damage(&db, "{");
    let courier = TestCourier::new(Ok(()));
    drain(&db, &courier).await;
    assert!(courier.sent.lock().expect("sent").is_empty());
    assert_eq!(
        *courier.told.lock().expect("told"),
        [format!("{id} unknown")]
    );
}

#[test]
fn what_is_left_of_a_damaged_mail_keeps_its_encryption() {
    let whole = serde_json::to_string(&OutboxPayload {
        encrypt: Some(true),
        ..payload()
    })
    .expect("json");
    assert!(OutboxPayload::read(&whole).is_ok());
    let rescued = OutboxPayload::read(&whole[..whole.len() - 1]).expect_err("damaged");
    assert_eq!(rescued.encrypt, Some(true));
    assert_eq!(rescued.text_body, whole[..whole.len() - 1]);
}

#[tokio::test]
async fn a_passing_error_is_tried_again_and_reported_only_at_the_end() {
    let (db, account) = seed_db(465);
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
    let courier = TestCourier::new(Err(SendFailureKind::Retry));
    drain(&db, &courier).await;
    let waiting = row(&db, id);
    assert_eq!(waiting.state, outbox_repo::OutboxState::Pending);
    assert_eq!(waiting.attempts, 1);
    assert!(waiting.send_at > now_ms() + 20_000);
    assert!(courier.told.lock().expect("told").is_empty());

    db.write(|tx| {
        Ok(tx.execute(
            "UPDATE outbox SET attempts = ?1, send_at = ?2",
            [MAX_SEND_ATTEMPTS - 1, now_ms()],
        )?)
    })
    .expect("last attempt");
    drain(&db, &courier).await;
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Error);
    assert_eq!(
        *courier.told.lock().expect("told"),
        [format!("{id} failed")]
    );
}

fn all_due(db: &DbHandle) {
    db.write(|tx| Ok(tx.execute("UPDATE outbox SET send_at = ?1", [now_ms()])?))
        .expect("time passes");
}

#[tokio::test]
async fn without_a_connection_mails_wait_and_then_go_out_once() {
    let (db, account) = seed_db(465);
    let worker = EventDrivenOutboxWorker::new();
    let ids = [
        enqueue(&db, &worker, account, 0),
        enqueue(&db, &worker, account, 0),
    ];
    let mine = TestCourier::new(Ok(()));
    let courier: Arc<dyn Courier> = mine.clone();
    let told = || std::mem::take(&mut *mine.told.lock().expect("told"));
    mine.in_reach.store(false, Ordering::SeqCst);

    // One try is enough to know it for both.
    worker.send_due(&db, &courier).await.expect("send");
    assert_eq!(*mine.sent.lock().expect("sent"), [ids[0]]);
    assert_eq!(told(), [format!("{ids:?} wait, news: true")]);

    // Far more looks than there are attempts, and no mail is touched.
    for _ in 0..3 * MAX_SEND_ATTEMPTS {
        all_due(&db);
        worker.send_due(&db, &courier).await.expect("send");
        assert_eq!(
            told(),
            [
                format!("look for {account}"),
                format!("{ids:?} wait, news: false")
            ]
        );
        for id in ids {
            let row = row(&db, id);
            assert_eq!(row.state, outbox_repo::OutboxState::Pending);
            assert_eq!(row.attempts, 0);
            assert!(row.send_at > now_ms() + 20_000);
        }
    }
    assert_eq!(mine.sent.lock().expect("sent").len(), 1);
    assert_eq!(booked(&db), 0, "no draft beside it");

    // One is taken back, then the connection is there.
    db.write_err(|tx| worker.cancel(tx, ids[1]))
        .expect("cancel")
        .expect("still waits");
    mine.in_reach.store(true, Ordering::SeqCst);
    all_due(&db);
    worker.send_due(&db, &courier).await.expect("send");
    worker.send_due(&db, &courier).await.expect("nothing left");
    assert_eq!(*mine.sent.lock().expect("sent"), [ids[0], ids[0]]);
    assert_eq!(
        told(),
        [format!("look for {account}"), format!("{} sent", ids[0])]
    );
    assert_eq!(row(&db, ids[1]).state, outbox_repo::OutboxState::Canceled);
}

/// The tries that a server problem allows are the same with a gap between.
#[tokio::test]
async fn a_server_problem_still_ends_after_five_tries() {
    let (db, account) = seed_db(465);
    let worker = EventDrivenOutboxWorker::new();
    let id = enqueue(&db, &worker, account, 0);
    let mine = TestCourier::new(Err(SendFailureKind::Retry));
    let courier: Arc<dyn Courier> = mine.clone();
    for attempt in 1..=MAX_SEND_ATTEMPTS {
        assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Pending);
        for in_reach in [false, true] {
            mine.in_reach.store(in_reach, Ordering::SeqCst);
            all_due(&db);
            worker.send_due(&db, &courier).await.expect("send");
        }
        assert_eq!(row(&db, id).attempts, attempt);
    }
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Error);
}

#[tokio::test]
async fn after_a_restart_a_mail_that_waited_is_shown_before_it_goes_out() {
    let (db, account) = seed_db(465);
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
    let courier = TestCourier::new(Ok(()));
    courier.in_reach.store(false, Ordering::SeqCst);
    drain(&db, &courier).await;

    courier.in_reach.store(true, Ordering::SeqCst);
    db.write_err(|tx| outbox_repo::hold_waiting_outbox(tx, now_ms()))
        .expect("as after a start");
    drain(&db, &courier).await;
    assert_eq!(courier.sent.lock().expect("sent").len(), 1, "not yet");
    db.write_err(|tx| outbox_repo::resume_overdue(tx, id, now_ms(), now_ms()))
        .expect("the user saw it");
    drain(&db, &courier).await;
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Sent);
}

#[tokio::test]
async fn uncertain_and_refused_mails_are_never_sent_again() {
    for (kind, state) in [
        (SendFailureKind::Unknown, outbox_repo::OutboxState::Unknown),
        (SendFailureKind::Permanent, outbox_repo::OutboxState::Error),
    ] {
        let (db, account) = seed_db(465);
        let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account, 0);
        let courier = TestCourier::new(Err(kind));
        drain(&db, &courier).await;
        drain(&db, &courier).await;
        assert_eq!(row(&db, id).state, state);
        assert_eq!(courier.sent.lock().expect("sent").len(), 1);
        assert_eq!(courier.told.lock().expect("told").len(), 1);
    }
}

#[tokio::test]
async fn an_interrupted_mail_is_settled_before_anything_is_sent() {
    let (db, account) = seed_db(465);
    let worker = EventDrivenOutboxWorker::new();
    let stuck = enqueue(&db, &worker, account, 0);
    db.write_err(|tx| outbox_repo::claim_due_outbox(tx, now_ms(), 1))
        .expect("claim");
    let fresh = enqueue(&db, &worker, account, 0);
    let courier = TestCourier::new(Ok(()));
    drain(&db, &courier).await;
    assert_eq!(*courier.sent.lock().expect("sent"), [fresh]);
    assert_eq!(row(&db, stuck).state, outbox_repo::OutboxState::Unknown);
    assert_eq!(
        *courier.told.lock().expect("told"),
        [format!("{stuck} unknown"), format!("{fresh} sent")]
    );
}

/// Gmail and Outlook keep the copy themselves. A second one would show twice.
#[test]
fn only_a_plain_imap_server_gets_a_copy_for_sent() {
    for (provider, copies) in [("imap", 1), ("gmail", 0)] {
        let (db, account) = seed_db(465);
        db.write(|tx| Ok(tx.execute("UPDATE accounts SET provider = ?1", [provider])?))
            .expect("provider");
        db.write_err(|tx| file_sent_copy(tx, account, b"Subject: s\r\n\r\ntext"))
            .expect("filed");
        let ops = db
            .read_err(|conn| outbox_repo::list_ready_ops(conn, account, i64::MAX))
            .expect("ops");
        assert_eq!(ops.len(), copies, "{provider}");
    }
}

/// Colleagues find the answer where they look for it. A shared mailbox that has
/// no Sent folder leaves it with the user.
#[test]
fn the_copy_of_a_shared_mailbox_lies_there() {
    let (db, account) = seed_db(465);
    let shared = ferripost_db::repos::NewSharedMailbox {
        login_id: account,
        email: "info@example.invalid".to_owned(),
        account_name: "Info".to_owned(),
        root: None,
        created_at: 0,
    };
    let info = db
        .write(|tx| {
            tx.execute("UPDATE accounts SET provider = 'imap'", [])?;
            ferripost_db::repos::add_shared_mailbox(tx, &shared)
        })
        .expect("shared");
    let copies = |of| {
        db.write_err(|tx| file_sent_copy(tx, info, b"Subject: s\r\n\r\ntext"))
            .expect("filed");
        let ops = db.read_err(|conn| outbox_repo::list_ready_ops(conn, of, i64::MAX));
        ops.expect("ops").len()
    };
    assert_eq!(copies(account), 1);
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO folders(account_id, path, special_use) VALUES (?1, 'Shared/info/Sent', '\\Sent')",
            [info],
        )?)
    })
    .expect("folder");
    assert_eq!(copies(info), 1);
}

/// A mail that missed its time is reported and stays until the user saw it.
#[tokio::test]
async fn an_overdue_mail_is_reported_and_not_sent() {
    let (db, account) = seed_db(465);
    let worker = Arc::new(EventDrivenOutboxWorker::new());
    let late = enqueue(&db, &worker, account, 0);
    db.write_err(|tx| outbox_repo::hold_waiting_outbox(tx, now_ms() + 1))
        .expect("held");
    let courier = TestCourier::new(Ok(()));
    let running = tokio::spawn({
        let (worker, db, courier) = (worker.clone(), db.clone(), courier.clone());
        async move { worker.run(db, courier).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while courier.told.lock().expect("told").is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("told in time");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*courier.told.lock().expect("told"), ["overdue"]);
    assert_eq!(row(&db, late).state, outbox_repo::OutboxState::Pending);
    worker.cancellation_token().cancel();
    running.await.expect("join").expect("run");
}

/// The timer stands still while a computer sleeps, so a long wait has to look
/// at the clock in between.
#[tokio::test(start_paused = true)]
async fn a_long_wait_looks_at_the_clock_in_between() {
    let (db, account) = seed_db(465);
    let worker = Arc::new(EventDrivenOutboxWorker::new());
    let id = enqueue(&db, &worker, account, 0);
    let hours = 8 * 3_600_000;
    db.write_err(|tx| outbox_repo::reschedule_outbox(tx, id, now_ms() + hours, true))
        .expect("planned");
    let courier = TestCourier::new(Ok(()));
    let running = tokio::spawn({
        let (worker, db, courier) = (worker.clone(), db.clone(), courier.clone());
        async move { worker.run(db, courier).await }
    });
    tokio::time::sleep(LONGEST_NAP).await;
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Pending);
    // Its time has come after a sleep, and nobody wakes the worker.
    db.write_err(|tx| outbox_repo::reschedule_outbox(tx, id, now_ms(), true))
        .expect("due");
    // Far less than the eight hours of the timer.
    for _ in 0..20 {
        tokio::time::sleep(LONGEST_NAP).await;
    }
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Sent);
    worker.cancellation_token().cancel();
    running.await.expect("join").expect("run");
}

#[tokio::test]
async fn the_worker_wakes_up_for_new_mail() {
    let (db, account) = seed_db(465);
    let worker = Arc::new(EventDrivenOutboxWorker::new());
    let courier = TestCourier::new(Ok(()));
    let running = tokio::spawn({
        let (worker, db, courier) = (worker.clone(), db.clone(), courier.clone());
        async move { worker.run(db, courier).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let id = enqueue(&db, &worker, account, 0);
    worker.wake();
    tokio::time::timeout(Duration::from_secs(5), async {
        while courier.told.lock().expect("told").is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("sent in time");
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Sent);
    assert_eq!(*courier.told.lock().expect("told"), [format!("{id} sent")]);
    worker.cancellation_token().cancel();
    running.await.expect("join").expect("run");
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
    assert_eq!(att.bytes().as_deref(), Some(&b"TOP-SECRET-CONTENT"[..]));
    let debug = format!("{att:?}");
    assert!(!debug.contains("TOP-SECRET"), "content leaked: {debug}");
    assert!(!debug.contains("VFBP"), "base64 leaked: {debug}");
    assert!(debug.contains("secret.pdf"));
    assert!(debug.contains("application/pdf"));
}

/// Sends a bare message over the real SMTP transport.
struct WireCourier(SmtpConfig);

impl Courier for WireCourier {
    fn send(&self, _row: &OutboxRecord, payload: &OutboxPayload) -> SendFuture {
        let config = self.0.clone();
        let to = payload.to.clone();
        Box::pin(async move {
            let raw = format!("To: {}\r\n\r\nHello\r\n", to.join(", ")).into_bytes();
            let envelope =
                OutgoingEnvelope::new("t@example.invalid", to, vec![], vec![]).expect("envelope");
            WireSmtpTransport::new()
                .send_mail(&config, &envelope, &raw, &CancellationToken::new())
                .await
        })
    }
}

/// A server that drops the line right after the body may have taken the mail,
/// so the mail must end as `Unknown` and never go out again.
#[tokio::test]
async fn a_connection_lost_after_the_body_leaves_the_outcome_unknown() {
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

    let (db, account_id) = seed_db(i64::from(port));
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
    let id = enqueue(&db, &EventDrivenOutboxWorker::new(), account_id, 0);
    let worker = EventDrivenOutboxWorker::new();
    let courier: Arc<dyn Courier> = Arc::new(WireCourier(smtp_cfg));
    worker.send_due(&db, &courier).await.expect("send");
    assert_eq!(row(&db, id).state, outbox_repo::OutboxState::Unknown);
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("server must finish")
        .expect("server join");
}
