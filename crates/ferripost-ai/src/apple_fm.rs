//! Native `ferripost-fm` Swift sidecar driver.
//!
//! Talks to the existing `ferripost-fm` binary over its exact NDJSON
//! stdin/stdout protocol:
//! - `check` — one-shot availability probe (cached 60 s),
//! - `serve` — long-lived process for `gate`/`triage` requests
//!   (`{"id":N,"mode":…,"instructions":…,"prompt":…}` →
//!   `{"id":N,"ok":true,"result":{…}}` / `{"id":N,"ok":false,"error":…}`),
//! - `stt-check` / `stt-install` / `transcribe <wav> <locale>` — one-shot
//!   speech modes (stt-check cached 60 s; transcribe takes a 0o600 temp WAV
//!   that is always unlinked on drop).
//!
//! Reliability guarantees:
//! - Clean shutdown: stdin is closed so Swift's `readLine()` hits EOF
//!   gracefully, a brief exit window is awaited, then `kill()` (SIGKILL) — no
//!   orphan `ferripost-fm` lingers.
//! - Stdout line buffer is bounded ([`MAX_LINE_BYTES`]).
//! - 60-second availability cache for BOTH Apple FM (`check`) AND Apple
//!   Speech (`stt-check`).
//! - The binary path is injectable so tests exercise the real NDJSON protocol
//!   and clean shutdown against a tiny mock process.

use ferripost_core::{AppError, ServiceFuture};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::resource_gate::{APPLE_FM_POLICY, Lane, TwoLaneResourceGate};

/// Availability cache lifetime for both `check` and `stt-check`.
pub const STATUS_CACHE_TTL: Duration = Duration::from_secs(60);
/// Timeout of one `check` probe.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout of one `stt-check` probe.
pub const STT_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout of one `transcribe` run.
pub const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(180);
/// Timeout of one `stt-install` run.
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Default per-request timeout on the serve connection.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Bounded stdout line buffer: a helper line larger than this kills the
/// connection instead of growing memory without bound.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Grace window after closing stdin before SIGKILL during shutdown.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Availability state of the on-device model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppleFmState {
    Available,
    AppleIntelligenceOff,
    ModelNotReady,
    DeviceUnsupported,
    HelperMissing,
    Error,
}

/// Result of a `check` probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppleFmStatus {
    pub state: AppleFmState,
    pub detail: Option<String>,
}

/// Result of an `stt-check` probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppleSpeechStatus {
    pub state: String,
    pub engine: Option<String>,
}

/// Sidecar errors; guardrail refusals get their own variant so triage can
/// write a neutral verdict instead of burning the job.
#[derive(Debug, thiserror::Error)]
pub enum AppleFmError {
    #[error("ferripost-fm helper is missing")]
    HelperMissing,
    #[error("guardrail refusal: {0}")]
    Guardrail(String),
    #[error("timed out waiting for the helper")]
    Timeout,
    #[error("helper error: {0}")]
    Helper(String),
    #[error("helper protocol error: {0}")]
    Protocol(String),
    #[error("speech error {code}: {detail}")]
    Speech { code: String, detail: String },
    #[error("io error: {0}")]
    Io(String),
}

impl From<AppleFmError> for AppError {
    fn from(error: AppleFmError) -> Self {
        match error {
            AppleFmError::Guardrail(_) => AppError::PolicyDenied,
            AppleFmError::HelperMissing
            | AppleFmError::Timeout
            | AppleFmError::Helper(_)
            | AppleFmError::Protocol(_)
            | AppleFmError::Speech { .. }
            | AppleFmError::Io(_) => AppError::Unavailable,
        }
    }
}

/// One long-lived `serve` connection.
struct ServeConn {
    child: Child,
    stdin: ChildStdin,
    stdout: BoundedLines,
}

/// Bounded stdout line reader: a helper line larger than [`MAX_LINE_BYTES`]
/// is an error instead of unbounded memory growth. Memory stays within
/// MAX_LINE_BYTES + one read chunk.
struct BoundedLines {
    reader: BufReader<tokio::process::ChildStdout>,
    buf: Vec<u8>,
}

const READ_CHUNK: usize = 8192;

impl BoundedLines {
    fn new(reader: BufReader<tokio::process::ChildStdout>) -> Self {
        Self {
            reader,
            buf: Vec::new(),
        }
    }

    /// Reads one line (without the newline). `Ok(None)` at EOF.
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=pos).collect();
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            if self.buf.len() >= MAX_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "helper line exceeds the size bound",
                ));
            }
            let mut chunk = [0u8; READ_CHUNK];
            let n = self.reader.read(&mut chunk).await?;
            if n == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.buf);
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

impl ServeConn {
    /// Closes stdin (EOF for the helper), awaits a graceful exit for
    /// `grace`, then SIGKILLs. No orphan process remains either way.
    async fn shutdown(mut self, grace: Duration) {
        // Close stdin: Swift's readLine() hits EOF and the helper exits.
        drop(self.stdin);
        let exited = tokio::time::timeout(grace, self.child.wait()).await;
        if exited.is_err() {
            let _ = self.child.start_kill();
            let _ = self.child.wait().await;
        }
    }
}

/// Driver for one `ferripost-fm` binary.
pub struct AppleFmSidecar {
    binary: PathBuf,
    gate: Arc<TwoLaneResourceGate>,
    serve: tokio::sync::Mutex<Option<ServeConn>>,
    status_cache: StdMutex<Option<(Instant, AppleFmStatus)>>,
    /// P1 #27: speech availability cached PER LOCALE — alternating de-DE /
    /// en-US within 60 s must not serve a stale cross-locale status.
    stt_cache: StdMutex<HashMap<String, (Instant, AppleSpeechStatus)>>,
    next_id: AtomicU64,
    request_timeout: Duration,
}

impl std::fmt::Debug for AppleFmSidecar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppleFmSidecar")
            .field("binary", &self.binary)
            .finish_non_exhaustive()
    }
}

impl AppleFmSidecar {
    /// `binary` is injectable: tests point at a mock script exercising the
    /// real NDJSON protocol.
    pub fn new(binary: PathBuf) -> Self {
        Self {
            binary,
            gate: Arc::new(TwoLaneResourceGate::new(APPLE_FM_POLICY)),
            serve: tokio::sync::Mutex::new(None),
            status_cache: StdMutex::new(None),
            stt_cache: StdMutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            request_timeout: REQUEST_TIMEOUT,
        }
    }

    /// Overrides the per-request serve timeout (tests).
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Default helper path: `FERRIPOST_FM_BINARY` override, then `ferripost-fm`
    /// next to the current executable.
    pub fn default_binary_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("FERRIPOST_FM_BINARY")
            && !path.is_empty()
        {
            let candidate = PathBuf::from(path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let exe = std::env::current_exe().ok()?;
        let adjacent = exe.parent()?.join("ferripost-fm");
        adjacent.is_file().then_some(adjacent)
    }

    fn lock_cache<T>(cache: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
        cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Availability of the on-device model, cached for [`STATUS_CACHE_TTL`].
    pub async fn check(&self) -> AppleFmStatus {
        self.check_cached(false).await
    }

    /// `force` bypasses the cache (settings refetch).
    pub async fn check_cached(&self, force: bool) -> AppleFmStatus {
        if !force {
            let cache = Self::lock_cache(&self.status_cache);
            if let Some((at, status)) = cache.as_ref()
                && at.elapsed() < STATUS_CACHE_TTL
            {
                return status.clone();
            }
        }
        let status = self.run_check().await;
        *Self::lock_cache(&self.status_cache) = Some((Instant::now(), status.clone()));
        status
    }

    async fn run_check(&self) -> AppleFmStatus {
        if !self.binary.is_file() {
            return AppleFmStatus {
                state: AppleFmState::HelperMissing,
                detail: None,
            };
        }
        // P1 #27: kill_on_drop(true) guarantees the child is reaped even when
        // the timeout drops the output future mid-spawn.
        let mut command = Command::new(&self.binary);
        command.arg("check").kill_on_drop(true);
        let output = tokio::time::timeout(CHECK_TIMEOUT, command.output()).await;
        let Ok(Ok(output)) = output else {
            return AppleFmStatus {
                state: AppleFmState::Error,
                detail: Some("check timed out or failed".to_owned()),
            };
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'));
        let Some(line) = line else {
            return AppleFmStatus {
                state: AppleFmState::Error,
                detail: Some("unreadable helper answer".to_owned()),
            };
        };
        let Ok(parsed) = serde_json::from_str::<Value>(line) else {
            return AppleFmStatus {
                state: AppleFmState::Error,
                detail: Some("unreadable helper answer".to_owned()),
            };
        };
        if parsed.get("state").and_then(Value::as_str) == Some("available") {
            return AppleFmStatus {
                state: AppleFmState::Available,
                detail: None,
            };
        }
        let reason = parsed.get("reason").and_then(Value::as_str).unwrap_or("");
        let state = match reason {
            "appleIntelligenceNotEnabled" => AppleFmState::AppleIntelligenceOff,
            "modelNotReady" => AppleFmState::ModelNotReady,
            "deviceNotEligible" => AppleFmState::DeviceUnsupported,
            _ => AppleFmState::Error,
        };
        AppleFmStatus {
            state,
            detail: Some(reason.to_owned()),
        }
    }

    /// One request on the long-lived serve connection, serialised through the
    /// Apple FM resource gate (one serial helper process).
    ///
    /// P1 #27: cancellation is raced against BOTH the serve-mutex lock
    /// acquisition AND the stdin/stdout IO — not just the gate acquisition.
    /// A protocol error, oversized line or mid-response cancellation retires
    /// and reaps the poisoned child immediately so the next request spawns a
    /// clean helper.
    pub async fn request(
        &self,
        lane: Lane,
        mode: &str,
        instructions: &str,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, AppleFmError> {
        if cancel.is_cancelled() {
            return Err(AppleFmError::Helper("cancelled".to_owned()));
        }
        let _permit = self
            .gate
            .acquire_lane(lane, cancel)
            .await
            .map_err(|e| AppleFmError::Helper(format!("gate: {e}")))?;
        // Race the serve-mutex lock against cancellation (P1 #27).
        let mut guard = tokio::select! {
            guard = self.serve.lock() => guard,
            _ = cancel.cancelled() => {
                return Err(AppleFmError::Helper("cancelled waiting for serve lock".to_owned()));
            }
        };
        if guard.is_none() {
            *guard = Some(self.spawn_serve()?);
        }
        let conn = guard.as_mut().ok_or(AppleFmError::HelperMissing)?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let payload = json!({
            "id": id,
            "mode": mode,
            "instructions": instructions,
            "prompt": prompt,
        });
        // Race the stdin write against cancellation and the timeout.
        let write = async {
            conn.stdin.write_all(payload.to_string().as_bytes()).await?;
            conn.stdin.write_all(b"\n").await?;
            conn.stdin.flush().await
        };
        let write_result = tokio::select! {
            result = tokio::time::timeout(self.request_timeout, write) => result,
            _ = cancel.cancelled() => {
                Self::kill_conn(&mut guard).await;
                return Err(AppleFmError::Helper("cancelled during write".to_owned()));
            }
        };
        match write_result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                Self::kill_conn(&mut guard).await;
                return Err(AppleFmError::Io(e.to_string()));
            }
            Err(_) => {
                Self::kill_conn(&mut guard).await;
                return Err(AppleFmError::Timeout);
            }
        }
        // Race the response read against cancellation and the timeout.
        let read = Self::read_response(conn, id);
        let read_result = tokio::select! {
            result = tokio::time::timeout(self.request_timeout, read) => result,
            _ = cancel.cancelled() => {
                // P1 #27: mid-response cancellation poisons the connection —
                // the helper may be mid-write. Retire and reap it immediately.
                Self::kill_conn(&mut guard).await;
                return Err(AppleFmError::Helper("cancelled mid-response".to_owned()));
            }
        };
        match read_result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => {
                // P1 #27: protocol errors, oversized lines and helper errors
                // all poison the connection. Retire and reap so the next
                // request spawns a clean helper.
                match &e {
                    AppleFmError::Protocol(_) | AppleFmError::Helper(_) | AppleFmError::Io(_) => {
                        Self::kill_conn(&mut guard).await;
                    }
                    _ => {}
                }
                Err(e)
            }
            Err(_) => {
                // Timed out: the helper is stuck — kill it so the next
                // request gets a fresh process.
                Self::kill_conn(&mut guard).await;
                Err(AppleFmError::Timeout)
            }
        }
    }

    /// Reads helper lines until the answer for `id` arrives. Lines are
    /// bounded by [`MAX_LINE_BYTES`].
    async fn read_response(conn: &mut ServeConn, id: u64) -> Result<Value, AppleFmError> {
        loop {
            let line = match conn.stdout.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => {
                    return Err(AppleFmError::Helper(
                        "helper closed the connection".to_owned(),
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    return Err(AppleFmError::Protocol(e.to_string()));
                }
                Err(e) => return Err(AppleFmError::Io(e.to_string())),
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(line) else {
                continue; // half a line or framework log — keep reading
            };
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // answer for another request
            }
            if message.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
            let error = message
                .get("error")
                .or_else(|| message.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("helper error")
                .to_owned();
            return Err(classify_helper_error(&error));
        }
    }

    async fn kill_conn(guard: &mut tokio::sync::MutexGuard<'_, Option<ServeConn>>) {
        if let Some(conn) = guard.take() {
            conn.shutdown(Duration::ZERO).await;
        }
    }

    fn spawn_serve(&self) -> Result<ServeConn, AppleFmError> {
        let mut child = Command::new(&self.binary)
            .arg("serve")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            // Drain stderr so framework logging never fills the pipe.
            .stderr(std::process::Stdio::null())
            // P1 #27: kill_on_drop guarantees the child is reaped even if the
            // ServeConn is dropped without an explicit shutdown.
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| AppleFmError::Io(format!("helper start failed: {e}")))?;
        let stdin = child.stdin.take().ok_or(AppleFmError::HelperMissing)?;
        let stdout = child.stdout.take().ok_or(AppleFmError::HelperMissing)?;
        Ok(ServeConn {
            child,
            stdin,
            stdout: BoundedLines::new(BufReader::new(stdout)),
        })
    }

    /// A triage request to the on-device model. Guardrail refusals get their
    /// own error; a context overflow retries once with a shortened prompt.
    pub async fn triage(
        &self,
        lane: Lane,
        instructions: &str,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, AppleFmError> {
        match self
            .request(lane, "triage", instructions, prompt, cancel)
            .await
        {
            Err(AppleFmError::Helper(message)) if message.to_lowercase().contains("context") => {
                let shortened: String = prompt.chars().take(6000).collect();
                self.request(lane, "triage", instructions, &shortened, cancel)
                    .await
            }
            other => other,
        }
    }

    /// Task gate (M88): the narrow yes/no question "is a human asking the
    /// account owner personally?". Errors count conservatively as no.
    pub async fn gate_question(
        &self,
        lane: Lane,
        instructions: &str,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, AppleFmError> {
        let result = self
            .request(lane, "gate", instructions, prompt, cancel)
            .await;
        gate_outcome(result)
    }

    /// One-shot speech mode helper; returns the parsed JSON answer line.
    async fn run_speech(&self, args: &[&str], timeout: Duration) -> Result<Value, AppleFmError> {
        if !self.binary.is_file() {
            return Err(AppleFmError::HelperMissing);
        }
        // P1 #27: kill_on_drop(true) guarantees the child is terminated even
        // when the timeout drops the output future mid-run.
        let mut command = Command::new(&self.binary);
        command.args(args).kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| AppleFmError::Timeout)?
            .map_err(|e| AppleFmError::Io(e.to_string()))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        // The last non-empty JSON line carries the answer (framework logs
        // may precede it).
        let line = stdout
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with('{'))
            .ok_or_else(|| AppleFmError::Protocol("unreadable helper answer".to_owned()))?;
        serde_json::from_str(line).map_err(|e| AppleFmError::Protocol(e.to_string()))
    }

    /// Apple Speech availability, cached PER LOCALE for [`STATUS_CACHE_TTL`]
    /// (P1 #27: alternating de-DE / en-US within 60 s must not cross-serve).
    pub async fn stt_check(&self, locale: &str) -> Result<AppleSpeechStatus, AppleFmError> {
        {
            let cache = Self::lock_cache(&self.stt_cache);
            if let Some((at, status)) = cache.get(locale)
                && at.elapsed() < STATUS_CACHE_TTL
            {
                return Ok(status.clone());
            }
        }
        let reply = self
            .run_speech(&["stt-check", locale], STT_CHECK_TIMEOUT)
            .await?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            let status = AppleSpeechStatus {
                state: reply
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("unavailable")
                    .to_owned(),
                engine: reply
                    .get("engine")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            Self::lock_cache(&self.stt_cache)
                .insert(locale.to_owned(), (Instant::now(), status.clone()));
            return Ok(status);
        }
        Err(speech_error(&reply))
    }

    /// Installs the speech assets for a locale (one-shot, long timeout).
    pub async fn stt_install(&self, locale: &str) -> Result<AppleSpeechStatus, AppleFmError> {
        let reply = self
            .run_speech(&["stt-install", locale], INSTALL_TIMEOUT)
            .await?;
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(AppleSpeechStatus {
                state: reply
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("available")
                    .to_owned(),
                engine: reply
                    .get("engine")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
        Err(speech_error(&reply))
    }

    /// On-device dictation. The audio goes as a temporary WAV file (0o600,
    /// always unlinked on drop) — robust for several minutes without base64
    /// bloat over the pipe.
    pub async fn transcribe(&self, wav_bytes: &[u8], locale: &str) -> Result<String, AppleFmError> {
        let wav = TempWav::new(wav_bytes)?;
        let path = wav.path.to_string_lossy().into_owned();
        let reply = self
            .run_speech(&["transcribe", &path, locale], TRANSCRIBE_TIMEOUT)
            .await?;
        // `wav` drops here: the temp file is unlinked on every path.
        if reply.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(reply
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned());
        }
        Err(speech_error(&reply))
    }

    /// Clean shutdown: close stdin (EOF), await a brief graceful exit, then
    /// SIGKILL. Call on app exit; [`Drop`] is the backstop.
    pub async fn shutdown(&self) {
        let mut guard = self.serve.lock().await;
        if let Some(conn) = guard.take() {
            conn.shutdown(SHUTDOWN_GRACE).await;
        }
    }
}

impl Drop for AppleFmSidecar {
    fn drop(&mut self) {
        // Best-effort backstop: close stdin, brief graceful window, SIGKILL,
        // then reap. No orphan helper lingers.
        if let Ok(mut guard) = self.serve.try_lock()
            && let Some(mut conn) = guard.take()
        {
            drop(conn.stdin);
            let deadline = std::time::Instant::now() + SHUTDOWN_GRACE;
            loop {
                match conn.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    _ => break,
                }
            }
            let _ = conn.child.start_kill();
            // Reap the killed child so no zombie remains.
            let reap_deadline = std::time::Instant::now() + Duration::from_secs(1);
            while std::time::Instant::now() < reap_deadline {
                if let Ok(Some(_)) = conn.child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

impl crate::AiProvider for AppleFmSidecar {
    fn complete(&self, prompt: String) -> ServiceFuture<'_, String> {
        Box::pin(async move {
            let result = self
                .triage(
                    Lane::Foreground,
                    "You are Ferripost's on-device mail assistant. Answer briefly.",
                    &prompt,
                    &CancellationToken::new(),
                )
                .await?;
            Ok(result
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| result.to_string()))
        })
    }
}

impl crate::AppleFmClient for AppleFmSidecar {
    fn available(&self) -> ServiceFuture<'_, bool> {
        Box::pin(async move { Ok(self.check().await.state == AppleFmState::Available) })
    }
}

/// Maps a gate request outcome to the conservative yes/no answer: guardrail
/// and context errors count as "no personal request" (ref: `appleGate`).
fn gate_outcome(result: Result<Value, AppleFmError>) -> Result<bool, AppleFmError> {
    match result {
        Ok(result) => Ok(result.get("is_personal_request").and_then(Value::as_bool) == Some(true)),
        Err(AppleFmError::Guardrail(_)) => Ok(false),
        Err(AppleFmError::Helper(message)) if message.to_lowercase().contains("context") => {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Maps a helper error string to the typed error (guardrail refusals get
/// their own variant).
fn classify_helper_error(error: &str) -> AppleFmError {
    if error.to_lowercase().contains("guardrail") {
        AppleFmError::Guardrail(error.chars().take(200).collect())
    } else {
        AppleFmError::Helper(error.chars().take(300).collect())
    }
}

/// Maps a speech failure reply to the typed error.
fn speech_error(reply: &Value) -> AppleFmError {
    AppleFmError::Speech {
        code: reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_owned(),
        detail: reply
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(200)
            .collect(),
    }
}

/// A 0o600 temporary WAV file that is always unlinked on drop.
struct TempWav {
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempWav {
    fn new(bytes: &[u8]) -> Result<Self, AppleFmError> {
        let dir = tempfile::tempdir().map_err(|e| AppleFmError::Io(e.to_string()))?;
        let path = dir.path().join("dictation.wav");
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|e| AppleFmError::Io(e.to_string()))?;
            use std::io::Write;
            file.write_all(bytes)
                .map_err(|e| AppleFmError::Io(e.to_string()))?;
        }
        Ok(Self { path, _dir: dir })
    }
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// App language (`ui.language`: de/en/auto) → locale ID for recognition
/// (ref: `appleSpeechLocale`).
pub fn apple_speech_locale(language: Option<&str>) -> String {
    let lang = language.unwrap_or("").to_lowercase();
    if lang.starts_with("de") {
        return "de-DE".to_owned();
    }
    if lang.starts_with("en") {
        return if lang == "en-gb" { "en-GB" } else { "en-US" }.to_owned();
    }
    if let Some(raw) = language
        && raw.len() == 5
        && raw.as_bytes()[2] == b'-'
        && raw[..2].chars().all(|c| c.is_ascii_lowercase())
        && raw[3..].chars().all(|c| c.is_ascii_alphabetic())
    {
        return raw.to_owned();
    }
    "en-US".to_owned()
}

/// Helper path check for callers that want to test existence without
/// spawning.
pub fn helper_exists(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests;
