//! Mandatory-TLS wire IMAP client implementing [`ImapSession`].
//!
//! The structural-TLS transport layer (streams, handshakes, frame reader,
//! command runner, authentication) lives in `wire_transport.rs`; response
//! parsing lives in `wire_parse.rs`. This module holds the configuration
//! types, command-injection validation, the lazily-connecting
//! [`WireImapSession`] and its [`ImapSession`] implementation.
//!
//! Security invariants (mirroring `smtp.rs`):
//! - **Structural TLS**: the plaintext pre-STARTTLS stream exposes ONLY
//!   greeting reading and the consuming STARTTLS upgrade — LOGIN/AUTHENTICATE/
//!   SELECT/FETCH do not exist on it, so plaintext credential transmission is
//!   unrepresentable. The secured stream is the only command-capable type and
//!   can only be constructed after a verified TLS handshake.
//! - **Bounded & cancellable I/O**: TCP connect, TLS handshakes, every read
//!   and every write are timeout-bounded and select against the cancellation
//!   token.
//! - **Injection-proof commands**: CR/LF/NUL are rejected in hosts, users,
//!   mailbox paths, flags and part specifiers; IMAP strings are quoted with
//!   escaping; UID sets and flags are validated before formatting.
//! - **Redacted `Debug`**: passwords and OAuth tokens never appear in debug
//!   output; secrets live in `Zeroizing` buffers.
//! - **Fail closed**: tagged NO/BAD, protocol violations, oversized literals
//!   and STARTTLS refusal abort the operation; broken streams are dropped so
//!   the next call reconnects cleanly.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AccountId, AppError, ServiceFuture};
use tokio::sync::{Mutex, OnceCell};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::wire_parse;
use super::{
    BodyStructurePart, ImapEnvelope, ImapFlagUpdate, ImapFolderInfo, ImapSession,
    ImapSessionFactory, ImapSyncBatch, MailboxStatus, VanishedRange,
};
use crate::loopback_tls::PinStore;

pub use super::wire_transport::{IMAP_CONNECT_TIMEOUT, IMAP_IO_TIMEOUT};
use super::wire_transport::{SecuredImapStream, connect_secured};

/// IMAP authentication material. `Debug` is redacted.
#[derive(Clone)]
pub enum ImapAuth {
    Password {
        user: String,
        password: Zeroizing<String>,
    },
    XOAuth2 {
        user: String,
        access_token: Zeroizing<String>,
    },
}

impl fmt::Debug for ImapAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password { user, .. } => f
                .debug_struct("Password")
                .field("user", user)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::XOAuth2 { user, .. } => f
                .debug_struct("XOAuth2")
                .field("user", user)
                .field("access_token", &"[REDACTED]")
                .finish(),
        }
    }
}

/// TLS mode for the IMAP connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImapTlsMode {
    /// Port 993: TLS handshake happens BEFORE reading any greeting bytes.
    ImplicitTls,
    /// Port 143: read greeting, send STARTTLS, upgrade to TLS BEFORE any
    /// LOGIN/AUTHENTICATE.
    StartTls,
}

/// Loopback TOFU pinning configuration — pairs the pin store with its
/// account so the invalid combination (store without account) is
/// unrepresentable (P2 #5).
#[derive(Clone)]
pub struct LoopbackPinning {
    pub pin_store: Arc<dyn PinStore>,
    pub account_id: i64,
}

impl fmt::Debug for LoopbackPinning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackPinning")
            .field("pin_store", &"<pin-store>")
            .field("account_id", &self.account_id)
            .finish()
    }
}

/// Wire IMAP connection configuration. `Debug` is redacted.
#[derive(Clone)]
pub struct WireImapConfig {
    pub host: String,
    pub port: u16,
    pub tls_mode: ImapTlsMode,
    pub auth: ImapAuth,
    /// TOFU pinning for loopback bridges (Proton Bridge). When set, the
    /// connected peer MUST be loopback and the certificate is pinned inside
    /// the TLS handshake.
    pub loopback_pinning: Option<LoopbackPinning>,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
    /// Hard cap on one synchronizing literal read (default 64 MiB — P1-13).
    pub max_literal_bytes: usize,
}

impl fmt::Debug for WireImapConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireImapConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls_mode", &self.tls_mode)
            .field("auth", &self.auth)
            .field("loopback_pinning", &self.loopback_pinning)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .field("max_literal_bytes", &self.max_literal_bytes)
            .finish()
    }
}

/// Reject CR, LF and NUL — the IMAP command-injection characters.
pub fn reject_crlf(s: &str) -> Result<(), AppError> {
    if s.contains(['\r', '\n', '\0']) {
        Err(AppError::InvalidInput)
    } else {
        Ok(())
    }
}

/// Quote an IMAP string (DQUOTE-wrapped, `\` and `"` escaped). Rejects CR/LF.
pub(crate) fn imap_quote(s: &str) -> Result<String, AppError> {
    reject_crlf(s)?;
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

/// Validate one flag for STORE/APPEND: optional leading `\`, then RFC 3501
/// atom characters only (no spaces, parens, quotes, wildcards or controls).
fn validate_flag(flag: &str) -> Result<(), AppError> {
    reject_crlf(flag)?;
    let atom = flag.strip_prefix('\\').unwrap_or(flag);
    let valid = !atom.is_empty()
        && atom
            .chars()
            .all(|c| c.is_ascii() && !c.is_ascii_control() && !" (){\"}%*]\\".contains(c));
    if valid {
        Ok(())
    } else {
        Err(AppError::InvalidInput)
    }
}

/// Validate a BODY part specifier: digits and dots only, no leading, trailing
/// or doubled dots (`^[0-9]+(\.[0-9]+)*$`).
fn validate_part(part: &str) -> Result<(), AppError> {
    let mut expect_digit = true;
    let mut any = false;
    for c in part.chars() {
        if c == '.' {
            if expect_digit {
                return Err(AppError::InvalidInput);
            }
            expect_digit = true;
        } else if c.is_ascii_digit() {
            expect_digit = false;
            any = true;
        } else {
            return Err(AppError::InvalidInput);
        }
    }
    if any && !expect_digit {
        Ok(())
    } else {
        Err(AppError::InvalidInput)
    }
}

/// Format a validated, sorted, de-duplicated UID set with consecutive-range
/// compression (`[1,2,3,5,7,8]` -> `"1:3,5,7:8"` — P2 #11). UID 0 and empty
/// sets are rejected.
fn format_uid_set(uids: &[u32]) -> Result<String, AppError> {
    if uids.is_empty() || uids.contains(&0) {
        return Err(AppError::InvalidInput);
    }
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    let mut i = 0;
    while i < sorted.len() {
        if !out.is_empty() {
            out.push(',');
        }
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    Ok(out)
}

/// Connection state guarded by one mutex: the stream plus the currently
/// selected mailbox path (SELECT state is per-connection).
#[derive(Default)]
struct ConnState {
    stream: Option<SecuredImapStream>,
    selected: Option<String>,
}

/// Boxed future returned by the operation closure.
type ConnFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;

/// Mandatory-TLS wire IMAP session. The connection is established lazily on
/// first use; I/O failures drop the stream so the next call reconnects.
pub struct WireImapSession {
    config: OnceCell<WireImapConfig>,
    /// Used only when `config` is empty (lazy construction via
    /// [`wire_session_factory`]); resolution errors surface from every
    /// operation until one succeeds.
    resolve: Arc<dyn Fn() -> Result<WireImapConfig, AppError> + Send + Sync>,
    state: Mutex<ConnState>,
}

impl WireImapSession {
    /// Create a session from a ready configuration.
    pub fn new(config: WireImapConfig) -> Self {
        let cell = OnceCell::new();
        // The cell is fresh, so set cannot fail.
        let _ = cell.set(config);
        Self {
            config: cell,
            resolve: Arc::new(|| Err(AppError::InvalidInput)),
            state: Mutex::new(ConnState::default()),
        }
    }

    /// Create a session that resolves its configuration on first use.
    pub fn lazy(resolve: Arc<dyn Fn() -> Result<WireImapConfig, AppError> + Send + Sync>) -> Self {
        Self {
            config: OnceCell::new(),
            resolve,
            state: Mutex::new(ConnState::default()),
        }
    }

    async fn config(&self) -> Result<&WireImapConfig, AppError> {
        if let Some(config) = self.config.get() {
            return Ok(config);
        }
        let resolved = (self.resolve)()?;
        Ok(self.config.get_or_init(|| async move { resolved }).await)
    }

    /// Run `op` with the secured stream and the selected-mailbox slot,
    /// connecting + authenticating lazily. Transport/protocol-level failures
    /// drop the stream and selection so the next call reconnects cleanly;
    /// definitive tagged NO/BAD rejections (`WireError::Rejected`) and
    /// input/policy errors keep the healthy stream (P1-20). Mutex
    /// acquisition selects against cancellation (P2 #10).
    async fn with_stream<T>(
        &self,
        cancel: &CancellationToken,
        op: impl for<'a> FnOnce(&'a mut SecuredImapStream, &'a mut Option<String>) -> ConnFuture<'a, T>,
    ) -> Result<T, AppError> {
        let mut state = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AppError::Cancelled),
            guard = self.state.lock() => guard,
        };
        if state.stream.is_none() {
            let config = self.config().await?;
            state.stream = Some(connect_secured(config, cancel).await?);
            state.selected = None;
        }
        let ConnState { stream, selected } = &mut *state;
        let Some(conn) = stream.as_mut() else {
            return Err(AppError::Unavailable);
        };
        let result = op(conn, selected).await;
        if matches!(&result, Err(AppError::Unavailable | AppError::Cancelled)) {
            *stream = None;
            *selected = None;
        }
        result
    }

    /// Box one session operation for the [`ImapSession`] trait.
    fn run_op<T>(
        &self,
        cancel: CancellationToken,
        op: impl for<'a> FnOnce(&'a mut SecuredImapStream, &'a mut Option<String>) -> ConnFuture<'a, T>
        + Send
        + 'static,
    ) -> ServiceFuture<'_, T>
    where
        T: Send + 'static,
    {
        Box::pin(async move { self.with_stream(&cancel, op).await })
    }
}

/// SELECT `path` on `conn` and parse the status. Appends `(CONDSTORE)` when
/// the server advertised it. `condstore`/`qresync` status derives from the
/// negotiated ENABLE state, not just capability advertisement (P1-4).
async fn select_on(
    conn: &mut SecuredImapStream,
    path: &str,
    cancel: &CancellationToken,
) -> Result<MailboxStatus, AppError> {
    let capabilities = conn.capabilities.clone();
    let quoted = imap_quote(path)?;
    let cmd = if wire_parse::has_capability(&capabilities, "CONDSTORE") {
        format!("SELECT {quoted} (CONDSTORE)")
    } else {
        format!("SELECT {quoted}")
    };
    let (untagged, tagged) = conn.send_command(&cmd, cancel).await?;
    wire_parse::parse_select(
        &untagged,
        &tagged,
        &capabilities,
        conn.condstore_enabled,
        conn.qresync_enabled,
    )
}

/// Ensure `path` is the selected mailbox, issuing SELECT when the recorded
/// selection differs.
async fn ensure_selected(
    conn: &mut SecuredImapStream,
    selected: &mut Option<String>,
    path: &str,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    reject_crlf(path)?;
    if selected.as_deref() == Some(path) {
        return Ok(());
    }
    select_on(conn, path, cancel).await?;
    *selected = Some(path.to_owned());
    Ok(())
}

/// Fetch one BODY section literal (`fetch_raw` with empty `section`,
/// `fetch_part` with a validated part specifier).
async fn fetch_section(
    conn: &mut SecuredImapStream,
    uid: u32,
    section: &str,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, AppError> {
    let (untagged, _) = conn
        .send_command(&format!("UID FETCH {uid} (BODY.PEEK[{section}])"), cancel)
        .await?;
    wire_parse::extract_section_data(&untagged)
}

/// Without UIDPLUS leave the selected messages flagged as deleted. A
/// mailbox-wide EXPUNGE could permanently erase another client’s deletions.
async fn expunge_uids(
    conn: &mut SecuredImapStream,
    set: &str,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    if wire_parse::has_capability(&conn.capabilities, "UIDPLUS") {
        conn.send_command(&format!("UID EXPUNGE {set}"), cancel)
            .await?;
    }
    Ok(())
}

/// A malformed ENVELOPE must never be treated as proof of expunge. Fetch
/// the authoritative UID/flags set separately and fill in intact envelopes.
async fn fetch_envelopes_range(
    conn: &mut SecuredImapStream,
    uid_start: u32,
    uid_end: u32,
    cancel: &CancellationToken,
) -> Result<Result<Vec<ImapEnvelope>, AppError>, AppError> {
    let mut items = String::from(
        "UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE \
         BODY.PEEK[HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES \
         LIST-UNSUBSCRIBE LIST-UNSUBSCRIBE-POST)]",
    );
    if wire_parse::has_capability(&conn.capabilities, "CONDSTORE") {
        items.push_str(" MODSEQ");
    }
    if wire_parse::has_capability(&conn.capabilities, "X-GM-EXT-1") {
        items.push_str(" X-GM-MSGID X-GM-THRID");
    }
    let cmd = format!("UID FETCH {uid_start}:{uid_end} ({items})");
    let (untagged, skipped) = conn.fetch_envelope_frames(&cmd, cancel).await?;
    match wire_parse::parse_envelopes(&untagged, uid_start, uid_end) {
        Ok(envelopes) if !skipped => Ok(Ok(envelopes)),
        _ => {
            let cmd = format!("UID FETCH {uid_start}:{uid_end} (UID FLAGS RFC822.SIZE)");
            let (minimal, _) = conn.send_command(&cmd, cancel).await?;
            let mut snapshot = match wire_parse::parse_envelopes(&minimal, uid_start, uid_end) {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(Err(error)),
            };
            for frame in &untagged {
                if let Ok(mut parsed) =
                    wire_parse::parse_envelopes(std::slice::from_ref(frame), uid_start, uid_end)
                    && let Some(env) = parsed.pop()
                    && let Some(slot) = snapshot.iter_mut().find(|e| e.uid == env.uid)
                {
                    *slot = env;
                }
            }
            Ok(Ok(snapshot))
        }
    }
}

impl ImapSession for WireImapSession {
    fn list_folders(&self, cancel: &CancellationToken) -> ServiceFuture<'_, Vec<ImapFolderInfo>> {
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, _selected| {
            Box::pin(async move {
                let plain = "LIST \"\" \"*\"";
                let with_return = "LIST \"\" \"*\" RETURN (SPECIAL-USE)";
                let prefer_return = wire_parse::has_capability(&conn.capabilities, "SPECIAL-USE");
                let first = if prefer_return { with_return } else { plain };
                let (mut untagged, mut tagged) = conn.run_command(first, &cancel).await?;
                if prefer_return
                    && !matches!(
                        wire_parse::tagged_status(&tagged),
                        Some(imap_proto::Status::Ok)
                    )
                {
                    // Advertised but rejected: fall back to plain LIST.
                    (untagged, tagged) = conn.run_command(plain, &cancel).await?;
                }
                if !matches!(
                    wire_parse::tagged_status(&tagged),
                    Some(imap_proto::Status::Ok)
                ) {
                    return Err(AppError::Unavailable);
                }
                wire_parse::parse_list(&untagged)
            })
        })
    }

    fn select(&self, path: &str, cancel: &CancellationToken) -> ServiceFuture<'_, MailboxStatus> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                let status = select_on(conn, &path, &cancel).await?;
                *selected = Some(path.clone());
                Ok(status)
            })
        })
    }

    fn fetch_envelopes(
        &self,
        path: &str,
        uid_start: u32,
        uid_end: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ImapSyncBatch> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                if uid_start == 0 || uid_start > uid_end {
                    return Err(AppError::InvalidInput);
                }
                ensure_selected(conn, selected, &path, &cancel).await?;
                let batch = fetch_envelopes_range(conn, uid_start, uid_end, &cancel).await?;
                match batch {
                    Ok(envelopes) => Ok(ImapSyncBatch::CompleteSnapshot {
                        uid_start,
                        uid_end,
                        envelopes,
                    }),
                    // Unverifiable batch: fail closed without advancing
                    // cursors or deleting local rows.
                    Err(_) => Ok(ImapSyncBatch::Incomplete {
                        envelopes: Vec::new(),
                    }),
                }
            })
        })
    }

    fn fetch_raw(
        &self,
        path: &str,
        uid: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<u8>> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                ensure_selected(conn, selected, &path, &cancel).await?;
                fetch_section(conn, uid, "", &cancel).await
            })
        })
    }

    fn fetch_raw_batch(
        &self,
        path: &str,
        uids: &[u32],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<(u32, Vec<u8>)>> {
        let path = path.to_owned();
        let uids = uids.to_vec();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                let set = format_uid_set(&uids)?;
                ensure_selected(conn, selected, &path, &cancel).await?;
                let (untagged, _) = conn
                    .send_command(&format!("UID FETCH {set} (UID BODY.PEEK[])"), &cancel)
                    .await?;
                wire_parse::extract_raw_messages(&untagged)
            })
        })
    }

    fn first_uid_since(
        &self,
        path: &str,
        since_ms: i64,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Option<u32>> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                let since = chrono::DateTime::from_timestamp_millis(since_ms)
                    .ok_or(AppError::InvalidInput)?
                    .format("%d-%b-%Y");
                ensure_selected(conn, selected, &path, &cancel).await?;
                // Only the lowest match matters; large mailboxes would
                // otherwise list every UID.
                let scope = if wire_parse::has_capability(&conn.capabilities, "ESEARCH") {
                    "RETURN (MIN) "
                } else {
                    ""
                };
                let command = format!("UID SEARCH {scope}SINCE {since}");
                let (untagged, _) = conn.send_command(&command, &cancel).await?;
                Ok(wire_parse::lowest_search_uid(&untagged))
            })
        })
    }

    fn wait_for_change(
        &self,
        path: &str,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, bool> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                if !wire_parse::has_capability(&conn.capabilities, "IDLE") {
                    return Err(AppError::PolicyDenied);
                }
                ensure_selected(conn, selected, &path, &cancel).await?;
                Ok(conn.idle(limit, &cancel).await?)
            })
        })
    }

    fn fetch_bodystructure(
        &self,
        path: &str,
        uid: u32,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<BodyStructurePart>> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                ensure_selected(conn, selected, &path, &cancel).await?;
                let (untagged, _) = conn
                    .send_command(&format!("UID FETCH {uid} (BODYSTRUCTURE)"), &cancel)
                    .await?;
                wire_parse::parse_bodystructure(&untagged)
            })
        })
    }

    fn fetch_part(
        &self,
        path: &str,
        uid: u32,
        part: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<u8>> {
        let path = path.to_owned();
        let part = part.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                validate_part(&part)?;
                ensure_selected(conn, selected, &path, &cancel).await?;
                fetch_section(conn, uid, &part, &cancel).await
            })
        })
    }

    fn fetch_changed_since(
        &self,
        path: &str,
        mod_seq: u64,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<ImapFlagUpdate>> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                if mod_seq == 0 {
                    return Err(AppError::InvalidInput);
                }
                ensure_selected(conn, selected, &path, &cancel).await?;
                let cmd = format!("UID FETCH 1:* (UID FLAGS MODSEQ) (CHANGEDSINCE {mod_seq})");
                let (untagged, _) = conn.send_command(&cmd, &cancel).await?;
                wire_parse::parse_flag_updates(&untagged)
            })
        })
    }

    fn fetch_vanished(
        &self,
        path: &str,
        mod_seq: u64,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, Vec<VanishedRange>> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                if mod_seq == 0 {
                    return Err(AppError::InvalidInput);
                }
                ensure_selected(conn, selected, &path, &cancel).await?;
                let cmd = format!("UID FETCH 1:* (UID) (CHANGEDSINCE {mod_seq} VANISHED)");
                let (untagged, _) = conn.send_command(&cmd, &cancel).await?;
                wire_parse::parse_vanished(&untagged)
            })
        })
    }

    fn store_flags(
        &self,
        path: &str,
        uids: &[u32],
        add: &[String],
        remove: &[String],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()> {
        let path = path.to_owned();
        let uids = uids.to_vec();
        let add = add.to_vec();
        let remove = remove.to_vec();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                for flag in add.iter().chain(remove.iter()) {
                    validate_flag(flag)?;
                }
                let set = format_uid_set(&uids)?;
                ensure_selected(conn, selected, &path, &cancel).await?;
                if !add.is_empty() {
                    conn.send_command(
                        &format!("UID STORE {set} +FLAGS.SILENT ({})", add.join(" ")),
                        &cancel,
                    )
                    .await?;
                }
                if !remove.is_empty() {
                    conn.send_command(
                        &format!("UID STORE {set} -FLAGS.SILENT ({})", remove.join(" ")),
                        &cancel,
                    )
                    .await?;
                }
                Ok(())
            })
        })
    }

    fn move_messages(
        &self,
        path: &str,
        uids: &[u32],
        target: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()> {
        let path = path.to_owned();
        let uids = uids.to_vec();
        let target = target.to_owned();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                reject_crlf(&target)?;
                let set = format_uid_set(&uids)?;
                let quoted_target = imap_quote(&target)?;
                ensure_selected(conn, selected, &path, &cancel).await?;
                if wire_parse::has_capability(&conn.capabilities, "MOVE") {
                    conn.send_command(&format!("UID MOVE {set} {quoted_target}"), &cancel)
                        .await?;
                } else {
                    conn.send_command(&format!("UID COPY {set} {quoted_target}"), &cancel)
                        .await?;
                    conn.send_command(
                        &format!("UID STORE {set} +FLAGS.SILENT (\\Deleted)"),
                        &cancel,
                    )
                    .await?;
                    expunge_uids(conn, &set, &cancel).await?;
                }
                Ok(())
            })
        })
    }

    fn delete_messages(
        &self,
        path: &str,
        uids: &[u32],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()> {
        let path = path.to_owned();
        let uids = uids.to_vec();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, selected| {
            Box::pin(async move {
                let set = format_uid_set(&uids)?;
                ensure_selected(conn, selected, &path, &cancel).await?;
                conn.send_command(
                    &format!("UID STORE {set} +FLAGS.SILENT (\\Deleted)"),
                    &cancel,
                )
                .await?;
                expunge_uids(conn, &set, &cancel).await
            })
        })
    }

    fn append_message(
        &self,
        path: &str,
        flags: &[String],
        raw: &[u8],
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, ()> {
        let path = path.to_owned();
        let flags = flags.to_vec();
        let raw = raw.to_vec();
        let cancel = cancel.clone();
        self.run_op(cancel.clone(), move |conn, _selected| {
            Box::pin(async move {
                reject_crlf(&path)?;
                for flag in &flags {
                    validate_flag(flag)?;
                }
                // Synchronizing literal: wait for the `+` continuation before
                // sending the message bytes. Skip any untagged `* ` frames
                // first (P2 #8).
                let tag = conn.next_tag();
                let mut head = Vec::with_capacity(path.len() + flags.len() * 8 + 64);
                head.extend_from_slice(tag.as_bytes());
                head.extend_from_slice(b" APPEND ");
                head.extend_from_slice(imap_quote(&path)?.as_bytes());
                if !flags.is_empty() {
                    head.push(b' ');
                    head.push(b'(');
                    head.extend_from_slice(flags.join(" ").as_bytes());
                    head.push(b')');
                }
                head.extend_from_slice(format!(" {{{}}}\r\n", raw.len()).as_bytes());
                conn.write_all(&head, &cancel).await?;
                // Skip untagged `* ` frames before the `+` continuation.
                loop {
                    let frame = conn.read_response_frame(&cancel).await?;
                    if frame.starts_with(b"* ") {
                        continue;
                    }
                    if frame.starts_with(b"+") {
                        let mut body = Vec::with_capacity(raw.len() + 2);
                        body.extend_from_slice(&raw);
                        body.extend_from_slice(b"\r\n");
                        conn.write_all(&body, &cancel).await?;
                        break;
                    }
                    // Tagged rejection before the literal, or garbage.
                    return Err(AppError::Unavailable);
                }
                let response = conn.read_until_tagged(&tag, &cancel).await?;
                if matches!(
                    wire_parse::tagged_status(&response),
                    Some(imap_proto::Status::Ok)
                ) {
                    Ok(())
                } else {
                    Err(AppError::PolicyDenied)
                }
            })
        })
    }

    fn current_uidvalidity(
        &self,
        path: &str,
        cancel: &CancellationToken,
    ) -> ServiceFuture<'_, u64> {
        let path = path.to_owned();
        let cancel = cancel.clone();
        Box::pin(async move {
            let status = self.select(&path, &cancel).await?;
            Ok(status.uidvalidity)
        })
    }
}

/// Build an [`ImapSessionFactory`] that resolves each account's wire config on
/// first use. Resolution failures surface cleanly from every operation until
/// a config becomes available.
pub fn wire_session_factory(
    resolve_config: Arc<dyn Fn(AccountId) -> Result<WireImapConfig, AppError> + Send + Sync>,
) -> ImapSessionFactory {
    Arc::new(move |account: AccountId| {
        let resolve = resolve_config.clone();
        Arc::new(WireImapSession::lazy(Arc::new(move || resolve(account)))) as Arc<dyn ImapSession>
    })
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
