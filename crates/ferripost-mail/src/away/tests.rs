//! Runs against a small ManageSieve server in memory. The ignored test at the
//! end takes a real one.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

use super::*;
use crate::imap::{ImapAuth, ImapTlsMode, LoopbackPinning};
use crate::loopback_tls::MemoryPinStore;

const EXTENSIONS: &str = "fileinto vacation relational date include";
const RULES: &str = "require \"fileinto\"; fileinto \"Bob\"; stop;";

#[derive(Default)]
struct Scripts {
    stored: BTreeMap<String, String>,
    active: Option<String>,
    /// Commands in the order they came, without the scripts.
    commands: Vec<String>,
    /// The connection ends when this command comes.
    dies_at: Option<&'static str>,
    refuses: Option<&'static str>,
}

struct Server {
    port: u16,
    scripts: Arc<Mutex<Scripts>>,
}

impl Server {
    async fn start(extensions: &'static str, stored: &[(&str, &str)], active: &str) -> Self {
        let stored = stored
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()));
        let scripts = Arc::new(Mutex::new(Scripts {
            stored: stored.collect(),
            active: Some(active.to_owned()).filter(|name| !name.is_empty()),
            ..Default::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let acceptor = crate::imap::tests::test_acceptor();
        let shared = Arc::clone(&scripts);
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let hello = "\"IMPLEMENTATION\" \"Test\"\r\n\"STARTTLS\"\r\nOK\r\n";
                tcp.write_all(hello.as_bytes()).await.expect("greeting");
                let mut command = [0; 10];
                if tcp.read_exact(&mut command).await.is_err() {
                    continue;
                }
                assert_eq!(&command, b"STARTTLS\r\n");
                tcp.write_all(b"OK \"Begin\"\r\n").await.expect("answer");
                let Ok(tls) = acceptor.accept(tcp).await else {
                    continue;
                };
                serve(BufReader::new(tls), extensions, &shared).await;
            }
        });
        Self { port, scripts }
    }

    fn config(&self) -> WireImapConfig {
        config(self.port, "ada@x.example", "geheim")
    }

    fn change<T>(&self, change: impl FnOnce(&mut Scripts) -> T) -> T {
        change(&mut self.scripts.lock().expect("lock"))
    }

    fn active(&self) -> Option<String> {
        self.change(|scripts| scripts.active.clone())
    }

    fn commands(&self) -> Vec<String> {
        self.change(|scripts| std::mem::take(&mut scripts.commands))
    }
}

async fn serve(
    mut io: BufReader<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>,
    extensions: &str,
    scripts: &Mutex<Scripts>,
) {
    let mut answer = format!("\"SASL\" \"PLAIN\"\r\n\"SIEVE\" \"{extensions}\"\r\nOK\r\n");
    loop {
        if io.write_all(answer.as_bytes()).await.is_err() || io.flush().await.is_err() {
            return;
        }
        let mut line = String::new();
        if io.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let line = line.trim_end();
        let verb = line.split(' ').next().unwrap_or_default().to_owned();
        let name = line.split('"').nth(1).unwrap_or_default().to_owned();
        let mut script = String::new();
        if let Some((_, length)) = line
            .strip_suffix("+}")
            .and_then(|line| line.rsplit_once('{'))
        {
            let mut bytes = vec![0; length.parse().expect("length")];
            io.read_exact(&mut bytes).await.expect("script");
            script = String::from_utf8(bytes).expect("text");
            io.read_line(&mut String::new()).await.expect("line end");
        }
        let mut scripts = scripts.lock().expect("lock");
        if verb != "AUTHENTICATE" {
            scripts
                .commands
                .push(format!("{verb} {name}").trim_end().to_owned());
        }
        if scripts.dies_at == Some(verb.as_str()) {
            return;
        }
        if scripts.refuses == Some(verb.as_str()) {
            "NO (QUOTA) \"Too much\"\r\n".clone_into(&mut answer);
            continue;
        }
        answer = match verb.as_str() {
            "AUTHENTICATE" => {
                let sent = line.split('"').nth(3).unwrap_or_default();
                let sent = base64::engine::general_purpose::STANDARD.decode(sent);
                if sent.expect("base64") == b"\0ada@x.example\0geheim" {
                    "OK\r\n".to_owned()
                } else {
                    "NO \"Wrong\"\r\n".to_owned()
                }
            }
            "LISTSCRIPTS" => {
                let mut list = String::new();
                for name in scripts.stored.keys() {
                    let active = scripts.active.as_ref() == Some(name);
                    list += &format!("\"{name}\"{}\r\n", if active { " ACTIVE" } else { "" });
                }
                list + "OK\r\n"
            }
            "GETSCRIPT" => match scripts.stored.get(&name) {
                Some(script) => format!("{{{}}}\r\n{script}\r\nOK\r\n", script.len()),
                None => "NO (NONEXISTENT)\r\n".to_owned(),
            },
            "PUTSCRIPT" => {
                scripts.stored.insert(name, script);
                "OK\r\n".to_owned()
            }
            "SETACTIVE" => {
                scripts.active = Some(name).filter(|name| !name.is_empty());
                "OK\r\n".to_owned()
            }
            _ => return,
        };
    }
}

fn config(port: u16, user: &str, password: &str) -> WireImapConfig {
    WireImapConfig {
        host: "127.0.0.1".to_owned(),
        port,
        tls_mode: ImapTlsMode::StartTls,
        auth: ImapAuth::Password {
            user: user.to_owned(),
            password: Zeroizing::new(password.to_owned()),
        },
        loopback_pinning: Some(LoopbackPinning {
            pin_store: Arc::new(MemoryPinStore::new()),
            account_id: 1,
        }),
        connect_timeout: Duration::from_secs(5),
        io_timeout: Duration::from_secs(5),
        max_literal_bytes: 1024,
    }
}

fn reply(text: &str) -> AwayReply {
    AwayReply {
        first_day: "2026-12-30".parse().expect("day"),
        last_day: "2027-01-05".parse().expect("day"),
        subject: "Weg – bis bald".to_owned(),
        text: text.to_owned(),
    }
}

async fn on(server: &Server, reply: &AwayReply) -> Result<AwayState, AwayError> {
    let cancel = CancellationToken::new();
    let addresses = ["ada@x.example".to_owned()];
    turn_on(&server.config(), reply, &addresses, &chrono::Utc, &cancel).await
}

async fn off(server: &Server) -> Result<AwayState, AwayError> {
    turn_off(&server.config(), &CancellationToken::new()).await
}

async fn state(server: &Server) -> Result<AwayState, AwayError> {
    read(&server.config(), &CancellationToken::new()).await
}

#[tokio::test]
async fn the_rules_keep_running_and_come_back_untouched() {
    let server = Server::start(EXTENSIONS, &[("sogo", RULES), ("old", "keep;")], "sogo").await;
    let before = state(&server).await.expect("read");
    assert_eq!((before.on, before.reply), (false, None));
    assert_eq!(before.rules.as_deref(), Some("sogo"));

    let first = reply("Ich bin weg.\n\nAda");
    let now = on(&server, &first).await.expect("on");
    assert_eq!((now.on, now.reply.as_ref()), (true, Some(&first)));
    assert_eq!(server.active().as_deref(), Some(SCRIPT_NAME));
    let script = server.change(|scripts| scripts.stored[SCRIPT_NAME].clone());
    assert!(script.ends_with("include :personal :optional \"sogo\";\r\n"));

    // A change while it is on keeps the rules from before.
    let second = reply("Doch länger.");
    let now = on(&server, &second).await.expect("change");
    assert_eq!(now.rules.as_deref(), Some("sogo"));
    assert_eq!(now.reply.as_ref(), Some(&second));

    let after = off(&server).await.expect("off");
    assert!(!after.on);
    assert_eq!(after.reply, Some(second), "kept for the next time");
    assert_eq!(server.active().as_deref(), Some("sogo"));
    let changed: Vec<String> = server
        .commands()
        .into_iter()
        .filter(|command| command.starts_with("PUT") || command.starts_with("SET"))
        .collect();
    let put = format!("PUTSCRIPT {SCRIPT_NAME}");
    let set = format!("SETACTIVE {SCRIPT_NAME}");
    assert_eq!(
        changed,
        [put.clone(), set, put, "SETACTIVE sogo".to_owned()]
    );
    server.change(|scripts| {
        assert_eq!(scripts.stored["sogo"], RULES);
        assert_eq!(scripts.stored["old"], "keep;");
    });
}

#[tokio::test]
async fn without_rules_nothing_is_active_afterwards() {
    let server = Server::start("vacation relational date", &[], "").await;
    on(&server, &reply("Weg")).await.expect("on");
    off(&server).await.expect("off");
    assert_eq!(server.active(), None);
    // Off once more changes nothing.
    server.commands();
    off(&server).await.expect("off");
    assert!(!server.commands().iter().any(|c| c.starts_with("SET")));
}

#[tokio::test]
async fn rules_that_answer_themselves_are_left_alone() {
    let nested = [("main", "include \"more\";"), ("more", "vacation \"weg\";")];
    for (scripts, active, clash) in [
        (&nested[..], "main", Clash::Reply),
        (&[("sogo", "reject \"no\";")], "sogo", Clash::Reject),
    ] {
        let server = Server::start(EXTENSIONS, scripts, active).await;
        assert_eq!(state(&server).await.expect("read").clash, Some(clash));
        let refused = on(&server, &reply("Weg")).await;
        assert_eq!(refused, Err(AwayError::Clash(clash)));
        assert_eq!(server.active().as_deref(), Some(active));
        assert!(!server.commands().iter().any(|c| c.starts_with("PUT")));
    }
}

#[tokio::test]
async fn another_program_that_takes_over_switches_the_reply_off() {
    let server = Server::start(EXTENSIONS, &[("sogo", RULES)], "sogo").await;
    on(&server, &reply("Weg")).await.expect("on");
    server.change(|scripts| scripts.active = Some("sogo".to_owned()));
    assert!(!state(&server).await.expect("read").on);
    // Rules that were deleted elsewhere are not asked for again.
    on(&server, &reply("Weg")).await.expect("on");
    server.change(|scripts| scripts.stored.remove("sogo"));
    assert_eq!(state(&server).await.expect("read").rules, None);
    off(&server).await.expect("off");
    assert_eq!(server.active(), None);
}

#[tokio::test]
async fn a_script_of_others_under_the_same_name_is_not_replaced() {
    let server = Server::start(EXTENSIONS, &[(SCRIPT_NAME, "keep;")], SCRIPT_NAME).await;
    assert_eq!(on(&server, &reply("Weg")).await, Err(AwayError::Refused));
    assert_eq!(off(&server).await, Err(AwayError::Refused));
    server.change(|scripts| assert_eq!(scripts.stored[SCRIPT_NAME], "keep;"));
    assert_eq!(server.active().as_deref(), Some(SCRIPT_NAME));
}

#[tokio::test]
async fn a_failure_never_leaves_the_rules_behind() {
    for (verb, refused) in [
        ("PUTSCRIPT", true),
        ("SETACTIVE", true),
        ("PUTSCRIPT", false),
        ("SETACTIVE", false),
    ] {
        let server = Server::start(EXTENSIONS, &[("sogo", RULES)], "sogo").await;
        server.change(|scripts| {
            if refused {
                scripts.refuses = Some(verb);
            } else {
                scripts.dies_at = Some(verb);
            }
        });
        let error = on(&server, &reply("Weg")).await.expect_err("fails");
        assert_eq!(error == AwayError::Refused, refused, "{verb}: {error}");
        assert_eq!(server.active().as_deref(), Some("sogo"));
    }
}

#[tokio::test]
async fn servers_that_lack_something_are_told_apart() {
    let server = Server::start("vacation fileinto", &[], "").await;
    assert_eq!(state(&server).await, Err(AwayError::NotOffered));
    // Without "include" the rules could not go on.
    let server = Server::start("vacation relational date", &[("sogo", RULES)], "sogo").await;
    assert_eq!(on(&server, &reply("Weg")).await, Err(AwayError::NotOffered));
    assert_eq!(server.active().as_deref(), Some("sogo"));

    let cancel = CancellationToken::new();
    let wrong = config(server.port, "ada@x.example", "falsch");
    assert_eq!(read(&wrong, &cancel).await, Err(AwayError::SignIn));
    let free = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = free.local_addr().expect("address").port();
    drop(free);
    let nobody = config(port, "ada@x.example", "geheim");
    assert_eq!(read(&nobody, &cancel).await, Err(AwayError::NoAnswer));
}

#[tokio::test]
async fn the_password_never_goes_out_without_encryption() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let seen = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.expect("accept");
        tcp.write_all(b"\"SASL\" \"PLAIN\"\r\n\"SIEVE\" \"vacation relational date\"\r\nOK\r\n")
            .await
            .expect("greeting");
        let mut sent = Vec::new();
        tcp.read_to_end(&mut sent).await.expect("read");
        sent
    });
    let result = read(&config(port, "ada", "geheim"), &CancellationToken::new()).await;
    assert_eq!(result, Err(AwayError::NotOffered));
    assert!(seen.await.expect("server").is_empty());
}

/// Needs a server on this computer, with the password "geheim":
/// `FERRIPOST_SIEVE_USER=ada@x.example cargo test -p ferripost-mail -- --ignored real_server`
#[tokio::test]
#[ignore = "needs a mail server"]
async fn real_server_takes_the_script_and_gives_it_back() {
    let user = std::env::var("FERRIPOST_SIEVE_USER").expect("FERRIPOST_SIEVE_USER");
    let config = config(SIEVE_PORT, &user, "geheim");
    let cancel = CancellationToken::new();
    let before = read(&config, &cancel).await.expect("read");
    let today = chrono::Local::now().date_naive();
    let mut reply = reply("Hallo,\n\n.\n\"; discard; # \\ ${x}\nGrüße, Ada");
    (reply.first_day, reply.last_day) = (today, today);
    let addresses = [user.clone(), "info@x.example".to_owned()];
    let on = turn_on(&config, &reply, &addresses, &chrono::Local, &cancel).await;
    let on = on.expect("on");
    assert_eq!(
        (on.on, on.reply, &on.rules),
        (true, Some(reply), &before.rules)
    );
    if std::env::var_os("FERRIPOST_SIEVE_STAY_ON").is_none() {
        let off = turn_off(&config, &cancel).await.expect("off");
        assert_eq!((off.on, off.rules), (false, before.rules));
    }
}
