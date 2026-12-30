//! Loopback-TLS tests for the wire IMAP client: a scripted mock IMAP server
//! over real tokio-rustls sockets (rcgen cert + `MemoryPinStore` TOFU pinning).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use ferripost_core::{AccountId, AppError, FolderId};
use ferripost_db::DbHandle;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::{ImapAuth, ImapTlsMode, LoopbackPinning, WireImapConfig, WireImapSession};
use crate::imap::wire_parse::testkit::{extract_parens, in_ranges, parse_set, split_tokens};
use crate::imap::{
    ImapSession, ImapSyncBatch, ImapSyncEngineHandle, PriorityScheduler, SyncPriority,
};
use crate::loopback_tls::MemoryPinStore;

const USER: &str = "user@example.com";
const SECRET: &str = "s3cret-test-token";
const CAPS_FULL: &str =
    "IMAP4rev1 STARTTLS ENABLE CONDSTORE QRESYNC UIDPLUS MOVE SPECIAL-USE X-GM-EXT-1 AUTH=PLAIN";
const CAPS_PLAIN: &str = "IMAP4rev1 STARTTLS SPECIAL-USE AUTH=PLAIN";
const UIDNEXT: u32 = 3;
const HIGHESTMODSEQ: u64 = 200;
const VANISHED: &str = "1,5:8";

/// Unwrap a test operation result with its error visible on failure.
fn ok<T>(result: Result<T, AppError>) -> T {
    result.expect("wire operation failed")
}

/// Invert a test operation result, expecting failure.
fn err<T: std::fmt::Debug>(result: Result<T, AppError>) -> AppError {
    result.expect_err("expected operation to fail")
}

struct MockMsg {
    uid: u32,
    flags: &'static str,
    internal_date: &'static str,
    envelope: String,
    headers: &'static [u8],
    raw: &'static [u8],
    bodystructure: &'static str,
    parts: &'static [(&'static str, &'static [u8])],
    mod_seq: u64,
}

struct Opts {
    implicit_tls: bool,
    caps: &'static str,
    xoauth2: bool,
    challenge: bool,
    reject_starttls: bool,
    refuse_qresync: bool,
    hang: bool,
    /// What the server reports while the client waits with IDLE.
    idle_news: Option<&'static str>,
    messages: Vec<MockMsg>,
}

struct Server {
    port: u16,
    commands: Arc<Mutex<Vec<String>>>,
}

const RAW_1: &[u8] = b"From: Alice <alice@example.com>\r\nTo: Bob <bob@example.net>\r\nSubject: Hello World\r\nDate: 06 May 2023 18:48:30 +0200\r\nMessage-ID: <m1@example.com>\r\nIn-Reply-To: <m0@example.com>\r\nReferences: <m0@example.com> <m00@example.com>\r\nList-Unsubscribe: <mailto:leave@example.com>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nBody line one.\r\n";
const HEADERS_1: &[u8] = b"Message-ID: <m1@example.com>\r\nIn-Reply-To: <m0@example.com>\r\nReferences: <m0@example.com> <m00@example.com>\r\nList-Unsubscribe: <mailto:leave@example.com>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\n";
const ENVELOPE_1: &str = "\"06 May 2023 18:48:30 +0200\" \"Hello World\" ((\"Alice\" NIL \"alice\" \"example.com\")) ((\"Alice\" NIL \"alice\" \"example.com\")) ((\"Alice\" NIL \"alice\" \"example.com\")) ((\"Bob\" NIL \"bob\" \"example.net\")) NIL NIL \"<m0@example.com>\" \"<m1@example.com>\"";
const RAW_2: &[u8] = b"From: Carol <carol@example.org>\r\nTo: Bob <bob@example.net>\r\nSubject: Report\r\nMessage-ID: <m2@example.com>\r\n\r\n--mix\r\n--alt\r\nplain\r\n--alt\r\n<p>html</p>\r\n--alt--\r\n--mix\r\npdf\r\n--mix--\r\n";
const ENVELOPE_2: &str = "\"06 May 2023 19:00:00 +0200\" \"Report\" ((\"Carol\" NIL \"carol\" \"example.org\")) NIL NIL ((\"Bob\" NIL \"bob\" \"example.net\")) NIL NIL NIL \"<m2@example.com>\"";
// Multipart children are concatenated WITHOUT spaces per RFC 3501
// (`body-type-mpart = 1*body SP media-subtype`), matching imap-proto and real
// servers (Dovecot); a space before the media subtype is required.
const BS_2: &str = "(((\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 5 1 NIL NIL NIL NIL)(\"TEXT\" \"HTML\" (\"CHARSET\" \"utf-8\") NIL NIL \"7BIT\" 20 1 NIL NIL NIL NIL) \"ALTERNATIVE\" (\"BOUNDARY\" \"alt\") NIL NIL NIL)(\"APPLICATION\" \"PDF\" (\"NAME\" \"doc.pdf\") NIL NIL \"BASE64\" 100 NIL (\"ATTACHMENT\" (\"FILENAME\" \"doc.pdf\")) NIL NIL) \"MIXED\" (\"BOUNDARY\" \"mix\") NIL NIL NIL)";
const PART_PLAIN: &[u8] = b"Plain body.";
const PART_HTML: &[u8] = b"<p>Html body</p>";
const PART_PDF: &[u8] = b"%PDF-1.4 synthetic";

fn fixture_messages() -> Vec<MockMsg> {
    vec![
        MockMsg {
            uid: 1,
            flags: "\\Seen",
            internal_date: "06-May-2023 18:48:30 +0200",
            envelope: ENVELOPE_1.into(),
            headers: HEADERS_1,
            raw: RAW_1,
            bodystructure: "",
            parts: &[("1", RAW_1)],
            mod_seq: 100,
        },
        MockMsg {
            uid: 2,
            flags: "\\Flagged \\Answered",
            internal_date: "06-May-2023 19:00:00 +0200",
            envelope: ENVELOPE_2.into(),
            headers: b"Message-ID: <m2@example.com>\r\n\r\n",
            raw: RAW_2,
            bodystructure: BS_2,
            parts: &[("1.1", PART_PLAIN), ("1.2", PART_HTML), ("2", PART_PDF)],
            mod_seq: 200,
        },
    ]
}

fn default_opts() -> Opts {
    Opts {
        implicit_tls: true,
        caps: CAPS_FULL,
        xoauth2: false,
        challenge: false,
        reject_starttls: false,
        refuse_qresync: false,
        hang: false,
        idle_news: None,
        messages: fixture_messages(),
    }
}

fn test_config(port: u16, implicit_tls: bool, xoauth2: bool) -> WireImapConfig {
    let secret = Zeroizing::new(SECRET.to_owned());
    let auth = if xoauth2 {
        ImapAuth::XOAuth2 {
            user: USER.to_owned(),
            access_token: secret,
        }
    } else {
        ImapAuth::Password {
            user: USER.to_owned(),
            password: secret,
        }
    };
    WireImapConfig {
        host: "127.0.0.1".to_owned(),
        port,
        tls_mode: if implicit_tls {
            ImapTlsMode::ImplicitTls
        } else {
            ImapTlsMode::StartTls
        },
        auth,
        loopback_pinning: Some(LoopbackPinning {
            pin_store: Arc::new(MemoryPinStore::new()),
            account_id: 1,
        }),
        connect_timeout: Duration::from_secs(5),
        io_timeout: Duration::from_secs(5),
        max_literal_bytes: 64 * 1024 * 1024,
    }
}

fn get_commands(server: &Server) -> Vec<String> {
    server.commands.lock().expect("lock").clone()
}

fn has_command(commands: &[String], needle: &str) -> bool {
    commands.iter().any(|c| c.contains(needle))
}

// --- Mock server plumbing -------------------------------------------------

fn record(rec: &Arc<Mutex<Vec<String>>>, line: &str) {
    if let Ok(mut guard) = rec.lock() {
        guard.push(line.to_owned());
    }
}
async fn write_str<S: AsyncRead + AsyncWrite + Unpin>(io: &mut BufReader<S>, s: &str) {
    write_bytes(io, s.as_bytes()).await;
}
async fn write_bytes<S: AsyncRead + AsyncWrite + Unpin>(io: &mut BufReader<S>, bytes: &[u8]) {
    let _ = io.get_mut().write_all(bytes).await;
    let _ = io.get_mut().flush().await;
}
async fn read_line<S: AsyncRead + Unpin>(io: &mut BufReader<S>) -> Option<String> {
    let mut line = String::new();
    match io.read_line(&mut line).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end().to_owned()),
    }
}

pub(crate) fn test_acceptor() -> tokio_rustls::TlsAcceptor {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
    let cert_der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
    let key_der =
        rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).expect("key");
    let cfg = rustls::ServerConfig::builder_with_provider(ferripost_core::hybrid_crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .expect("server cert");
    tokio_rustls::TlsAcceptor::from(Arc::new(cfg))
}

async fn spawn_server(opts: Opts) -> Server {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let rec = Arc::clone(&commands);
    let acceptor = test_acceptor();
    tokio::spawn(async move { serve(listener, acceptor, opts, rec).await });
    Server { port, commands }
}

async fn serve(
    listener: TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    opts: Opts,
    rec: Arc<Mutex<Vec<String>>>,
) {
    let Ok((tcp, _)) = listener.accept().await else {
        return;
    };
    if opts.hang {
        // Accept and never respond: clients must rely on cancellation.
        std::future::pending::<()>().await;
        return;
    }
    let greeting = format!("* OK [CAPABILITY {}] mock ready\r\n", opts.caps);
    if opts.implicit_tls {
        let Ok(tls) = acceptor.accept(tcp).await else {
            return;
        };
        let mut io = BufReader::new(tls);
        write_str(&mut io, &greeting).await;
        session(&mut io, opts, &rec).await;
        return;
    }
    // Plaintext phase: the client may send ONLY the STARTTLS command.
    let mut io = BufReader::new(tcp);
    write_str(&mut io, &greeting).await;
    let Some(line) = read_line(&mut io).await else {
        return;
    };
    record(&rec, &format!("PLAIN {line}"));
    let tag = line.split(' ').next().unwrap_or("");
    if opts.reject_starttls || !line.to_ascii_uppercase().contains("STARTTLS") {
        write_str(&mut io, &format!("{tag} NO refused before TLS\r\n")).await;
        return;
    }
    write_str(&mut io, &format!("{tag} OK Begin TLS negotiation\r\n")).await;
    let tcp = io.into_inner();
    let Ok(tls) = acceptor.accept(tcp).await else {
        return;
    };
    let mut tls_io = BufReader::new(tls);
    session(&mut tls_io, opts, &rec).await;
}

async fn session<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    opts: Opts,
    rec: &Arc<Mutex<Vec<String>>>,
) {
    // RFC 7162 mock state: whether the client issued ENABLE QRESYNC.
    let mut qresync_enabled = false;
    loop {
        let Some(line) = read_line(io).await else {
            return;
        };
        record(rec, &line);
        let mut parts = line.splitn(2, ' ');
        let tag = parts.next().unwrap_or("");
        let cmd = parts.next().unwrap_or("");
        let upper = cmd.to_ascii_uppercase();
        if upper.starts_with("CAPABILITY") {
            write_str(
                io,
                &format!("* CAPABILITY {}\r\n{tag} OK done\r\n", opts.caps),
            )
            .await;
        } else if upper.starts_with("LOGIN") {
            let user_q = format!("\"{USER}\"");
            let secret_q = format!("\"{SECRET}\"");
            let ok = !opts.xoauth2 && cmd.contains(&user_q) && cmd.contains(&secret_q);
            write_str(
                io,
                &format!("{tag} {} login\r\n", if ok { "OK" } else { "NO" }),
            )
            .await;
        } else if upper.starts_with("AUTHENTICATE") {
            if opts.challenge {
                write_str(io, "+ \r\n").await;
                let _ = read_line(io).await;
            }
            let expected = base64::engine::general_purpose::STANDARD
                .encode(format!("user={USER}\x01auth=Bearer {SECRET}\x01\x01"));
            let ok = opts.xoauth2 && cmd.contains(&expected);
            write_str(
                io,
                &format!("{tag} {} auth\r\n", if ok { "OK" } else { "NO" }),
            )
            .await;
        } else if upper.starts_with("ENABLE") {
            let wants_qresync = upper.contains("QRESYNC");
            let wants_condstore = upper.contains("CONDSTORE");
            let caps_upper = opts.caps.to_ascii_uppercase();
            if wants_qresync && opts.refuse_qresync {
                write_str(io, &format!("{tag} BAD QRESYNC refused\r\n")).await;
                continue;
            }
            let mut enabled = String::new();
            if wants_qresync && caps_upper.contains("QRESYNC") {
                enabled.push_str("QRESYNC");
                qresync_enabled = true;
            }
            if wants_condstore && caps_upper.contains("CONDSTORE") {
                if !enabled.is_empty() {
                    enabled.push(' ');
                }
                enabled.push_str("CONDSTORE");
            }
            if enabled.is_empty() {
                write_str(io, &format!("{tag} BAD unknown enable\r\n")).await;
            } else {
                write_str(
                    io,
                    &format!("* ENABLED {enabled}\r\n{tag} OK enable done\r\n"),
                )
                .await;
            }
        } else if upper.starts_with("NAMESPACE") {
            let answer = "* NAMESPACE ((\"\" \"/\")) ((\"Shared/\" \"/\")) NIL";
            write_str(io, &format!("{answer}\r\n{tag} OK done\r\n")).await;
        } else if upper.starts_with("LIST \"\" \"SHARED/*") {
            let info = "* LIST (\\HasChildren) \"/\" Shared/info@linden.example";
            let sent = format!("{info}/Sent");
            let place = "* LIST (\\Noselect) \"/\" Shared";
            write_str(
                io,
                &format!("{place}\r\n{info}\r\n{sent}\r\n{tag} OK done\r\n"),
            )
            .await;
        } else if upper.starts_with("LIST") {
            write_str(
                io,
                &format!(
                    "* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\Sent) \"/\" Sent\r\n{tag} OK list done\r\n"
                ),
            )
            .await;
        } else if upper.starts_with("SELECT") || upper.starts_with("EXAMINE") {
            write_str(
                io,
                &format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY 42] UIDs valid\r\n* OK [UIDNEXT {UIDNEXT}] next\r\n* OK [HIGHESTMODSEQ {HIGHESTMODSEQ}] highest\r\n* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n{tag} OK [READ-WRITE] SELECT completed\r\n",
                    opts.messages.len()
                ),
            )
            .await;
        } else if upper.starts_with("UID FETCH") {
            handle_fetch(io, tag, cmd, &opts, qresync_enabled).await;
        } else if upper.starts_with("UID SEARCH") {
            let hits = if upper.contains("RETURN (MIN)") {
                format!("* ESEARCH (TAG \"{tag}\") UID MIN 2\r\n")
            } else {
                "* SEARCH 7 2 5\r\n".to_owned()
            };
            write_str(io, &format!("{hits}{tag} OK search done\r\n")).await;
        } else if upper == "IDLE" {
            // Status lines that say nothing about new mail come first.
            write_str(io, "+ idling\r\n* OK still here\r\n").await;
            if let Some(news) = opts.idle_news {
                write_str(io, news).await;
            }
            assert_eq!(read_line(io).await.as_deref(), Some("DONE"));
            write_str(io, &format!("{tag} OK idle done\r\n")).await;
        } else if upper.starts_with("APPEND") {
            let n: usize = cmd
                .rfind('{')
                .and_then(|i| cmd[i + 1..].trim_end_matches('}').parse().ok())
                .unwrap_or(0);
            write_str(io, "+ OK send literal\r\n").await;
            let mut buf = vec![0u8; n + 2];
            if io.read_exact(&mut buf).await.is_err() {
                return;
            }
            record(rec, &format!("APPEND-LITERAL {n} bytes"));
            write_str(
                io,
                &format!("{tag} OK [APPENDUID 42 {UIDNEXT}] appended\r\n"),
            )
            .await;
        } else if upper.starts_with("UID ") || upper.starts_with("EXPUNGE") {
            // STORE/COPY/MOVE/EXPUNGE: recorded above; acknowledge generically.
            write_str(io, &format!("{tag} OK done\r\n")).await;
        } else {
            write_str(io, &format!("{tag} BAD unknown command\r\n")).await;
        }
    }
}

async fn handle_fetch<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut BufReader<S>,
    tag: &str,
    cmd: &str,
    opts: &Opts,
    qresync_enabled: bool,
) {
    let rest = cmd["UID FETCH ".len()..].trim();
    let (set, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let ranges = parse_set(set);
    let items = extract_parens(rest).unwrap_or("");
    let changed_since = rest.find("CHANGEDSINCE ").and_then(|i| {
        rest[i + "CHANGEDSINCE ".len()..]
            .split([' ', ')'])
            .next()
            .and_then(|s| s.parse::<u64>().ok())
    });
    if rest.contains("VANISHED") {
        // RFC 7162 §3.2.3: VANISHED requires ENABLE QRESYNC first.
        if !qresync_enabled {
            write_str(io, &format!("{tag} BAD QRESYNC not enabled\r\n")).await;
            return;
        }
        write_str(
            io,
            &format!("* VANISHED (EARLIER) {VANISHED}\r\n{tag} OK done\r\n"),
        )
        .await;
        return;
    }
    fn literal(head: String, data: &[u8]) -> Vec<u8> {
        let mut v = format!("{head} {{{}}}\r\n", data.len()).into_bytes();
        v.extend_from_slice(data);
        v
    }
    let tokens = split_tokens(items);
    let mut seq = 0u32;
    for msg in &opts.messages {
        if !in_ranges(msg.uid, &ranges) || changed_since.is_some_and(|cs| msg.mod_seq <= cs) {
            continue;
        }
        seq += 1;
        let mut out = format!("* {seq} FETCH (").into_bytes();
        let mut first = true;
        for tok in &tokens {
            let attr: Vec<u8> = match tok.as_str() {
                "UID" => format!("UID {}", msg.uid).into_bytes(),
                "FLAGS" => format!("FLAGS ({})", msg.flags).into_bytes(),
                "INTERNALDATE" => format!("INTERNALDATE \"{}\"", msg.internal_date).into_bytes(),
                "RFC822.SIZE" => format!("RFC822.SIZE {}", msg.raw.len()).into_bytes(),
                "ENVELOPE" => format!("ENVELOPE ({})", msg.envelope).into_bytes(),
                "MODSEQ" => format!("MODSEQ ({})", msg.mod_seq).into_bytes(),
                "X-GM-MSGID" => format!("X-GM-MSGID {}", 1000 + msg.uid).into_bytes(),
                "X-GM-THRID" => format!("X-GM-THRID {}", 2000 + msg.uid).into_bytes(),
                "BODYSTRUCTURE" => format!("BODYSTRUCTURE {}", msg.bodystructure).into_bytes(),
                t if t.starts_with("BODY.PEEK[HEADER.FIELDS") => literal(
                    "BODY[HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES LIST-UNSUBSCRIBE LIST-UNSUBSCRIBE-POST)]".to_owned(),
                    msg.headers,
                ),
                "BODY.PEEK[]" => literal("BODY[]".to_owned(), msg.raw),
                t if t.starts_with("BODY.PEEK[") => {
                    let part = &t["BODY.PEEK[".len()..t.len().saturating_sub(1)];
                    let content = msg
                        .parts
                        .iter()
                        .find(|(id, _)| *id == part)
                        .map(|(_, c)| *c)
                        .unwrap_or(b"");
                    literal(format!("BODY[{part}]"), content)
                }
                _ => continue,
            };
            if !first {
                out.push(b' ');
            }
            first = false;
            out.extend_from_slice(&attr);
        }
        out.extend_from_slice(b")\r\n");
        write_bytes(io, &out).await;
    }
    write_str(io, &format!("{tag} OK fetch done\r\n")).await;
}

// --- Tests -----------------------------------------------------------------

#[tokio::test]
async fn implicit_tls_login_list_select() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    let folders = ok(session.list_folders(&cancel).await);
    assert_eq!(folders.len(), 2);
    assert_eq!(folders[0].path, "INBOX");
    assert_eq!(folders[0].delimiter.as_deref(), Some("/"));
    assert_eq!(folders[1].path, "Sent");
    assert_eq!(folders[1].special_use.as_deref(), Some("\\Sent"));

    let status = ok(session.select("INBOX", &cancel).await);
    assert_eq!(status.uidvalidity, 42);
    assert_eq!(status.uidnext, u64::from(UIDNEXT));
    assert_eq!(status.highest_modseq, Some(HIGHESTMODSEQ));
    assert_eq!(status.exists, 2);
    assert!(status.condstore, "CONDSTORE advertised");
    assert!(status.qresync, "QRESYNC advertised independently");
    assert_eq!(ok(session.current_uidvalidity("INBOX", &cancel).await), 42);
}

#[tokio::test]
async fn shared_mailboxes_are_found_where_the_server_says() {
    let cancel = CancellationToken::new();
    let mut opts = default_opts();
    let quiet = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(quiet.port, true, false));
    assert!(ok(crate::imap::find_shared_mailboxes(&session, &cancel).await).is_empty());
    assert!(!has_command(&get_commands(&quiet), "NAMESPACE"));

    opts.caps = "IMAP4rev1 NAMESPACE";
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let found = ok(crate::imap::find_shared_mailboxes(&session, &cancel).await);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].root, "Shared/info@linden.example");
    assert_eq!(found[0].name, "info@linden.example");
}

#[tokio::test]
async fn starttls_xoauth2_never_authenticates_before_tls() {
    let mut opts = default_opts();
    opts.implicit_tls = false;
    opts.xoauth2 = true;
    opts.challenge = true;
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, false, true));
    let cancel = CancellationToken::new();

    assert_eq!(ok(session.list_folders(&cancel).await).len(), 2);

    let commands = get_commands(&server);
    let plain: Vec<&String> = commands
        .iter()
        .filter(|c| c.starts_with("PLAIN "))
        .collect();
    assert_eq!(
        plain.len(),
        1,
        "only STARTTLS may cross plaintext: {plain:?}"
    );
    assert!(plain[0].contains("STARTTLS"));
    assert!(
        commands
            .iter()
            .any(|c| !c.starts_with("PLAIN ") && c.contains("AUTHENTICATE XOAUTH2")),
        "XOAUTH2 must happen inside TLS: {commands:?}"
    );
    assert!(
        !has_command(&commands, "LOGIN"),
        "LOGIN leaked: {commands:?}"
    );

    // A server refusing STARTTLS must fail closed.
    let mut opts = default_opts();
    opts.implicit_tls = false;
    opts.reject_starttls = true;
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, false, false));
    let error = err(session.list_folders(&CancellationToken::new()).await);
    assert!(matches!(error, AppError::PolicyDenied));
}

#[tokio::test]
async fn fetch_envelopes_complete_snapshot() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    let batch = ok(session.fetch_envelopes("INBOX", 1, 2, &cancel).await);
    let ImapSyncBatch::CompleteSnapshot {
        uid_start,
        uid_end,
        envelopes,
    } = batch
    else {
        panic!("expected CompleteSnapshot");
    };
    assert_eq!((uid_start, uid_end), (1, 2));
    assert_eq!(envelopes.len(), 2);

    let first = &envelopes[0];
    assert_eq!(first.uid, 1);
    assert_eq!(first.subject.as_deref(), Some("Hello World"));
    assert_eq!(first.from_addr.as_deref(), Some("alice@example.com"));
    assert_eq!(first.from_name.as_deref(), Some("Alice"));
    assert_eq!(first.to[0].address, "bob@example.net");
    assert!(first.seen);
    assert!(!first.flagged);
    assert_eq!(first.message_id.as_deref(), Some("<m1@example.com>"));
    assert_eq!(first.in_reply_to.as_deref(), Some("<m0@example.com>"));
    assert_eq!(
        first.references,
        vec![
            "<m0@example.com>".to_owned(),
            "<m00@example.com>".to_owned()
        ]
    );
    assert!(first.list_unsubscribe);
    assert_eq!(
        first.list_unsubscribe_url.as_deref(),
        Some("<mailto:leave@example.com>")
    );
    assert!(first.list_unsubscribe_post);
    assert_eq!(first.size, Some(RAW_1.len() as i64));
    assert_eq!(first.mod_seq, Some(100));
    assert_eq!(first.gm_msgid.as_deref(), Some("1001"));
    assert_eq!(first.gm_thrid.as_deref(), Some("2001"));
    // ENVELOPE date and INTERNALDATE describe the same instant.
    assert_eq!(first.date, first.internal_date);
    assert!(first.date.is_some());

    let second = &envelopes[1];
    assert_eq!(second.uid, 2);
    assert!(second.flagged);
    assert!(second.answered);
    assert!(!second.seen);
    assert_eq!(second.mod_seq, Some(200));
}

#[tokio::test]
async fn fetch_raw_bodystructure_and_part() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    assert_eq!(ok(session.fetch_raw("INBOX", 1, &cancel).await), RAW_1);

    let parts = ok(session.fetch_bodystructure("INBOX", 2, &cancel).await);
    assert_eq!(parts.len(), 3, "parts: {parts:?}");
    assert_eq!(parts[0].part_id, "1.1");
    assert_eq!(parts[0].mime_type, "text/plain");
    assert_eq!(parts[1].part_id, "1.2");
    assert_eq!(parts[1].mime_type, "text/html");
    assert_eq!(parts[2].part_id, "2");
    assert_eq!(parts[2].mime_type, "application/pdf");
    assert_eq!(parts[2].filename.as_deref(), Some("doc.pdf"));

    assert_eq!(
        ok(session.fetch_part("INBOX", 2, "1.1", &cancel).await),
        PART_PLAIN
    );
    assert_eq!(
        ok(session.fetch_part("INBOX", 2, "2", &cancel).await),
        PART_PDF
    );
}

#[tokio::test]
async fn changed_since_and_vanished() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    let updates = ok(session.fetch_changed_since("INBOX", 150, &cancel).await);
    assert_eq!(updates.len(), 1, "only mod_seq > 150: {updates:?}");
    assert_eq!(updates[0].uid, 2);
    assert_eq!(updates[0].mod_seq, 200);
    assert!(updates[0].flagged);
    assert!(updates[0].answered);
    assert!(!updates[0].seen);

    let vanished = ok(session.fetch_vanished("INBOX", 100, &cancel).await);
    assert_eq!(vanished.len(), 2);
    assert_eq!((vanished[0].start, vanished[0].end), (1, 1));
    assert_eq!((vanished[1].start, vanished[1].end), (5, 8));
}

#[tokio::test]
async fn store_move_delete_append_roundtrip() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    ok(session
        .store_flags("INBOX", &[1, 2], &["\\Seen".to_owned()], &[], &cancel)
        .await);
    ok(session
        .move_messages("INBOX", &[1, 2], "Sent", &cancel)
        .await);
    ok(session.delete_messages("INBOX", &[2], &cancel).await);
    ok(session
        .append_message("INBOX", &["\\Seen".to_owned()], RAW_1, &cancel)
        .await);

    let commands = get_commands(&server);
    assert!(
        has_command(&commands, "UID STORE 1:2 +FLAGS.SILENT (\\Seen)"),
        "{commands:?}"
    );
    assert!(
        has_command(&commands, "UID MOVE 1:2 \"Sent\""),
        "MOVE capability must be used: {commands:?}"
    );
    assert!(
        has_command(&commands, "UID STORE 2 +FLAGS.SILENT (\\Deleted)"),
        "{commands:?}"
    );
    assert!(
        has_command(&commands, "UID EXPUNGE 2"),
        "UIDPLUS must be used: {commands:?}"
    );
    assert!(
        has_command(&commands, "APPEND \"INBOX\" (\\Seen)"),
        "{commands:?}"
    );
    assert!(
        has_command(&commands, &format!("APPEND-LITERAL {} bytes", RAW_1.len())),
        "literal must arrive intact: {commands:?}"
    );

    // Without MOVE/UIDPLUS the client must fall back to COPY+STORE only.
    let mut opts = default_opts();
    opts.caps = CAPS_PLAIN;
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    ok(session.move_messages("INBOX", &[1], "Sent", &cancel).await);
    ok(session.delete_messages("INBOX", &[1], &cancel).await);
    let commands = get_commands(&server);
    assert!(
        has_command(&commands, "UID COPY 1 \"Sent\""),
        "{commands:?}"
    );
    assert!(
        has_command(&commands, "UID STORE 1 +FLAGS.SILENT (\\Deleted)"),
        "{commands:?}"
    );
    assert!(
        !commands.iter().any(|c| c.ends_with(" EXPUNGE")),
        "never expunge unrelated messages: {commands:?}"
    );
    assert!(!has_command(&commands, "UID EXPUNGE"));
}

#[tokio::test]
async fn end_to_end_sync_ingests_into_db() {
    let server = spawn_server(default_opts()).await;
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (account_id, folder_id) = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                 VALUES('t','t@example.invalid','imap','password','127.0.0.1',993,'127.0.0.1',465,0)",
                [],
            )?;
            let acc = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO folders(account_id,path,special_use,uidnext,sync_mode)
                 VALUES(?1,'INBOX','\\Inbox',1,'full')",
                rusqlite::params![acc],
            )?;
            Ok((acc, tx.last_insert_rowid()))
        })
        .expect("seed");

    let session = Arc::new(WireImapSession::new(test_config(server.port, true, false)));
    let engine = ImapSyncEngineHandle::new(
        AccountId::try_from(account_id).expect("acc"),
        session,
        PriorityScheduler::new(CancellationToken::new()),
        Arc::clone(&db),
    );
    ok(engine
        .sync_with_priority(
            FolderId::try_from(folder_id).expect("fid"),
            SyncPriority::Normal,
            &CancellationToken::new(),
        )
        .await);

    let (count, uidnext, subject, from_addr) = db
        .read(|conn| {
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM messages WHERE folder_id=?1",
                [folder_id],
                |r| r.get(0),
            )?;
            let uidnext: Option<i64> = conn.query_row(
                "SELECT uidnext FROM folders WHERE id=?1",
                [folder_id],
                |r| r.get(0),
            )?;
            let (subject, from_addr): (Option<String>, Option<String>) = conn.query_row(
                "SELECT subject,from_addr FROM messages WHERE folder_id=?1 AND uid=1",
                [folder_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok((count, uidnext, subject, from_addr))
        })
        .expect("read");
    assert_eq!(count, 2, "both messages ingested over the wire");
    assert_eq!(uidnext, Some(i64::from(UIDNEXT)));
    assert_eq!(subject.as_deref(), Some("Hello World"));
    assert_eq!(from_addr.as_deref(), Some("alice@example.com"));
}

#[tokio::test]
async fn security_rejections_and_redaction() {
    // Debug output must never leak secrets.
    let debug = format!("{:?}", test_config(993, true, false));
    assert!(!debug.contains(SECRET), "password leaked: {debug}");
    assert!(debug.contains("[REDACTED]"));
    let debug = format!("{:?}", test_config(993, true, true));
    assert!(!debug.contains(SECRET), "token leaked: {debug}");

    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    // CR/LF injection in mailbox paths, flags and part specifiers.
    let error = err(session.select("INBOX\r\nA999 LOGOUT", &cancel).await);
    assert!(matches!(error, AppError::InvalidInput));
    let error = err(session
        .store_flags(
            "INBOX",
            &[1],
            &["\\Seen\r\nA999 LOGOUT".to_owned()],
            &[],
            &cancel,
        )
        .await);
    assert!(matches!(error, AppError::InvalidInput));
    for bad in ["1] (BODY[])", "1..2", "", ".1", "1.", "a1"] {
        let error = err(session.fetch_part("INBOX", 1, bad, &cancel).await);
        assert!(matches!(error, AppError::InvalidInput), "part {bad:?}");
    }
    let error = err(session.fetch_envelopes("INBOX", 0, 5, &cancel).await);
    assert!(matches!(error, AppError::InvalidInput));

    // No injected command may have reached the server.
    assert!(
        !has_command(&get_commands(&server), "A999"),
        "injection reached server"
    );
}

#[tokio::test]
async fn cancelled_token_aborts_hung_server() {
    let mut opts = default_opts();
    opts.hang = true;
    let server = spawn_server(opts).await;
    let session = Arc::new(WireImapSession::new(test_config(server.port, true, false)));
    let cancel = CancellationToken::new();

    let worker = {
        let session = Arc::clone(&session);
        let cancel = cancel.clone();
        tokio::spawn(async move { session.list_folders(&cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .expect("cancellation must be prompt")
        .expect("join");
    assert!(matches!(result, Err(AppError::Cancelled)));
}

// --- ENABLE QRESYNC / CONDSTORE --------------------------------------

#[tokio::test]
async fn enable_qresync_sent_and_honored() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();
    let status = ok(session.select("INBOX", &cancel).await);
    assert!(status.qresync, "ENABLE QRESYNC must succeed: {status:?}");
    assert!(status.condstore);
    let commands = get_commands(&server);
    assert!(
        has_command(&commands, "ENABLE QRESYNC"),
        "ENABLE QRESYNC must be sent: {commands:?}"
    );
    // VANISHED now works (QRESYNC was enabled).
    let vanished = ok(session.fetch_vanished("INBOX", 100, &cancel).await);
    assert_eq!(vanished.len(), 2);
}

#[tokio::test]
async fn enable_qresync_refused_keeps_qresync_false_and_connection_alive() {
    let mut opts = default_opts();
    opts.refuse_qresync = true;
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();
    let status = ok(session.select("INBOX", &cancel).await);
    assert!(
        !status.qresync,
        "qresync must stay false when ENABLE is refused"
    );
    // VANISHED without QRESYNC → tagged BAD → PolicyDenied (not Unavailable),
    // and the connection stays alive for subsequent commands.
    let error = err(session.fetch_vanished("INBOX", 100, &cancel).await);
    assert!(
        matches!(error, AppError::PolicyDenied),
        "tagged BAD must map to PolicyDenied, got {error:?}"
    );
    // Connection still alive: a subsequent LIST must succeed without reconnect.
    let folders = ok(session.list_folders(&cancel).await);
    assert_eq!(folders.len(), 2);
}

#[tokio::test]
async fn malformed_envelope_keeps_uid_and_does_not_block_newer_mail() {
    let mut opts = default_opts();
    opts.messages[0].envelope = "(((((((((((((((((((((((((((((((((((((".into();
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    for end in [1, 2] {
        let batch = ok(session
            .fetch_envelopes("INBOX", 1, end, &CancellationToken::new())
            .await);
        let ImapSyncBatch::CompleteSnapshot { envelopes, .. } = batch else {
            panic!("snapshot")
        };
        assert_eq!(envelopes.len(), end as usize);
        assert_eq!(envelopes[0].uid, 1);
        assert!(envelopes[0].seen);
        if end == 2 {
            assert_eq!(envelopes[1].subject.as_deref(), Some("Report"));
        }
    }
    assert!(has_command(
        &get_commands(&server),
        "(UID FLAGS RFC822.SIZE)"
    ));
}

#[tokio::test]
async fn oversized_envelope_drains_literals_and_recovers_uid_without_losing_newer_mail() {
    let mut opts = default_opts();
    opts.messages[0].envelope = "x".repeat(1024 * 1024 + 17);
    opts.messages[0].headers = b"A0003 OK fake completion\r\n* 2 FETCH (UID 99)\r\n";
    let server = spawn_server(opts).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();
    let batch = ok(session.fetch_envelopes("INBOX", 1, 2, &cancel).await);
    let ImapSyncBatch::CompleteSnapshot { envelopes, .. } = batch else {
        panic!("snapshot")
    };
    assert_eq!(envelopes.len(), 2);
    assert_eq!(envelopes[0].uid, 1);
    assert!(envelopes[0].seen);
    assert_eq!(envelopes[1].subject.as_deref(), Some("Report"));
    assert!(has_command(
        &get_commands(&server),
        "(UID FLAGS RFC822.SIZE)"
    ));
    assert_eq!(ok(session.list_folders(&cancel).await).len(), 2);
}

#[tokio::test]
async fn whole_messages_arrive_in_one_batch() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();

    let batch = ok(session.fetch_raw_batch("INBOX", &[1, 2, 9], &cancel).await);
    assert_eq!(batch, vec![(1, RAW_1.to_vec()), (2, RAW_2.to_vec())]);
    let fetches = get_commands(&server)
        .iter()
        .filter(|line| line.contains("UID FETCH"))
        .count();
    assert_eq!(fetches, 1);
}

#[tokio::test]
async fn period_search_works_with_and_without_esearch() {
    const SINCE_MS: i64 = 1_683_331_200_000; // 6 May 2023
    let cancel = CancellationToken::new();
    for (caps, command) in [
        (CAPS_PLAIN, "UID SEARCH SINCE 06-May-2023"),
        (
            "IMAP4rev1 AUTH=PLAIN ESEARCH",
            "UID SEARCH RETURN (MIN) SINCE 06-May-2023",
        ),
    ] {
        let server = spawn_server(Opts {
            caps,
            ..default_opts()
        })
        .await;
        let session = WireImapSession::new(test_config(server.port, true, false));
        let first = ok(session.first_uid_since("INBOX", SINCE_MS, &cancel).await);
        assert_eq!(first, Some(2), "{caps}");
        assert!(has_command(&get_commands(&server), command), "{caps}");
    }
}

#[tokio::test]
async fn idle_reports_new_mail_and_ends_after_the_limit() {
    const CAPS_IDLE: &str = "IMAP4rev1 AUTH=PLAIN IDLE";
    let cancel = CancellationToken::new();
    for (news, changed) in [
        (Some("* 3 EXISTS\r\n"), true),
        (Some("* 1 EXPUNGE\r\n"), true),
        (None, false),
    ] {
        let server = spawn_server(Opts {
            caps: CAPS_IDLE,
            idle_news: news,
            ..default_opts()
        })
        .await;
        let session = WireImapSession::new(test_config(server.port, true, false));
        let limit = Duration::from_millis(300);
        let seen = ok(session.wait_for_change("INBOX", limit, &cancel).await);
        assert_eq!(seen, changed, "{news:?}");
        // The connection stays usable.
        assert_eq!(ok(session.fetch_raw("INBOX", 1, &cancel).await), RAW_1);
    }
}

#[tokio::test]
async fn idle_needs_a_server_that_supports_it() {
    let server = spawn_server(default_opts()).await;
    let session = WireImapSession::new(test_config(server.port, true, false));
    let cancel = CancellationToken::new();
    let limit = Duration::from_secs(5);
    let error = err(session.wait_for_change("INBOX", limit, &cancel).await);
    assert_eq!(error, AppError::PolicyDenied);
}
