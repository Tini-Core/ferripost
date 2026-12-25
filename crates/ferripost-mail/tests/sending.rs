//! The sending path as a whole: the worker, the database file and the real
//! SMTP client against a server that fails at every step, and a process that
//! is killed again and again while it sends.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader as StdBufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferripost_core::AccountId;
use ferripost_db::repos::{self, OutboxRecord, OutboxState};
use ferripost_db::{DbHandle, DbKey};
use ferripost_mail::EventDrivenOutboxWorker;
use ferripost_mail::loopback_tls::{MemoryPinStore, PinningLoopbackVerifier};
use ferripost_mail::outbox::{Courier, OutboxPayload, SendFuture};
use ferripost_mail::smtp::{OutgoingEnvelope, SmtpConfig, SmtpTransport as _, WireSmtpTransport};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const ACCOUNT: i64 = 1;

/// The steps of a delivery at which the server can fail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Greeting,
    Ehlo,
    From,
    To,
    Data,
    Body,
    Done,
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    HangUp,
    Reply(u16),
}

/// How often each Message-ID arrived completely.
type Arrived = Arc<Mutex<BTreeMap<String, usize>>>;

/// How the connection is encrypted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tls {
    FromTheStart,
    /// The answers to EHLO and STARTTLS before the encryption begins.
    Upgrade(&'static str, &'static str),
}

/// A server that takes mail on this machine only. It counts a mail as arrived
/// as soon as it has read the closing dot, even if it then fails.
struct Server {
    port: u16,
    arrived: Arrived,
}

impl Server {
    async fn start(fault: Option<(Step, Fault)>, slow: bool, tls: Tls) -> Self {
        ferripost_core::ensure_hybrid_tls_provider().expect("provider");
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
        let chain = vec![cert.cert.der().clone()];
        let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der());
        let provider = ferripost_core::hybrid_crypto_provider();
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(chain, key.expect("key"))
            .expect("config");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let arrived = Arrived::default();
        let seen = Arc::clone(&arrived);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (acceptor, seen) = (acceptor.clone(), Arc::clone(&seen));
                tokio::spawn(async move {
                    // The client may be killed at any moment.
                    let _ = serve(tcp, acceptor, fault, slow, tls, seen).await;
                });
            }
        });
        Self { port, arrived }
    }

    fn arrivals(&self) -> BTreeMap<String, usize> {
        self.arrived.lock().expect("lock").clone()
    }
}

async fn serve(
    tcp: TcpStream,
    acceptor: tokio_rustls::TlsAcceptor,
    fault: Option<(Step, Fault)>,
    slow: bool,
    tls: Tls,
    arrived: Arrived,
) -> std::io::Result<()> {
    let mut tcp = tcp;
    if let Tls::Upgrade(ehlo, starttls) = tls {
        tcp.write_all(b"220 plain\r\n").await?;
        for (command, answer) in [("EHLO", ehlo), ("STARTTLS", starttls)] {
            let mut line = String::new();
            if BufReader::new(&mut tcp).read_line(&mut line).await? == 0 {
                return Ok(());
            }
            assert!(line.starts_with(command), "in plain text: {line}");
            tcp.write_all(answer.as_bytes()).await?;
        }
    }
    let mut stream = BufReader::new(acceptor.accept(tcp).await?);
    let mut step = Step::Greeting;
    let mut line = String::new();
    if tls != Tls::FromTheStart {
        // No second greeting: the client goes on with EHLO.
        stream.read_line(&mut line).await?;
        step = Step::Ehlo;
    }
    loop {
        let answer = match fault {
            Some((at, Fault::HangUp)) if at == step => return Ok(()),
            Some((at, Fault::Reply(code))) if at == step => code,
            _ => match step {
                Step::Greeting => 220,
                Step::Data => 354,
                _ => 250,
            },
        };
        if slow {
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        let answer = format!("{answer} answer\r\n");
        stream.get_mut().write_all(answer.as_bytes()).await?;
        stream.get_mut().flush().await?;
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        step = match line.split([' ', ':', '\r']).next().unwrap_or_default() {
            "EHLO" => Step::Ehlo,
            "MAIL" => Step::From,
            "RCPT" => Step::To,
            "DATA" => Step::Data,
            "QUIT" => return Ok(()),
            _ => {
                if matches!(fault, Some((Step::Body, _))) {
                    return Ok(());
                }
                let mut id = String::new();
                while line != ".\r\n" {
                    if let Some(found) = line.strip_prefix("Message-ID: ") {
                        id = found.trim().to_owned();
                    }
                    line.clear();
                    if stream.read_line(&mut line).await? == 0 {
                        return Ok(());
                    }
                }
                *arrived.lock().expect("lock").entry(id).or_default() += 1;
                Step::Done
            }
        };
    }
}

struct TestCourier(SmtpConfig);

impl TestCourier {
    fn to_port(port: u16) -> Arc<dyn Courier> {
        Self::with(port, true)
    }

    fn with(port: u16, implicit_tls: bool) -> Arc<dyn Courier> {
        let host = "127.0.0.1".to_owned();
        let verifier = PinningLoopbackVerifier::new(
            AccountId::try_from(ACCOUNT).expect("id"),
            host.clone(),
            port,
            Arc::new(MemoryPinStore::new()),
        );
        Arc::new(Self(SmtpConfig {
            host,
            port,
            implicit_tls,
            username: None,
            credential: None,
            xoauth2: false,
            loopback_verifier: Some(Arc::new(verifier)),
        }))
    }
}

impl Courier for TestCourier {
    fn send(&self, row: &OutboxRecord, payload: &OutboxPayload) -> SendFuture {
        let config = self.0.clone();
        let to = payload.to.clone();
        let id = row.message_id.clone().expect("id");
        Box::pin(async move {
            let raw = format!("Message-ID: {id}\r\n\r\n{}", "text\r\n".repeat(2_000));
            let envelope =
                OutgoingEnvelope::new("t@example.invalid", to, vec![], vec![]).expect("envelope");
            WireSmtpTransport::new()
                .send_mail(
                    &config,
                    &envelope,
                    raw.as_bytes(),
                    &CancellationToken::new(),
                )
                .await
        })
    }
}

fn open(path: &Path) -> Arc<DbHandle> {
    Arc::new(DbHandle::open(path, DbKey::new([5; 32])).expect("open"))
}

fn seed(path: &Path) -> Arc<DbHandle> {
    let db = open(path);
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES(?1,'t','t@example.invalid','imap','password','127.0.0.1',993,'127.0.0.1',465,0)",
            [ACCOUNT],
        )?)
    })
    .expect("account");
    db
}

fn enqueue(db: &DbHandle, worker: &EventDrivenOutboxWorker) -> i64 {
    let payload: OutboxPayload = serde_json::from_value(serde_json::json!({
        "to": ["friend@example.invalid"], "subject": "s", "textBody": "t",
    }))
    .expect("payload");
    let (id, _) = db
        .write_err(|tx| worker.enqueue(tx, ACCOUNT, &payload, Duration::ZERO))
        .expect("queued");
    worker.wake();
    id
}

fn row(db: &DbHandle, id: i64) -> OutboxRecord {
    let row = db.read_err(|c| repos::get_outbox(c, id)).expect("read");
    row.expect("a queued mail is never lost")
}

/// Whatever the server does, the stored state never claims more than is known.
#[tokio::test]
async fn a_server_that_fails_at_any_step_never_causes_a_second_mail() {
    use OutboxState::{Error, Pending, Sent, Unknown};
    let mut cases = vec![(None, Sent, 1)];
    for step in [Step::Greeting, Step::Ehlo, Step::From, Step::To, Step::Data] {
        cases.push((Some((step, Fault::HangUp)), Pending, 0));
        cases.push((Some((step, Fault::Reply(451))), Pending, 0));
        cases.push((Some((step, Fault::Reply(550))), Error, 0));
    }
    // A short mail fits into the network buffer, so the client has sent all of
    // it before it notices. It can't know that nothing arrived.
    cases.push((Some((Step::Body, Fault::HangUp)), Unknown, 0));
    cases.push((Some((Step::Done, Fault::HangUp)), Unknown, 1));
    // A clear answer: this server didn't keep the mail.
    cases.push((Some((Step::Done, Fault::Reply(451))), Pending, 1));
    cases.push((Some((Step::Done, Fault::Reply(550))), Error, 1));

    for (fault, state, arrivals) in cases {
        let server = Server::start(fault, false, Tls::FromTheStart).await;
        let settled = send_one(&server, true).await;
        assert_eq!(settled, state, "{fault:?}");
        let arrived = server.arrivals().values().sum::<usize>();
        assert_eq!(arrived, arrivals, "{fault:?}");
    }
}

/// Port 587: the connection starts in plain text. Nothing but the request to
/// encrypt it may go out before that has worked.
#[tokio::test]
async fn a_mail_never_goes_out_without_encryption() {
    use OutboxState::{Error, Pending, Sent};
    const OFFER: &str = "250-plain\r\n250 STARTTLS\r\n";
    let upgraded = Tls::Upgrade(OFFER, "220 go\r\n");
    let mut cases = vec![
        (None, upgraded, Sent, 1),
        // Someone on the way could have taken the offer out.
        (None, Tls::Upgrade("250 plain\r\n", ""), Error, 0),
        (None, Tls::Upgrade("550 no\r\n", ""), Error, 0),
        (None, Tls::Upgrade("451 later\r\n", ""), Pending, 0),
        (None, Tls::Upgrade(OFFER, "454 not now\r\n"), Pending, 0),
        (None, Tls::Upgrade(OFFER, "550 no\r\n"), Error, 0),
    ];
    for step in [Step::Ehlo, Step::From, Step::Data] {
        cases.push((Some((step, Fault::Reply(550))), upgraded, Error, 0));
    }
    for (fault, tls, state, arrivals) in cases {
        let server = Server::start(fault, false, tls).await;
        assert_eq!(send_one(&server, false).await, state, "{fault:?} {tls:?}");
        let arrived = server.arrivals().values().sum::<usize>();
        assert_eq!(arrived, arrivals, "{fault:?} {tls:?}");
    }
}

/// Sends one mail through the outbox. Returns its state after one attempt.
async fn send_one(server: &Server, implicit_tls: bool) -> OutboxState {
    let dir = tempfile::tempdir().expect("dir");
    let db = seed(&dir.path().join("mail.sqlite"));
    let worker = Arc::new(EventDrivenOutboxWorker::new());
    let id = enqueue(&db, &worker);
    let running = tokio::spawn({
        let (worker, db) = (Arc::clone(&worker), Arc::clone(&db));
        let courier = TestCourier::with(server.port, implicit_tls);
        async move { worker.run(db, courier).await }
    });
    let settled = async {
        loop {
            let now = row(&db, id);
            if now.attempts > 0 && now.state != OutboxState::Sending {
                return now.state;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let settled = tokio::time::timeout(Duration::from_secs(10), settled).await;
    worker.cancellation_token().cancel();
    running.await.expect("joined").expect("stopped");
    settled.expect("the attempt ends")
}

const DATABASE: &str = "FERRIPOST_TEST_CRASH_DATABASE";
const PORT: &str = "FERRIPOST_TEST_CRASH_PORT";

/// Not a test of its own: the process that the next test kills. It says on
/// stdout what the user was told is safe.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn victim() {
    let (Ok(database), Ok(port)) = (std::env::var(DATABASE), std::env::var(PORT)) else {
        return;
    };
    let db = open(Path::new(&database));
    let now = chrono::Utc::now().timestamp_millis();
    // As after a start: what waits goes out only once the user has seen it.
    db.write_err(|tx| {
        repos::hold_waiting_outbox(tx, now)?;
        for row in repos::overdue_outbox(tx, now)? {
            repos::resume_overdue(tx, row.id, now, now)?;
        }
        Ok::<_, ferripost_db::DbError>(())
    })
    .expect("resumed");
    let worker = Arc::new(EventDrivenOutboxWorker::new());
    let courier = TestCourier::to_port(port.parse().expect("port"));
    tokio::spawn({
        let (worker, db) = (Arc::clone(&worker), Arc::clone(&db));
        async move { worker.run(db, courier).await }
    });
    std::thread::spawn({
        let db = Arc::clone(&db);
        move || {
            loop {
                db.save_safety_copy().expect("copy");
            }
        }
    });
    let found = db.read_err(|c| repos::get_draft(c, "new")).expect("draft");
    let mut number = found.map_or(0, |draft| draft.text.parse::<u64>().expect("whole"));
    loop {
        number += 1;
        db.write_err(|tx| repos::upsert_draft(tx, "new", &number.to_string(), "", 1).map(|_| ()))
            .expect("saved");
        println!("\ndraft {number}");
        if number.is_multiple_of(4) {
            println!("\nmail {}", enqueue(&db, &worker));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killing_the_process_loses_nothing_and_sends_nothing_twice() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().canonicalize().expect("path").join("mail.sqlite");
    drop(seed(&path));
    let server = Server::start(None, true, Tls::FromTheStart).await;
    let (mut last_draft, mut mails) = (0, Vec::new());
    for round in 0..20_u64 {
        let mut child = Command::new(std::env::current_exe().expect("this test"))
            .args(["victim", "--exact", "--nocapture"])
            .env(DATABASE, &path)
            .env(PORT, server.port.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .expect("started");
        let output = child.stdout.take().expect("output");
        let reader = std::thread::spawn(move || {
            StdBufReader::new(output)
                .lines()
                .map_while(Result::ok)
                .collect::<Vec<_>>()
        });
        // Spread over the steps of the copy, the drafts and the sending.
        tokio::time::sleep(Duration::from_millis(500 + round * 37)).await;
        assert!(
            child.try_wait().expect("state").is_none(),
            "died on its own"
        );
        child.kill().expect("killed");
        child.wait().expect("gone");
        for line in reader.join().expect("read") {
            match line.split_once(' ') {
                Some(("draft", number)) => last_draft = number.parse().expect("number"),
                Some(("mail", id)) => mails.push(id.parse::<i64>().expect("id")),
                _ => {}
            }
        }
        let db = open(&path);
        let draft = db.read_err(|c| repos::get_draft(c, "new")).expect("read");
        let stored: u64 = draft.map_or(0, |draft| draft.text.parse().expect("whole"));
        assert!(stored >= last_draft, "{stored} after {last_draft}");
        let sound: String = db
            .read(|c| Ok(c.query_row("PRAGMA integrity_check", [], |row| row.get(0))?))
            .expect("check");
        assert_eq!(sound, "ok");
    }

    let db = open(&path);
    let mut arrived = server.arrivals();
    let (mut sent, mut open_fate) = (0, 0);
    assert!(mails.len() > 50, "only {} mails", mails.len());
    // The last one may be stored without having been reported.
    for id in 1..=*mails.last().expect("mails") + 1 {
        let Some(row) = db.read_err(|c| repos::get_outbox(c, id)).expect("read") else {
            assert!(!mails.contains(&id), "mail {id} is lost");
            continue;
        };
        let count = arrived
            .remove(row.message_id.as_deref().expect("id"))
            .unwrap_or(0);
        match row.state {
            OutboxState::Sent => {
                sent += 1;
                assert_eq!(count, 1, "mail {id} says it was sent");
            }
            OutboxState::Pending => assert_eq!(count, 0, "mail {id} would go out twice"),
            OutboxState::Unknown | OutboxState::Sending => {
                open_fate += 1;
                assert!(count <= 1, "mail {id} arrived {count} times");
            }
            other => panic!("mail {id} is {other:?}"),
        }
    }
    assert!(arrived.is_empty(), "sent without a record: {arrived:?}");
    assert!(sent > 20 && open_fate > 0, "{sent} sent, {open_fate} open");
    db.save_safety_copy().expect("a sound copy");
}
