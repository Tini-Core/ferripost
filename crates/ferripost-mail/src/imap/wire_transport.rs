//! Structural-TLS transport layer for the wire IMAP client.
//!
//! Security invariants (mirroring `smtp.rs`):
//! - **Structural TLS**: [`PlainImapStream`] exposes ONLY greeting reading and
//!   the consuming STARTTLS upgrade — LOGIN/AUTHENTICATE/SELECT/FETCH do not
//!   exist on it, so plaintext credential transmission is unrepresentable.
//!   [`SecuredImapStream`] is the only command-capable type and can only be
//!   constructed after a verified TLS handshake.
//! - **Bounded & cancellable I/O**: TCP connect, TLS handshakes, every read
//!   and every write are timeout-bounded and select against the cancellation
//!   token.
//! - **Fail closed**: tagged NO/BAD, protocol violations, oversized literals
//!   and STARTTLS refusal abort the operation.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use ferripost_core::{AccountId, AppError};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::wire::{
    ImapAuth, ImapTlsMode, LoopbackPinning, WireImapConfig, imap_quote, reject_crlf,
};
use super::wire_parse;
use crate::loopback_tls::{PinningLoopbackVerifier, ensure_loopback_peer};

/// Bound for the initial TCP connect.
pub const IMAP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Bound for every IMAP read/write/TLS handshake.
pub const IMAP_IO_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap on one CRLF-terminated response line.
const MAX_IMAP_LINE_BYTES: usize = 1024 * 1024;
/// Default hard cap on one synchronizing literal read (64 MiB); overridden
/// per-config via `WireImapConfig::max_literal_bytes`.
const DEFAULT_MAX_LITERAL_BYTES: usize = 64 * 1024 * 1024;
/// Chunk size for literal reads/writes — each chunk gets its own idle
/// timeout so slow links are not killed by a whole-literal 30 s budget.
const IO_CHUNK_BYTES: usize = 32 * 1024;
/// Cap on untagged `* ` frames collected per command (hostile-server guard).
const MAX_UNTAGGED_FRAMES: usize = 50_000;
/// Cap on total frame bytes accumulated across literals in one response.
const MAX_TOTAL_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Internal wire-level error distinguishing transport/protocol failures
/// (which drop the connection) from definitive tagged NO/BAD rejections
/// (which keep the live connection intact — P1-20 / P2 #9).
#[derive(Debug)]
pub enum WireError {
    /// I/O failure, timeout, or cancellation — the stream is unusable.
    Transport(AppError),
    /// Definitive tagged NO/BAD from the server — connection stays alive.
    Rejected(AppError),
    /// Malformed frame or protocol violation — the stream is unusable.
    Protocol(AppError),
}

/// The server refused the password or token. Only the user can fix that.
pub fn sign_in_rejected() -> AppError {
    use ferripost_core::Language;
    use ferripost_core::i18n::{StringKey::SyncNeedsReauthHint, t};
    AppError::User(ferripost_core::UserFacingError {
        de: t(Language::De, SyncNeedsReauthHint).to_owned(),
        en: t(Language::En, SyncNeedsReauthHint).to_owned(),
    })
}

impl WireError {
    /// Convert to the public `AppError`. `Protocol` violations map to
    /// `Unavailable` so the connection is dropped (a hostile or malformed
    /// frame poisons the stream); `Rejected` keeps its error (the
    /// connection stays alive); `Transport` passes through unchanged.
    pub fn into_app_error(self) -> AppError {
        match self {
            Self::Transport(e) => e,
            Self::Protocol(_) => AppError::Unavailable,
            Self::Rejected(e) => e,
        }
    }

    /// True when this error means the connection must be dropped.
    pub fn drops_connection(&self) -> bool {
        !matches!(self, Self::Rejected(_))
    }
}

impl From<WireError> for AppError {
    fn from(e: WireError) -> Self {
        e.into_app_error()
    }
}

impl From<AppError> for WireError {
    fn from(e: AppError) -> Self {
        match e {
            AppError::InvalidInput | AppError::PolicyDenied => Self::Protocol(e),
            _ => Self::Transport(e),
        }
    }
}

/// Run one I/O future bounded by `timeout` and cancellable via `cancel`.
async fn imap_io<T>(
    timeout: Duration,
    cancel: &CancellationToken,
    fut: impl Future<Output = std::io::Result<T>>,
) -> Result<T, WireError> {
    if cancel.is_cancelled() {
        return Err(WireError::Transport(AppError::Cancelled));
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(WireError::Transport(AppError::Cancelled)),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) | Err(_) => Err(WireError::Transport(AppError::Unavailable)),
        },
    }
}

/// Read exactly `buf.len()` bytes in `IO_CHUNK_BYTES` chunks, each bounded
/// by its own `timeout` (per-chunk idle timeout — P1-13). A slow link no
/// longer fails a large literal just because the total exceeds one timeout.
async fn read_exact_chunked<R>(
    reader: &mut R,
    buf: &mut [u8],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(), WireError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut offset = 0;
    while offset < buf.len() {
        let end = (offset + IO_CHUNK_BYTES).min(buf.len());
        imap_io(timeout, cancel, reader.read_exact(&mut buf[offset..end])).await?;
        offset = end;
    }
    Ok(())
}

/// Write all `bytes` in `IO_CHUNK_BYTES` chunks, each bounded by its own
/// `timeout` (per-chunk idle timeout for large APPEND bodies — P1-13).
async fn write_all_chunked<W>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(), WireError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + IO_CHUNK_BYTES).min(bytes.len());
        imap_io(timeout, cancel, writer.write_all(&bytes[offset..end])).await?;
        offset = end;
    }
    imap_io(timeout, cancel, writer.flush()).await
}

/// Whether an untagged line reports new, removed or changed messages
/// (`* 5 EXISTS`, `* 3 EXPUNGE`, `* VANISHED 7`, `* 2 FETCH (...)`).
fn is_mailbox_change(frame: &[u8]) -> bool {
    let line = String::from_utf8_lossy(frame).to_ascii_uppercase();
    let mut words = line.split_ascii_whitespace().skip(1);
    match words.next() {
        Some("VANISHED") => true,
        Some(number) if number.bytes().all(|byte| byte.is_ascii_digit()) => {
            matches!(words.next(), Some("EXISTS" | "EXPUNGE" | "FETCH"))
        }
        _ => false,
    }
}

/// Extract the literal length from a line ending in `{N}\r\n` (or `{N+}\r\n`
/// for LITERAL+). Returns `None` when the line carries no literal marker.
fn literal_len(line: &[u8]) -> Option<usize> {
    let body = line.strip_suffix(b"\r\n")?;
    let close = body.len().checked_sub(1)?;
    if body[close] != b'}' {
        return None;
    }
    let open = body[..close].iter().rposition(|&b| b == b'{')?;
    if open == 0 || !matches!(body[open - 1], b' ' | b'(') {
        return None;
    }
    let digits = &body[open + 1..close];
    let digits = digits.strip_suffix(b"+").unwrap_or(digits);
    if digits.is_empty() || !digits.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Read one CRLF-terminated line, bounded in memory by `MAX_IMAP_LINE_BYTES`
/// (via `take`) and in time by `timeout`.
async fn read_line_bounded<R>(
    reader: &mut BufReader<R>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, WireError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut line = Vec::with_capacity(256);
    let mut limited = reader.take(MAX_IMAP_LINE_BYTES as u64 + 1);
    imap_io(timeout, cancel, limited.read_until(b'\n', &mut line)).await?;
    if line.len() > MAX_IMAP_LINE_BYTES || !line.ends_with(b"\r\n") {
        return Err(WireError::Protocol(AppError::Unavailable));
    }
    Ok(line)
}

/// Only rich envelope FETCH may discard an oversized response. Keep enough
/// tail to read the next literal marker, including one split across buffers.
/// Never search the stream for a tag: literal payloads may contain fake tags.
async fn fetch_line<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    timeout: Duration,
    cancel: &CancellationToken,
    continuation: bool,
) -> Result<(Vec<u8>, usize), WireError> {
    const DRAIN_LIMIT: usize = 16 * MAX_IMAP_LINE_BYTES;
    const TAIL: usize = 64;
    let (line, bytes) = imap_io(timeout, cancel, async {
        let mut line = Vec::with_capacity(256);
        let mut bytes = 0;
        loop {
            let input = reader.fill_buf().await?;
            let n = input
                .iter()
                .position(|&b| b == b'\n')
                .map_or(input.len(), |i| i + 1);
            if n == 0 || bytes + n > DRAIN_LIMIT {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            bytes += n;
            line.extend_from_slice(&input[..n]);
            reader.consume(n);
            if bytes > MAX_IMAP_LINE_BYTES && line.len() > TAIL {
                if !continuation && line.len() == bytes {
                    let prefix = line.strip_prefix(b"* ").unwrap_or_default();
                    let seq = prefix.iter().take_while(|b| b.is_ascii_digit()).count();
                    if seq == 0
                        || !prefix[seq..]
                            .get(..8)
                            .is_some_and(|s| s.eq_ignore_ascii_case(b" FETCH ("))
                    {
                        return Err(std::io::ErrorKind::InvalidData.into());
                    }
                }
                line.drain(..line.len() - TAIL);
            }
            if line.ends_with(b"\n") {
                return Ok((line, bytes));
            }
        }
    })
    .await?;
    if !line.ends_with(b"\r\n")
        || (bytes > MAX_IMAP_LINE_BYTES
            && !line.ends_with(b")\r\n")
            && literal_len(&line).is_none())
    {
        return Err(WireError::Protocol(AppError::Unavailable));
    }
    Ok((line, bytes))
}

/// Plaintext pre-STARTTLS stream. Exposes ONLY greeting reading and the
/// consuming STARTTLS upgrade — no LOGIN, AUTHENTICATE, SELECT or FETCH
/// methods exist here.
pub struct PlainImapStream {
    reader: BufReader<TcpStream>,
    io_timeout: Duration,
}

impl PlainImapStream {
    fn new(stream: TcpStream, io_timeout: Duration) -> Self {
        Self {
            reader: BufReader::new(stream),
            io_timeout,
        }
    }

    /// Read the plaintext greeting line (must be `* OK`/`* PREAUTH`).
    async fn read_greeting(&mut self, cancel: &CancellationToken) -> Result<Vec<u8>, WireError> {
        read_line_bounded(&mut self.reader, self.io_timeout, cancel).await
    }

    /// Send `STARTTLS`, require a tagged OK (skipping any untagged `* `
    /// frames first — P2 #8), then consume `self` and perform the bounded,
    /// cancellable TLS handshake. A server refusing STARTTLS fails closed.
    async fn upgrade_starttls(
        mut self,
        tls_config: Arc<rustls::ClientConfig>,
        server_name: ServerName<'static>,
        cancel: &CancellationToken,
    ) -> Result<SecuredImapStream, WireError> {
        let mut wire = Vec::with_capacity(16);
        wire.extend_from_slice(b"A0001 STARTTLS\r\n");
        let stream = self.reader.get_mut();
        imap_io(self.io_timeout, cancel, stream.write_all(&wire)).await?;
        imap_io(self.io_timeout, cancel, stream.flush()).await?;
        // Skip untagged `* ` frames before the tagged OK (P2 #8).
        let accepted = loop {
            let line = read_line_bounded(&mut self.reader, self.io_timeout, cancel).await?;
            if line.starts_with(b"* ") {
                continue;
            }
            break wire_parse::parse_frame(&line)
                .map(|r| {
                    matches!(
                        r,
                        imap_proto::Response::Done {
                            status: imap_proto::Status::Ok,
                            ..
                        }
                    )
                })
                .unwrap_or(false);
        };
        if !accepted {
            return Err(WireError::Rejected(AppError::PolicyDenied));
        }
        let stream = self.reader.into_inner();
        let connector = TlsConnector::from(tls_config);
        let tls = imap_io(
            self.io_timeout,
            cancel,
            connector.connect(server_name, stream),
        )
        .await?;
        // The STARTTLS exchange consumed tag A0001.
        Ok(SecuredImapStream::new(
            BufReader::new(tls),
            self.io_timeout,
            1,
            DEFAULT_MAX_LITERAL_BYTES,
        ))
    }
}

/// Verified-TLS IMAP stream. The only type able to run IMAP commands.
pub struct SecuredImapStream {
    reader: BufReader<tokio_rustls::client::TlsStream<TcpStream>>,
    tag_counter: u64,
    /// Uppercased capability names recorded at connect time.
    pub capabilities: Vec<String>,
    /// True only when `ENABLE QRESYNC` was sent and the server confirmed
    /// with tagged OK + untagged `* ENABLED ... QRESYNC` (RFC 7162 §3.1).
    pub qresync_enabled: bool,
    /// True when `ENABLE CONDSTORE` (or `ENABLE QRESYNC`, which implies
    /// CONDSTORE per RFC 7162 §3.2.2) succeeded.
    pub condstore_enabled: bool,
    io_timeout: Duration,
    max_literal_bytes: usize,
}

impl SecuredImapStream {
    fn new(
        reader: BufReader<tokio_rustls::client::TlsStream<TcpStream>>,
        io_timeout: Duration,
        tag_counter: u64,
        max_literal_bytes: usize,
    ) -> Self {
        Self {
            reader,
            tag_counter,
            capabilities: Vec::new(),
            qresync_enabled: false,
            condstore_enabled: false,
            io_timeout,
            max_literal_bytes,
        }
    }

    /// Implicit-TLS handshake over an already-connected TCP stream.
    async fn connect_implicit(
        tcp: TcpStream,
        tls_config: Arc<rustls::ClientConfig>,
        server_name: ServerName<'static>,
        io_timeout: Duration,
        max_literal_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, WireError> {
        let connector = TlsConnector::from(tls_config);
        let tls = imap_io(io_timeout, cancel, connector.connect(server_name, tcp)).await?;
        Ok(Self::new(
            BufReader::new(tls),
            io_timeout,
            0,
            max_literal_bytes,
        ))
    }

    pub fn next_tag(&mut self) -> String {
        self.tag_counter += 1;
        format!("A{:04}", self.tag_counter)
    }

    pub async fn write_all(
        &mut self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<(), WireError> {
        let stream = self.reader.get_mut();
        write_all_chunked(stream, bytes, self.io_timeout, cancel).await
    }

    /// Literal-aware frame reader: reads one CRLF line; when it ends in a
    /// `{N}` literal marker, reads exactly N bytes in chunks (each with its
    /// own idle timeout — P1-13), capped at `max_literal_bytes`, plus the
    /// continuation line, repeating while further literals follow. Total
    /// frame bytes are capped (P2 #10).
    pub async fn read_response_frame(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, WireError> {
        let (frame, _) = self.read_frame(cancel, false).await?;
        frame.ok_or(WireError::Protocol(AppError::Unavailable))
    }

    /// The byte count includes discarded input so the command budget still
    /// applies. None means the entire FETCH must be recovered by UID.
    async fn read_frame(
        &mut self,
        cancel: &CancellationToken,
        recover: bool,
    ) -> Result<(Option<Vec<u8>>, usize), WireError> {
        let mut frame = Some(Vec::new());
        let mut total = 0usize;
        loop {
            let (line, bytes) = if recover {
                fetch_line(&mut self.reader, self.io_timeout, cancel, total != 0).await?
            } else {
                let line = read_line_bounded(&mut self.reader, self.io_timeout, cancel).await?;
                let bytes = line.len();
                (line, bytes)
            };
            total = total.saturating_add(bytes);
            if bytes > MAX_IMAP_LINE_BYTES {
                frame = None;
            }
            let literal = literal_len(&line);
            let n = literal.unwrap_or_default();
            total = total.saturating_add(n);
            if n > self.max_literal_bytes || total > MAX_TOTAL_FRAME_BYTES {
                return Err(WireError::Protocol(AppError::Unavailable));
            }
            if let Some(data) = frame.as_mut() {
                data.extend_from_slice(&line);
            }
            if literal.is_none() {
                if frame.is_none() && !line.ends_with(b")\r\n") {
                    return Err(WireError::Protocol(AppError::Unavailable));
                }
                return Ok((frame, total));
            }
            if let Some(data) = frame.as_mut() {
                let start = data.len();
                data.resize(start + n, 0);
                read_exact_chunked(
                    &mut self.reader,
                    &mut data[start..],
                    self.io_timeout,
                    cancel,
                )
                .await?;
            } else {
                let mut scratch = vec![0; IO_CHUNK_BYTES.min(n)];
                let mut left = n;
                while left > 0 {
                    let size = left.min(IO_CHUNK_BYTES);
                    read_exact_chunked(
                        &mut self.reader,
                        &mut scratch[..size],
                        self.io_timeout,
                        cancel,
                    )
                    .await?;
                    left -= size;
                }
            }
        }
    }

    /// Read frames until the tagged completion for `tag` arrives, skipping
    /// untagged `* ` frames. Anything else is a protocol violation.
    pub async fn read_until_tagged(
        &mut self,
        tag: &str,
        cancel: &CancellationToken,
    ) -> Result<imap_proto::Response<'static>, WireError> {
        loop {
            let frame = self.read_response_frame(cancel).await?;
            if frame.starts_with(b"* ") {
                continue;
            }
            if frame.starts_with(tag.as_bytes()) && frame.get(tag.len()) == Some(&b' ') {
                return wire_parse::parse_frame(&frame).map_err(WireError::Protocol);
            }
            return Err(WireError::Protocol(AppError::Unavailable));
        }
    }

    /// Waits with IDLE (RFC 2177) until the server reports a change in the
    /// selected mailbox or `limit` passes. Returns whether something changed.
    pub async fn idle(
        &mut self,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Result<bool, WireError> {
        let tag = self.next_tag();
        self.write_all(format!("{tag} IDLE\r\n").as_bytes(), cancel)
            .await?;
        let deadline = tokio::time::Instant::now() + limit;
        let mut accepted = false;
        let changed = loop {
            // Waiting for the first byte can be given up safely; a frame that
            // has begun is always read to its end.
            let waited = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(WireError::Transport(AppError::Cancelled)),
                waited = tokio::time::timeout_at(deadline, self.reader.fill_buf()) => waited,
            };
            match waited {
                Err(_) => break false,
                Ok(Ok(bytes)) if !bytes.is_empty() => {}
                Ok(_) => return Err(WireError::Transport(AppError::Unavailable)),
            }
            let frame = self.read_response_frame(cancel).await?;
            if frame.starts_with(b"+") {
                accepted = true;
            } else if frame.starts_with(tag.as_bytes()) {
                return Err(WireError::Rejected(AppError::PolicyDenied));
            } else if frame.len() >= 6 && frame[..6].eq_ignore_ascii_case(b"* BYE ") {
                return Err(WireError::Transport(AppError::Unavailable));
            } else if is_mailbox_change(&frame) {
                break true;
            }
        };
        if !accepted {
            return Err(WireError::Transport(AppError::Unavailable));
        }
        self.write_all(b"DONE\r\n", cancel).await?;
        Self::require_ok(&self.read_until_tagged(&tag, cancel).await?)?;
        Ok(changed)
    }

    /// Send a tagged command and collect untagged `* ` frames until the
    /// matching tagged completion arrives (capped at `MAX_UNTAGGED_FRAMES` —
    /// P2 #10). Tagged NO/BAD are returned as `Ok` so callers can inspect
    /// the status; transport/protocol failures are `Err`.
    pub async fn run_command(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Vec<u8>>, imap_proto::Response<'static>), WireError> {
        let (frames, tagged, _) = self.collect_command(cmd, cancel, false).await?;
        Ok((frames, tagged))
    }

    /// Preserve intact frames, then let the caller request a fresh minimal
    /// snapshot if any envelope had to be discarded.
    pub async fn fetch_envelope_frames(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Vec<u8>>, bool), WireError> {
        let (frames, tagged, skipped) = self.collect_command(cmd, cancel, true).await?;
        Self::require_ok(&tagged)?;
        Ok((frames, skipped))
    }

    async fn collect_command(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
        recover: bool,
    ) -> Result<(Vec<Vec<u8>>, imap_proto::Response<'static>, bool), WireError> {
        let mut skipped = false;
        let tag = self.next_tag();
        let mut wire = Zeroizing::new(Vec::with_capacity(tag.len() + cmd.len() + 3));
        wire.extend_from_slice(tag.as_bytes());
        wire.push(b' ');
        wire.extend_from_slice(cmd.as_bytes());
        wire.extend_from_slice(b"\r\n");
        self.write_all(&wire, cancel).await?;

        let mut untagged = Vec::new();
        let mut total_bytes = 0usize;
        loop {
            let (frame, bytes) = self.read_frame(cancel, recover).await?;
            total_bytes = total_bytes.saturating_add(bytes);
            if total_bytes > MAX_TOTAL_FRAME_BYTES {
                return Err(WireError::Protocol(AppError::Unavailable));
            }
            let Some(frame) = frame else {
                skipped = true;
                continue;
            };
            if frame.starts_with(b"* ") {
                // Server-initiated BYE: the connection is dying.
                if frame.len() >= 6 && frame[..6].eq_ignore_ascii_case(b"* BYE ") {
                    return Err(WireError::Transport(AppError::Unavailable));
                }
                if untagged.len() >= MAX_UNTAGGED_FRAMES {
                    return Err(WireError::Protocol(AppError::Unavailable));
                }
                untagged.push(frame);
                continue;
            }
            if frame.starts_with(b"+") {
                // Unexpected continuation (APPEND/AUTHENTICATE use dedicated
                // flows) — protocol violation.
                return Err(WireError::Protocol(AppError::Unavailable));
            }
            if frame.starts_with(tag.as_bytes()) && frame.get(tag.len()) == Some(&b' ') {
                let parsed = wire_parse::parse_frame(&frame).map_err(WireError::Protocol)?;
                return Ok((untagged, parsed, skipped));
            }
            return Err(WireError::Protocol(AppError::Unavailable));
        }
    }

    /// [`run_command`](Self::run_command) mapping tagged NO/BAD to
    /// [`WireError::Rejected`] (keeps the connection alive, surfaces as
    /// [`AppError::PolicyDenied`] — P1-20 / P2 #9).
    pub async fn send_command(
        &mut self,
        cmd: &str,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Vec<u8>>, imap_proto::Response<'static>), WireError> {
        let (untagged, tagged) = self.run_command(cmd, cancel).await?;
        Self::require_ok(&tagged)?;
        Ok((untagged, tagged))
    }

    fn require_ok(tagged: &imap_proto::Response<'static>) -> Result<(), WireError> {
        match wire_parse::tagged_status(tagged) {
            Some(imap_proto::Status::Ok) => Ok(()),
            Some(imap_proto::Status::No | imap_proto::Status::Bad) => {
                Err(WireError::Rejected(AppError::PolicyDenied))
            }
            _ => Err(WireError::Protocol(AppError::Unavailable)),
        }
    }

    /// Record capabilities from a CAPABILITY response or `[CAPABILITY ...]`
    /// code (greeting or tagged OK).
    fn absorb_capabilities(&mut self, response: &imap_proto::Response<'static>) {
        let caps = match response {
            imap_proto::Response::Capabilities(caps) => Some(caps),
            imap_proto::Response::Data { outcome, .. }
            | imap_proto::Response::Done { outcome, .. } => match &outcome.code {
                Some(imap_proto::ResponseCode::Capabilities(caps)) => Some(caps),
                _ => None,
            },
            _ => None,
        };
        if let Some(caps) = caps {
            for name in wire_parse::capability_names(caps) {
                if !self.capabilities.iter().any(|c| c == &name) {
                    self.capabilities.push(name);
                }
            }
        }
    }

    /// Run CAPABILITY and record the result.
    async fn refresh_capabilities(&mut self, cancel: &CancellationToken) -> Result<(), WireError> {
        let (untagged, tagged) = self.send_command("CAPABILITY", cancel).await?;
        for frame in &untagged {
            if let Ok(response) = wire_parse::parse_frame(frame) {
                self.absorb_capabilities(&response);
            }
        }
        self.absorb_capabilities(&tagged);
        Ok(())
    }

    /// Send `ENABLE QRESYNC` or `ENABLE CONDSTORE` after post-auth
    /// CAPABILITY (P1-4, RFC 7162 §3.1). Sets `qresync_enabled` /
    /// `condstore_enabled` ONLY on tagged OK + matching untagged
    /// `* ENABLED` response.
    async fn negotiate_extensions(&mut self, cancel: &CancellationToken) -> Result<(), WireError> {
        let has_qresync = wire_parse::has_capability(&self.capabilities, "QRESYNC");
        let has_condstore = wire_parse::has_capability(&self.capabilities, "CONDSTORE");
        let has_enable = wire_parse::has_capability(&self.capabilities, "ENABLE");

        if has_qresync && has_enable {
            let (untagged, tagged) = self.run_command("ENABLE QRESYNC", cancel).await?;
            if matches!(
                wire_parse::tagged_status(&tagged),
                Some(imap_proto::Status::Ok)
            ) {
                let enabled = untagged.iter().any(|frame| {
                    frame
                        .windows(b"ENABLED".len())
                        .any(|w| w.eq_ignore_ascii_case(b"ENABLED"))
                        && frame
                            .windows(b"QRESYNC".len())
                            .any(|w| w.eq_ignore_ascii_case(b"QRESYNC"))
                });
                if enabled {
                    self.qresync_enabled = true;
                    self.condstore_enabled = true;
                    return Ok(());
                }
            }
            // QRESYNC refused: fall through to CONDSTORE.
        }
        if has_condstore && has_enable && !self.condstore_enabled {
            let (untagged, tagged) = self.run_command("ENABLE CONDSTORE", cancel).await?;
            if matches!(
                wire_parse::tagged_status(&tagged),
                Some(imap_proto::Status::Ok)
            ) {
                let enabled = untagged.iter().any(|frame| {
                    frame
                        .windows(b"ENABLED".len())
                        .any(|w| w.eq_ignore_ascii_case(b"ENABLED"))
                        && frame
                            .windows(b"CONDSTORE".len())
                            .any(|w| w.eq_ignore_ascii_case(b"CONDSTORE"))
                });
                if enabled {
                    self.condstore_enabled = true;
                }
            }
        }
        Ok(())
    }

    /// LOGIN with a quoted password (only ever called on a TLS stream).
    /// The full command buffer stays inside `Zeroizing` all the way to
    /// `write_all` — no un-zeroized heap copies (P2 #7).
    async fn login(
        &mut self,
        user: &str,
        password: &Zeroizing<String>,
        cancel: &CancellationToken,
    ) -> Result<(), WireError> {
        reject_crlf(user).map_err(WireError::Protocol)?;
        let user_q = imap_quote(user).map_err(WireError::Protocol)?;
        let pass_q = imap_quote(password).map_err(WireError::Protocol)?;
        // Build the entire wire line (tag + LOGIN + quoted creds + CRLF)
        // inside one Zeroizing buffer.
        let tag = self.next_tag();
        let mut cmd = Zeroizing::new(String::with_capacity(
            tag.len() + 7 + user_q.len() + pass_q.len() + 3,
        ));
        cmd.push_str(&tag);
        cmd.push_str(" LOGIN ");
        cmd.push_str(&user_q);
        cmd.push(' ');
        cmd.push_str(&pass_q);
        cmd.push_str("\r\n");
        // Write directly from the Zeroizing buffer — no intermediate copy.
        let stream = self.reader.get_mut();
        write_all_chunked(stream, cmd.as_bytes(), self.io_timeout, cancel).await?;
        // Read the tagged completion, skipping untagged frames.
        loop {
            let frame = self.read_response_frame(cancel).await?;
            if frame.starts_with(b"* ") {
                continue;
            }
            if frame.starts_with(tag.as_bytes()) && frame.get(tag.len()) == Some(&b' ') {
                let response = wire_parse::parse_frame(&frame).map_err(WireError::Protocol)?;
                return match wire_parse::tagged_status(&response) {
                    Some(imap_proto::Status::Ok) => Ok(()),
                    Some(imap_proto::Status::No) => Err(WireError::Rejected(sign_in_rejected())),
                    _ => Err(WireError::Protocol(AppError::Unavailable)),
                };
            }
            return Err(WireError::Protocol(AppError::Unavailable));
        }
    }

    /// RFC 7628 XOAUTH2 (SASL-IR initial response; answers an empty `+ `
    /// challenge with an empty line as Google requires).
    async fn authenticate_xoauth2(
        &mut self,
        user: &str,
        access_token: &Zeroizing<String>,
        cancel: &CancellationToken,
    ) -> Result<(), WireError> {
        reject_crlf(user).map_err(WireError::Protocol)?;
        let auth_string = Zeroizing::new(format!(
            "user={user}\x01auth=Bearer {}\x01\x01",
            access_token.as_str()
        ));
        let encoded = Zeroizing::new(
            base64::engine::general_purpose::STANDARD.encode(auth_string.as_bytes()),
        );
        let tag = self.next_tag();
        let cmd = Zeroizing::new(format!(
            "{tag} AUTHENTICATE XOAUTH2 {}\r\n",
            encoded.as_str()
        ));
        self.write_all(cmd.as_bytes(), cancel).await?;
        let mut challenged = false;
        loop {
            let frame = self.read_response_frame(cancel).await?;
            if frame.starts_with(b"+") {
                if challenged {
                    return Err(WireError::Protocol(AppError::Unavailable));
                }
                challenged = true;
                // Empty (or error) challenge: answer with an empty line.
                self.write_all(b"\r\n", cancel).await?;
                continue;
            }
            if frame.starts_with(b"* ") {
                continue;
            }
            if frame.starts_with(tag.as_bytes()) && frame.get(tag.len()) == Some(&b' ') {
                let response = wire_parse::parse_frame(&frame).map_err(WireError::Protocol)?;
                return match wire_parse::tagged_status(&response) {
                    Some(imap_proto::Status::Ok) => Ok(()),
                    Some(imap_proto::Status::No) => Err(WireError::Rejected(sign_in_rejected())),
                    _ => Err(WireError::Protocol(AppError::Unavailable)),
                };
            }
            return Err(WireError::Protocol(AppError::Unavailable));
        }
    }
}

/// Build the rustls client config: hybrid PQ provider first; loopback pin
/// store → in-handshake TOFU verifier, otherwise webpki roots.
fn build_tls_config(config: &WireImapConfig) -> Result<Arc<rustls::ClientConfig>, AppError> {
    ferripost_core::ensure_hybrid_tls_provider()?;
    let provider = ferripost_core::hybrid_crypto_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| AppError::Unavailable)?;
    let client_config = if let Some(LoopbackPinning {
        pin_store,
        account_id,
    }) = &config.loopback_pinning
    {
        let account = AccountId::try_from(*account_id).map_err(|_| AppError::InvalidInput)?;
        let verifier = PinningLoopbackVerifier::new(
            account,
            config.host.clone(),
            config.port,
            pin_store.clone(),
        );
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth()
    } else {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    Ok(Arc::new(client_config))
}

/// Full connect + handshake + capability + auth + extension negotiation
/// sequence. Returns the secured, authenticated stream or fails closed.
pub async fn connect_secured(
    config: &WireImapConfig,
    cancel: &CancellationToken,
) -> Result<SecuredImapStream, AppError> {
    connect_secured_inner(config, cancel)
        .await
        .map_err(WireError::into_app_error)
}

async fn connect_secured_inner(
    config: &WireImapConfig,
    cancel: &CancellationToken,
) -> Result<SecuredImapStream, WireError> {
    reject_crlf(&config.host).map_err(WireError::Protocol)?;
    match &config.auth {
        ImapAuth::Password { user, .. } | ImapAuth::XOAuth2 { user, .. } => {
            reject_crlf(user).map_err(WireError::Protocol)?
        }
    }
    let tls_config = build_tls_config(config).map_err(WireError::Protocol)?;
    let server_name = ServerName::try_from(config.host.clone())
        .map_err(|_| WireError::Protocol(AppError::InvalidInput))?;
    let addr = format!("{}:{}", config.host, config.port);
    let tcp = imap_io(config.connect_timeout, cancel, TcpStream::connect(&addr)).await?;

    // A configured pin store is only valid for genuinely loopback peers —
    // checked on the ACTUAL socket before any TLS handshake (zero TOCTOU).
    if config.loopback_pinning.is_some() {
        let peer = tcp
            .peer_addr()
            .map_err(|_| WireError::Transport(AppError::Unavailable))?;
        ensure_loopback_peer(&peer).map_err(WireError::Protocol)?;
    }

    let max_literal = config.max_literal_bytes;
    let mut secured = match config.tls_mode {
        ImapTlsMode::ImplicitTls => {
            let mut stream = SecuredImapStream::connect_implicit(
                tcp,
                tls_config,
                server_name,
                config.io_timeout,
                max_literal,
                cancel,
            )
            .await?;
            // The greeting arrives inside the TLS session.
            let greeting = stream.read_response_frame(cancel).await?;
            let response = wire_parse::parse_frame(&greeting).map_err(WireError::Protocol)?;
            match response {
                imap_proto::Response::Data {
                    status: imap_proto::Status::Ok | imap_proto::Status::PreAuth,
                    ..
                } => stream.absorb_capabilities(&response),
                _ => return Err(WireError::Protocol(AppError::Unavailable)),
            }
            stream
        }
        ImapTlsMode::StartTls => {
            let mut plain = PlainImapStream::new(tcp, config.io_timeout);
            let greeting = plain.read_greeting(cancel).await?;
            match wire_parse::parse_frame(&greeting).map_err(WireError::Protocol)? {
                imap_proto::Response::Data {
                    status: imap_proto::Status::Ok | imap_proto::Status::PreAuth,
                    ..
                } => {}
                _ => return Err(WireError::Protocol(AppError::Unavailable)),
            }
            // No credentials or mailbox commands before this consuming
            // upgrade; a STARTTLS refusal fails closed inside.
            let mut stream = plain
                .upgrade_starttls(tls_config, server_name, cancel)
                .await?;
            stream.max_literal_bytes = max_literal;
            stream
        }
    };

    secured.refresh_capabilities(cancel).await?;
    match &config.auth {
        ImapAuth::Password { user, password } => secured.login(user, password, cancel).await?,
        ImapAuth::XOAuth2 { user, access_token } => {
            secured
                .authenticate_xoauth2(user, access_token, cancel)
                .await?
        }
    }
    // Some servers expose more capabilities once authenticated.
    secured.refresh_capabilities(cancel).await?;
    // P1-4: negotiate QRESYNC/CONDSTORE via ENABLE after post-auth CAPABILITY.
    secured.negotiate_extensions(cancel).await?;
    Ok(secured)
}

/// Probe the TLS mode of a loopback IMAP server by reading its greeting
/// (P1-9). For loopback hosts ONLY: opens a TCP connection and waits up to
/// `min(timeout, 1500ms)` for an unsolicited plaintext greeting (`* OK` /
/// `* PREAUTH`). A plaintext greeting means STARTTLS; EOF/timeout/non-ASCII
/// (TLS alert) means implicit TLS. Non-loopback hosts fall back to
/// port-based inference (143 → STARTTLS, 993 → ImplicitTls).
pub async fn probe_loopback_tls_mode(
    host: &str,
    port: u16,
    timeout: Duration,
    cancel: &CancellationToken,
) -> ImapTlsMode {
    if !ferripost_core::is_loopback_host(host) {
        return if port == 143 {
            ImapTlsMode::StartTls
        } else {
            ImapTlsMode::ImplicitTls
        };
    }
    let probe_timeout = timeout.min(Duration::from_millis(1500));
    let addr = format!("{host}:{port}");
    let Ok(tcp) = imap_io(probe_timeout, cancel, TcpStream::connect(&addr))
        .await
        .map_err(WireError::into_app_error)
    else {
        return ImapTlsMode::ImplicitTls;
    };
    let mut reader = BufReader::new(tcp);
    match read_line_bounded(&mut reader, probe_timeout, cancel).await {
        Ok(line) => {
            // A plaintext IMAP greeting starts with `* OK` or `* PREAUTH`.
            if line.starts_with(b"* OK") || line.starts_with(b"* PREAUTH") {
                ImapTlsMode::StartTls
            } else {
                // Non-ASCII bytes (e.g. a TLS alert) or garbage → implicit TLS.
                ImapTlsMode::ImplicitTls
            }
        }
        Err(_) => ImapTlsMode::ImplicitTls,
    }
}

/// Probe whether a loopback SMTP server expects implicit TLS (P1-9).
/// Returns `true` when no plaintext `220` greeting arrives within
/// `min(timeout, 1500ms)` (TLS-first server), `false` when a plaintext
/// greeting is read (STARTTLS server). Non-loopback: 465 → implicit, else
/// STARTTLS.
pub async fn probe_loopback_smtp_implicit_tls(
    host: &str,
    port: u16,
    timeout: Duration,
    cancel: &CancellationToken,
) -> bool {
    if !ferripost_core::is_loopback_host(host) {
        return port == 465;
    }
    let probe_timeout = timeout.min(Duration::from_millis(1500));
    let addr = format!("{host}:{port}");
    let Ok(tcp) = imap_io(probe_timeout, cancel, TcpStream::connect(&addr))
        .await
        .map_err(WireError::into_app_error)
    else {
        return true;
    };
    let mut reader = BufReader::new(tcp);
    match read_line_bounded(&mut reader, probe_timeout, cancel).await {
        Ok(line) => !line.starts_with(b"220"),
        Err(_) => true,
    }
}

#[cfg(test)]
mod oversized_tests {
    use super::*;
    #[tokio::test]
    async fn only_well_framed_rich_fetch_lines_can_be_skipped() {
        let cancel = CancellationToken::new();
        let limit = Duration::from_secs(2);
        let payload = "x".repeat(MAX_IMAP_LINE_BYTES);
        for invalid in [
            format!("A1 OK {payload})\r\n"),
            format!("* 1 FETCH ({payload} {{bad}}\r\n"),
            format!("* 1 FETCH ({payload}\r\n"),
        ] {
            let mut reader = BufReader::new(invalid.as_bytes());
            assert!(
                fetch_line(&mut reader, limit, &cancel, false)
                    .await
                    .is_err()
            );
        }
        let oversized = format!("* 1 FETCH ({payload})\r\n");
        let mut strict = BufReader::new(oversized.as_bytes());
        assert!(
            read_line_bounded(&mut strict, limit, &cancel)
                .await
                .is_err()
        );
        let mut rich = BufReader::new(oversized.as_bytes());
        let (tail, total) = fetch_line(&mut rich, limit, &cancel, false)
            .await
            .expect("recoverable");
        assert_eq!(total, oversized.len());
        assert!(tail.len() <= 64);
    }
}
