//! Hardened SMTP sender with STRUCTURAL TLS and typed [`SendFailure`].
//!
//! Security & reliability invariants:
//! - **Structural TLS**: `PlainSmtpStream` exposes ONLY greeting/EHLO/STARTTLS
//!   and consumes itself in `upgrade_tls` to produce [`SecuredSmtpStream`].
//!   `auth`, `mail_from`, `rcpt_to` and `data` exist ONLY on
//!   `SecuredSmtpStream`, making plaintext credential or mail transmission
//!   unrepresentable at compile time.
//! - **Strict CRLF before DATA**: final wire bytes are validated with
//!   `ferripost_security::mime::has_strict_crlf` (no bare CR or bare LF) before
//!   dot-stuffing so dot-stuffing smuggling is impossible.
//! - **Bounded & cancellable I/O**: TCP connect, TLS handshakes (both implicit
//!   and STARTTLS), EVERY write, and EVERY read are bounded by timeouts and
//!   select against [`CancellationToken`].
//! - **Typed phase-aware failures**: [`SmtpTransport::send_mail`] returns
//!   `Result<SendResult, SendFailure>` carrying [`DeliveryPhase::PreData`] vs
//!   [`DeliveryPhase::PostData`]. A post-DATA disconnect is classified
//!   [`SendFailureKind::Unknown`] so the outbox NEVER auto-resends.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::AppError;
pub use ferripost_core::{DeliveryPhase, SendErrorKind, classify_send_error};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::loopback_tls::{PinningLoopbackVerifier, ensure_loopback_peer};

/// Default bound for all SMTP I/O operations (reads, writes, TLS handshakes).
pub const SMTP_IO_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the server may take to accept the whole mail. RFC 5321 (4.5.3.2.6)
/// asks for ten minutes: many servers scan the mail before they answer, and
/// giving up earlier leaves a delivered mail with an unknown fate.
pub const SMTP_ACCEPT_TIMEOUT: Duration = Duration::from_secs(600);
/// The mail is out when we say goodbye, so nobody waits for the answer.
const SMTP_QUIT_TIMEOUT: Duration = Duration::from_secs(2);
/// The mail is written in parts of this size, each within [`SMTP_IO_TIMEOUT`],
/// so that a slow line can still carry large attachments.
const SMTP_CHUNK_BYTES: usize = 64 * 1024;
/// Bound for the initial TCP connect.
pub const SMTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How an outbox send failure is classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendFailureKind {
    /// No connection to the server came about — wait for it.
    NoConnection,
    /// Transient, pre-DATA — retry with backoff.
    Retry,
    /// Socket drop during/after DATA — outcome uncertain, never auto-resend.
    Unknown,
    /// 5xx / auth / configuration / invalid input — permanent.
    Permanent,
}

impl From<SendFailureKind> for SendErrorKind {
    fn from(kind: SendFailureKind) -> Self {
        match kind {
            SendFailureKind::NoConnection => Self::NoConnection,
            SendFailureKind::Retry => Self::Transient,
            SendFailureKind::Unknown => Self::Unknown,
            SendFailureKind::Permanent => Self::Permanent,
        }
    }
}

impl From<SendErrorKind> for SendFailureKind {
    fn from(kind: SendErrorKind) -> Self {
        match kind {
            SendErrorKind::NoConnection => Self::NoConnection,
            SendErrorKind::Transient => Self::Retry,
            SendErrorKind::Unknown => Self::Unknown,
            SendErrorKind::Permanent => Self::Permanent,
        }
    }
}

/// Typed send failure carrying its classification and delivery phase.
#[derive(Debug, Clone)]
pub struct SendFailure {
    pub kind: SendFailureKind,
    pub phase: DeliveryPhase,
    pub message: String,
}

impl SendFailure {
    pub fn new(kind: SendFailureKind, phase: DeliveryPhase, message: String) -> Self {
        Self {
            kind,
            phase,
            message,
        }
    }

    /// Classify from an SMTP response code and the delivery phase.
    pub fn from_response(response_code: Option<u16>, phase: DeliveryPhase, error: &str) -> Self {
        let kind = classify_send_error(response_code, phase);
        Self {
            kind: kind.into(),
            phase,
            message: error.to_owned(),
        }
    }

    /// The server is out of reach, so it has nothing of the mail.
    pub fn no_connection(message: &str) -> Self {
        Self::new(
            SendFailureKind::NoConnection,
            DeliveryPhase::PreData,
            message.to_owned(),
        )
    }

    pub fn cancelled(phase: DeliveryPhase) -> Self {
        Self {
            kind: match phase {
                DeliveryPhase::PreData => SendFailureKind::Retry,
                DeliveryPhase::PostData => SendFailureKind::Unknown,
            },
            phase,
            message: "cancelled".to_owned(),
        }
    }
}

impl fmt::Display for SendFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} ({:?}): {}", self.kind, self.phase, self.message)
    }
}

impl std::error::Error for SendFailure {}

impl From<SendFailure> for AppError {
    fn from(failure: SendFailure) -> Self {
        match failure.kind {
            SendFailureKind::Permanent => AppError::PolicyDenied,
            SendFailureKind::NoConnection | SendFailureKind::Retry | SendFailureKind::Unknown => {
                AppError::Unavailable
            }
        }
    }
}

/// Boxed future returned by [`SmtpTransport::send_mail`].
pub type SmtpSendFuture<'a> =
    Pin<Box<dyn Future<Output = Result<SendResult, SendFailure>> + Send + 'a>>;

/// A recipient the SMTP server refused at RCPT TO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRecipient {
    pub address: String,
    pub code: Option<u16>,
    pub response: String,
}

/// The result of a successful send.
#[derive(Debug, Clone, Default)]
pub struct SendResult {
    /// Recipients the server refused (the mail went out for the others).
    pub rejected: Vec<RejectedRecipient>,
    /// Raw RFC822 source for the Sent copy (servers that don't file it
    /// themselves need this for IMAP APPEND).
    pub sent_copy: Option<Vec<u8>>,
}

/// Validate one mail address: reject CR/LF and other header-injection
/// characters, require a single `@` with non-empty local and domain parts.
pub fn validate_address(address: &str) -> Result<(), AppError> {
    if address.is_empty()
        || address.contains(['\r', '\n', '\0'])
        || address.chars().any(|c| c.is_control())
        || address.contains(' ')
        || address.contains('<')
        || address.contains('>')
        || address.contains(',')
        || address.contains(';')
    {
        return Err(AppError::InvalidInput);
    }
    let mut parts = address.split('@');
    let local = parts.next().unwrap_or("");
    let domain = parts.next().unwrap_or("");
    if local.is_empty() || domain.is_empty() || parts.next().is_some() || !domain.contains('.') {
        return Err(AppError::InvalidInput);
    }
    Ok(())
}

/// A validated outgoing envelope with explicit recipient roles.
#[derive(Clone)]
pub struct OutgoingEnvelope {
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
}

impl fmt::Debug for OutgoingEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutgoingEnvelope")
            .field("from", &self.from)
            .field("to_count", &self.to.len())
            .field("cc_count", &self.cc.len())
            .field("bcc_count", &self.bcc.len())
            .finish()
    }
}

impl OutgoingEnvelope {
    pub fn new(
        from: &str,
        to: Vec<String>,
        cc: Vec<String>,
        bcc: Vec<String>,
    ) -> Result<Self, AppError> {
        validate_address(from)?;
        for addr in to.iter().chain(cc.iter()).chain(bcc.iter()) {
            validate_address(addr)?;
        }
        if to.is_empty() && cc.is_empty() && bcc.is_empty() {
            return Err(AppError::InvalidInput);
        }
        Ok(Self {
            from: from.to_owned(),
            to,
            cc,
            bcc,
        })
    }

    pub fn all_recipients(&self) -> Vec<&str> {
        self.to
            .iter()
            .chain(self.cc.iter())
            .chain(self.bcc.iter())
            .map(String::as_str)
            .collect()
    }
}

/// SMTP transport configuration. `Debug` is redacted.
#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// Implicit TLS (port 465). When false, STARTTLS is mandatory.
    pub implicit_tls: bool,
    /// Username for AUTH PLAIN/LOGIN/XOAUTH2.
    pub username: Option<String>,
    /// Password or OAuth2 access token (zeroized on drop).
    pub credential: Option<Zeroizing<String>>,
    /// OAuth2 XOAUTH2 mode (credential is the access token).
    pub xoauth2: bool,
    /// Pinned loopback TLS verifier (Proton Bridge).
    pub loopback_verifier: Option<Arc<PinningLoopbackVerifier>>,
}

impl fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("implicit_tls", &self.implicit_tls)
            .field("username", &self.username.as_ref().map(|_| "<redacted>"))
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "<redacted>"),
            )
            .field("xoauth2", &self.xoauth2)
            .field(
                "loopback_verifier",
                &self.loopback_verifier.as_ref().map(|_| "<verifier>"),
            )
            .finish()
    }
}

/// Clean async SMTP transport trait returning typed [`SendFailure`] (preserving
/// [`DeliveryPhase::PreData`] vs [`DeliveryPhase::PostData`]).
pub trait SmtpTransport: Send + Sync {
    fn send_mail<'a>(
        &'a self,
        config: &'a SmtpConfig,
        envelope: &'a OutgoingEnvelope,
        raw_wire_message: &'a [u8],
        cancel: &'a CancellationToken,
    ) -> SmtpSendFuture<'a>;
}

// ---------------------------------------------------------------------------
// Bounded & cancellable I/O helpers
// ---------------------------------------------------------------------------

async fn run_bounded<T, F>(
    timeout: Duration,
    cancel: &CancellationToken,
    phase: DeliveryPhase,
    op_name: &str,
    fut: F,
) -> Result<T, SendFailure>
where
    F: Future<Output = std::io::Result<T>>,
{
    if cancel.is_cancelled() {
        return Err(SendFailure::cancelled(phase));
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(SendFailure::cancelled(phase)),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(_)) => Err(SendFailure::from_response(None, phase, &format!("{op_name} failed"))),
            Err(_) => Err(SendFailure::from_response(None, phase, &format!("{op_name} timed out"))),
        },
    }
}

/// Whether connecting failed because there is no way to the server. A server
/// that refuses was reached: it is down, or the port is wrong.
fn is_out_of_reach(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
            | ErrorKind::HostUnreachable
            | ErrorKind::AddrNotAvailable
            | ErrorKind::TimedOut
    )
}

/// Finds the server and opens the connection. Nothing of a mail is sent here.
async fn connect(
    host: &str,
    port: u16,
    cancel: &CancellationToken,
) -> Result<TcpStream, SendFailure> {
    let failed = |message: &str| SendFailure::from_response(None, DeliveryPhase::PreData, message);
    let connecting = async {
        // Without a network no name is found, so an unknown name counts as that.
        let addrs: Vec<_> = tokio::net::lookup_host(format!("{host}:{port}"))
            .await
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::InvalidInput => failed("SMTP server name is invalid"),
                _ => SendFailure::no_connection("SMTP server name not found"),
            })?
            .collect();
        TcpStream::connect(addrs.as_slice()).await.map_err(|error| {
            if is_out_of_reach(&error) {
                SendFailure::no_connection("SMTP server is out of reach")
            } else {
                failed("SMTP connect failed")
            }
        })
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SendFailure::cancelled(DeliveryPhase::PreData)),
        connected = tokio::time::timeout(SMTP_CONNECT_TIMEOUT, connecting) => connected
            .unwrap_or_else(|_| Err(SendFailure::no_connection("SMTP connect timed out"))),
    }
}

/// Whether there is a way to the mail server. `true` in case of doubt, so that
/// a real attempt decides.
pub async fn can_reach(host: &str, port: u16, cancel: &CancellationToken) -> bool {
    !matches!(
        connect(host, port, cancel).await,
        Err(failure) if failure.kind == SendFailureKind::NoConnection
    )
}

async fn write_bounded<W>(
    writer: &mut W,
    bytes: &[u8],
    cancel: &CancellationToken,
    phase: DeliveryPhase,
) -> Result<(), SendFailure>
where
    W: AsyncWrite + Unpin,
{
    run_bounded(
        SMTP_IO_TIMEOUT,
        cancel,
        phase,
        "SMTP write",
        writer.write_all(bytes),
    )
    .await?;
    run_bounded(SMTP_IO_TIMEOUT, cancel, phase, "SMTP flush", writer.flush()).await
}

async fn read_smtp_response<R>(
    reader: &mut BufReader<R>,
    cancel: &CancellationToken,
    phase: DeliveryPhase,
    timeout: Duration,
) -> Result<(u16, Vec<String>), SendFailure>
where
    R: AsyncRead + Unpin,
{
    const MAX_LINE: usize = 8192;
    const MAX_LINES: usize = 64;
    let mut lines = Vec::new();
    let mut code: u16 = 0;
    loop {
        let mut line = String::new();
        // A line without an end must not fill the memory.
        let mut limited = (&mut *reader).take(MAX_LINE as u64 + 1);
        let n = run_bounded(
            timeout,
            cancel,
            phase,
            "SMTP read",
            limited.read_line(&mut line),
        )
        .await?;
        if n == 0 || line.len() > MAX_LINE {
            return Err(SendFailure::from_response(
                None,
                phase,
                "SMTP connection closed or line too long",
            ));
        }
        let trimmed = line.trim_end();
        // `get`, because the server decides where a character ends.
        let line_code: u16 = trimmed
            .get(..3)
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| SendFailure::from_response(None, phase, "malformed SMTP response"))?;
        if code == 0 {
            code = line_code;
        } else if line_code != code {
            return Err(SendFailure::from_response(
                None,
                phase,
                "inconsistent multi-line SMTP code",
            ));
        }
        lines.push(trimmed.to_owned());
        if lines.len() > MAX_LINES {
            return Err(SendFailure::from_response(
                None,
                phase,
                "SMTP response exceeded line cap",
            ));
        }
        if matches!(trimmed.as_bytes().get(3), None | Some(b' ')) {
            break;
        }
    }
    Ok((code, lines))
}

// ---------------------------------------------------------------------------
// Structural TLS state machine: PlainSmtpStream -> SecuredSmtpStream
// ---------------------------------------------------------------------------

/// Plaintext pre-STARTTLS stream. Exposes ONLY greeting, EHLO, STARTTLS, and
/// consuming TLS upgrade — AUTH, MAIL FROM, RCPT TO and DATA do not exist here.
struct PlainSmtpStream(BufReader<TcpStream>);

impl PlainSmtpStream {
    async fn read_greeting(&mut self, cancel: &CancellationToken) -> Result<u16, SendFailure> {
        let (code, _) =
            read_smtp_response(&mut self.0, cancel, DeliveryPhase::PreData, SMTP_IO_TIMEOUT)
                .await?;
        Ok(code)
    }

    async fn command(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
    ) -> Result<(u16, Vec<String>), SendFailure> {
        let mut wire = Vec::with_capacity(cmd.len() + 2);
        wire.extend_from_slice(cmd.as_bytes());
        wire.extend_from_slice(b"\r\n");
        write_bounded(self.0.get_mut(), &wire, cancel, DeliveryPhase::PreData).await?;
        read_smtp_response(&mut self.0, cancel, DeliveryPhase::PreData, SMTP_IO_TIMEOUT).await
    }

    /// Consumes the plaintext stream and upgrades it to a [`SecuredSmtpStream`]
    /// with a timeout-bounded, cancellable TLS handshake.
    async fn upgrade_tls(
        self,
        connector: &TlsConnector,
        server_name: ServerName<'static>,
        cancel: &CancellationToken,
    ) -> Result<SecuredSmtpStream, SendFailure> {
        let stream = self.0.into_inner();
        let tls = run_bounded(
            SMTP_IO_TIMEOUT,
            cancel,
            DeliveryPhase::PreData,
            "STARTTLS handshake",
            connector.connect(server_name, stream),
        )
        .await
        .map_err(|_| {
            SendFailure::new(
                SendFailureKind::Permanent,
                DeliveryPhase::PreData,
                "STARTTLS handshake failed".to_owned(),
            )
        })?;
        Ok(SecuredSmtpStream(Box::new(BufReader::new(tls))))
    }
}

/// Verified TLS SMTP stream. Owns AUTH, MAIL FROM, RCPT TO, DATA and QUIT.
struct SecuredSmtpStream(Box<BufReader<tokio_rustls::client::TlsStream<TcpStream>>>);

impl SecuredSmtpStream {
    async fn connect_implicit(
        tcp: TcpStream,
        connector: &TlsConnector,
        server_name: ServerName<'static>,
        cancel: &CancellationToken,
    ) -> Result<Self, SendFailure> {
        let tls = run_bounded(
            SMTP_IO_TIMEOUT,
            cancel,
            DeliveryPhase::PreData,
            "implicit TLS handshake",
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| {
            SendFailure::new(
                SendFailureKind::Permanent,
                DeliveryPhase::PreData,
                "implicit TLS handshake failed".to_owned(),
            )
        })?;
        Ok(Self(Box::new(BufReader::new(tls))))
    }

    async fn read_response(
        &mut self,
        cancel: &CancellationToken,
        phase: DeliveryPhase,
    ) -> Result<(u16, Vec<String>), SendFailure> {
        read_smtp_response(&mut self.0, cancel, phase, SMTP_IO_TIMEOUT).await
    }

    async fn command(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
        phase: DeliveryPhase,
    ) -> Result<(u16, Vec<String>), SendFailure> {
        let mut wire = Vec::with_capacity(cmd.len() + 2);
        wire.extend_from_slice(cmd.as_bytes());
        wire.extend_from_slice(b"\r\n");
        write_bounded(self.0.get_mut(), &wire, cancel, phase).await?;
        read_smtp_response(&mut self.0, cancel, phase, SMTP_IO_TIMEOUT).await
    }

    async fn auth(
        &mut self,
        config: &SmtpConfig,
        cancel: &CancellationToken,
    ) -> Result<(), SendFailure> {
        let (Some(user), Some(cred)) = (&config.username, &config.credential) else {
            return Ok(());
        };
        use base64::Engine;
        if config.xoauth2 {
            let auth_string = Zeroizing::new(format!(
                "user={user}\x01auth=Bearer {}\x01\x01",
                cred.as_str()
            ));
            let encoded = Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(auth_string.as_bytes()),
            );
            let cmd = Zeroizing::new(format!("AUTH XOAUTH2 {}", encoded.as_str()));
            let (code, _) = self.command(&cmd, cancel, DeliveryPhase::PreData).await?;
            if code != 235 {
                return Err(SendFailure::from_response(
                    Some(code),
                    DeliveryPhase::PreData,
                    &format!("SMTP XOAUTH2 rejected ({code})"),
                ));
            }
        } else {
            let encoded_user = base64::engine::general_purpose::STANDARD.encode(user.as_bytes());
            let encoded_pass = Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(cred.as_str().as_bytes()),
            );
            let (code, _) = self
                .command("AUTH LOGIN", cancel, DeliveryPhase::PreData)
                .await?;
            if code != 334 {
                return Err(SendFailure::from_response(
                    Some(code),
                    DeliveryPhase::PreData,
                    &format!("SMTP AUTH LOGIN rejected ({code})"),
                ));
            }
            let (code, _) = self
                .command(&encoded_user, cancel, DeliveryPhase::PreData)
                .await?;
            if code != 334 {
                return Err(SendFailure::from_response(
                    Some(code),
                    DeliveryPhase::PreData,
                    &format!("SMTP AUTH username rejected ({code})"),
                ));
            }
            let (code, _) = self
                .command(&encoded_pass, cancel, DeliveryPhase::PreData)
                .await?;
            if code != 235 {
                return Err(SendFailure::from_response(
                    Some(code),
                    DeliveryPhase::PreData,
                    &format!("SMTP AUTH password rejected ({code})"),
                ));
            }
        }
        Ok(())
    }

    async fn mail_from(
        &mut self,
        from: &str,
        cancel: &CancellationToken,
    ) -> Result<(), SendFailure> {
        let (code, _) = self
            .command(
                &format!("MAIL FROM:<{from}>"),
                cancel,
                DeliveryPhase::PreData,
            )
            .await?;
        if code != 250 {
            return Err(SendFailure::from_response(
                Some(code),
                DeliveryPhase::PreData,
                &format!("MAIL FROM rejected ({code})"),
            ));
        }
        Ok(())
    }

    async fn rcpt_to(
        &mut self,
        envelope: &OutgoingEnvelope,
        cancel: &CancellationToken,
    ) -> Result<Vec<RejectedRecipient>, SendFailure> {
        let mut rejected = Vec::new();
        let mut accepted = 0usize;
        for rcpt in envelope.all_recipients() {
            let (code, lines) = self
                .command(&format!("RCPT TO:<{rcpt}>"), cancel, DeliveryPhase::PreData)
                .await?;
            if (250..300).contains(&code) {
                accepted += 1;
            } else {
                rejected.push(RejectedRecipient {
                    address: rcpt.to_owned(),
                    code: Some(code),
                    response: lines.last().cloned().unwrap_or_default(),
                });
            }
        }
        if accepted == 0 {
            let first_code = rejected.first().and_then(|r| r.code);
            return Err(SendFailure::from_response(
                first_code.or(Some(550)),
                DeliveryPhase::PreData,
                "all recipients rejected",
            ));
        }
        Ok(rejected)
    }

    async fn data(&mut self, raw: &[u8], cancel: &CancellationToken) -> Result<(), SendFailure> {
        // Validate strict CRLF BEFORE issuing DATA (no bare CR or bare LF).
        if !ferripost_security::mime::has_strict_crlf(raw) {
            return Err(SendFailure::new(
                SendFailureKind::Permanent,
                DeliveryPhase::PreData,
                "wire message contains non-CRLF line endings".to_owned(),
            ));
        }
        let (code, _) = self.command("DATA", cancel, DeliveryPhase::PreData).await?;
        if code != 354 {
            return Err(SendFailure::from_response(
                Some(code),
                DeliveryPhase::PreData,
                &format!("DATA rejected ({code})"),
            ));
        }

        // Until the closing dot goes out the server has no complete mail and
        // must not deliver it (RFC 5321, 4.1.1.4), so the mail can be sent
        // again after a failure.
        for part in dot_stuff(raw).chunks(SMTP_CHUNK_BYTES) {
            write_bounded(self.0.get_mut(), part, cancel, DeliveryPhase::PreData).await?;
        }
        let phase = DeliveryPhase::PostData;
        write_bounded(self.0.get_mut(), END_OF_MAIL, cancel, phase).await?;

        // Any disconnect or timeout from here on leaves the outcome unknown.
        let (code, _) = read_smtp_response(&mut self.0, cancel, phase, SMTP_ACCEPT_TIMEOUT).await?;
        if !(200..300).contains(&code) {
            return Err(SendFailure::from_response(
                Some(code),
                phase,
                &format!("DATA final response rejected ({code})"),
            ));
        }
        Ok(())
    }

    async fn quit(&mut self, cancel: &CancellationToken) {
        // QUIT failure never un-commits an already-accepted DATA.
        let quit = self.command("QUIT", cancel, DeliveryPhase::PostData);
        let _ = tokio::time::timeout(SMTP_QUIT_TIMEOUT, quit).await;
    }
}

/// The closing dot. What [`dot_stuff`] returns ends with a line break.
const END_OF_MAIL: &[u8] = b".\r\n";

/// Doubles a dot at the start of a line (RFC 5321, 4.5.2), so that no line of
/// the mail ends it early. Ends with a line break. Expects strict CRLF.
pub fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(raw.len() + 16);
    let mut at_line_start = true;
    for &b in raw {
        if at_line_start && b == b'.' {
            data.push(b'.');
        }
        data.push(b);
        at_line_start = b == b'\n';
    }
    if !raw.ends_with(b"\r\n") {
        data.extend_from_slice(b"\r\n");
    }
    data
}

/// Build a `TlsConnector` backed explicitly by `aws_lc_rs` (`X25519MLKEM768`
/// first) for public servers (webpki roots) or loopback (pinned verifier).
fn build_tls_connector(config: &SmtpConfig) -> Result<TlsConnector, SendFailure> {
    ferripost_core::ensure_hybrid_tls_provider().map_err(|_| {
        SendFailure::new(
            SendFailureKind::Permanent,
            DeliveryPhase::PreData,
            "hybrid PQ TLS provider unavailable".to_owned(),
        )
    })?;
    let provider = ferripost_core::hybrid_crypto_provider();

    let client_config = if let Some(verifier) = &config.loopback_verifier {
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| {
                SendFailure::new(
                    SendFailureKind::Permanent,
                    DeliveryPhase::PreData,
                    "TLS protocol setup failed".to_owned(),
                )
            })?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth()
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| {
                SendFailure::new(
                    SendFailureKind::Permanent,
                    DeliveryPhase::PreData,
                    "TLS protocol setup failed".to_owned(),
                )
            })?
            .with_root_certificates(roots)
            .with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(client_config)))
}

/// Mandatory-TLS async SMTP transport over `tokio-rustls`.
pub struct WireSmtpTransport;

impl WireSmtpTransport {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WireSmtpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl SmtpTransport for WireSmtpTransport {
    fn send_mail<'a>(
        &'a self,
        config: &'a SmtpConfig,
        envelope: &'a OutgoingEnvelope,
        raw_wire_message: &'a [u8],
        cancel: &'a CancellationToken,
    ) -> SmtpSendFuture<'a> {
        let config = config.clone();
        let envelope = envelope.clone();
        let raw = raw_wire_message.to_vec();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(SendFailure::cancelled(DeliveryPhase::PreData));
            }
            if !ferripost_security::mime::has_strict_crlf(&raw) {
                return Err(SendFailure::new(
                    SendFailureKind::Permanent,
                    DeliveryPhase::PreData,
                    "wire message contains non-CRLF line endings".to_owned(),
                ));
            }

            let connector = build_tls_connector(&config)?;
            let tcp = connect(&config.host, config.port, &cancel).await?;

            if config.loopback_verifier.is_some() {
                let peer = tcp.peer_addr().map_err(|_| {
                    SendFailure::from_response(
                        None,
                        DeliveryPhase::PreData,
                        "could not inspect peer address",
                    )
                })?;
                ensure_loopback_peer(&peer).map_err(|_| {
                    SendFailure::new(
                        SendFailureKind::Permanent,
                        DeliveryPhase::PreData,
                        "loopback verifier requires loopback peer".to_owned(),
                    )
                })?;
            }

            let make_server_name = || {
                ServerName::try_from(config.host.clone()).map_err(|_| {
                    SendFailure::new(
                        SendFailureKind::Permanent,
                        DeliveryPhase::PreData,
                        "invalid SMTP server name".to_owned(),
                    )
                })
            };

            // Establish a structurally typed SecuredSmtpStream before any
            // AUTH, MAIL FROM, RCPT TO, or DATA can even be called.
            let mut secured = if config.implicit_tls {
                let mut tls = SecuredSmtpStream::connect_implicit(
                    tcp,
                    &connector,
                    make_server_name()?,
                    &cancel,
                )
                .await?;
                let (code, _) = tls.read_response(&cancel, DeliveryPhase::PreData).await?;
                if code != 220 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("SMTP greeting rejected ({code})"),
                    ));
                }
                let (code, _) = tls
                    .command("EHLO ferripost", &cancel, DeliveryPhase::PreData)
                    .await?;
                if code != 250 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("EHLO rejected ({code})"),
                    ));
                }
                tls
            } else {
                let mut plain = PlainSmtpStream(BufReader::new(tcp));
                let code = plain.read_greeting(&cancel).await?;
                if code != 220 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("SMTP greeting rejected ({code})"),
                    ));
                }
                let (code, lines) = plain.command("EHLO ferripost", &cancel).await?;
                if code != 250 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("EHLO rejected ({code})"),
                    ));
                }
                if !lines
                    .iter()
                    .any(|l| l.to_ascii_uppercase().contains("STARTTLS"))
                {
                    return Err(SendFailure::new(
                        SendFailureKind::Permanent,
                        DeliveryPhase::PreData,
                        "STARTTLS not advertised — refusing plaintext".to_owned(),
                    ));
                }
                let (code, _) = plain.command("STARTTLS", &cancel).await?;
                if code != 220 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("STARTTLS rejected ({code})"),
                    ));
                }
                let mut tls = plain
                    .upgrade_tls(&connector, make_server_name()?, &cancel)
                    .await?;
                // Mandatory second EHLO after TLS upgrade.
                let (code, _) = tls
                    .command("EHLO ferripost", &cancel, DeliveryPhase::PreData)
                    .await?;
                if code != 250 {
                    return Err(SendFailure::from_response(
                        Some(code),
                        DeliveryPhase::PreData,
                        &format!("post-STARTTLS EHLO rejected ({code})"),
                    ));
                }
                tls
            };

            secured.auth(&config, &cancel).await?;
            secured.mail_from(&envelope.from, &cancel).await?;
            let rejected = secured.rcpt_to(&envelope, &cancel).await?;
            secured.data(&raw, &cancel).await?;
            secured.quit(&cancel).await;

            Ok(SendResult {
                rejected,
                sent_copy: Some(raw),
            })
        })
    }
}

#[cfg(test)]
#[path = "smtp_tests.rs"]
mod tests;
