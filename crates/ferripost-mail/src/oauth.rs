//! OAuth2 PKCE + loopback callback server.
//!
//! Hardening:
//! - Mandatory `expected_state` on [`LoopbackCallbackServer::bind`]: BOTH code
//!   and error callbacks MUST present the exact expected `state` (wrong-state
//!   callbacks get HTTP 400 and never abort or consume the login wait).
//! - Cancellation-safe singleflight refresh via a RAII `LeaderGuard`: dropping
//!   or aborting the leader future mid-refresh cleans up the inflight slot and
//!   unblocks all waiting followers immediately.
//! - Generation-checked `invalid_grant` revocation: a stale `invalid_grant`
//!   NEVER deletes a newly re-authorized refresh token stored via
//!   [`PkceOAuthClient::store_refresh_token`].
//! - Rotation write failures propagate as `Err(AppError::Unavailable)`.
//! - Refresh tokens and client secrets stay in [`Zeroizing<String>`] across
//!   the transport boundary; `Debug` is redacted.

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{Language, escape_html};
use std::collections::HashMap;
use std::fmt;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ferripost_core::{AppError, ServiceFuture};
use ferripost_db::vault::SecretVault;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

/// Both flows give up after 5 minutes without an OAuth callback.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Max bytes accepted on the loopback callback request line + headers.
const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
/// Per-connection read timeout on the loopback callback server.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Google lets the user leave out single permissions; without this one there
/// are no calendars.
const GOOGLE_CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar";

/// OAuth provider endpoints.
#[derive(Debug, Clone)]
pub struct OAuthEndpoints {
    pub auth_url: String,
    pub token_url: String,
    pub scope: String,
    /// Always lets the user choose the account, or a second one would end up
    /// in the login that the browser remembers.
    pub prompt: &'static str,
    /// Where the browser comes back to, without the port. The registration at
    /// the provider has to name it.
    pub redirect: &'static str,
}

impl OAuthEndpoints {
    pub fn google() -> Self {
        Self {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_url: "https://oauth2.googleapis.com/token".to_owned(),
            scope: "https://mail.google.com/ openid email".to_owned(),
            // Without "consent" a repeated login brings no refresh token.
            prompt: "consent select_account",
            redirect: "http://127.0.0.1",
        }
    }

    pub fn microsoft() -> Self {
        Self {
            auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".to_owned(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".to_owned(),
            scope: "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access".to_owned(),
            // Microsoft takes one value only and asks for consent when needed.
            prompt: "select_account",
            // Microsoft's form refuses 127.0.0.1, and promises to ignore the
            // port only for this name.
            redirect: "http://localhost",
        }
    }

    /// Calendars, contacts and the colleagues of a company. A sign-in of its
    /// own, so that nobody who only wants mail is asked for these.
    pub fn google_calendars() -> Self {
        Self {
            scope: format!(
                "{GOOGLE_CALENDAR_SCOPE} https://www.googleapis.com/auth/carddav \
                 https://www.googleapis.com/auth/directory.readonly openid email"
            ),
            ..Self::google()
        }
    }

    pub fn microsoft_calendars() -> Self {
        Self {
            scope: "https://graph.microsoft.com/Calendars.ReadWrite \
                    https://graph.microsoft.com/Contacts.Read \
                    https://graph.microsoft.com/People.Read \
                    offline_access openid email profile"
                .to_owned(),
            ..Self::microsoft()
        }
    }
}

/// PKCE pair: verifier (random, zeroized) + S256 challenge.
#[derive(Clone)]
pub struct PkcePair {
    pub verifier: Zeroizing<String>,
    pub challenge: String,
}

impl fmt::Debug for PkcePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkcePair")
            .field("verifier", &"<redacted>")
            .field("challenge", &self.challenge)
            .finish()
    }
}

/// Generate a PKCE S256 pair (RFC 7636).
pub fn pkce_pair() -> PkcePair {
    let mut bytes = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    PkcePair {
        verifier: Zeroizing::new(verifier),
        challenge,
    }
}

/// Generate a random `state` parameter.
pub fn random_state() -> String {
    let mut bytes = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Build the authorization code URL using `url::form_urlencoded`.
pub fn build_auth_url(
    endpoints: &OAuthEndpoints,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", &endpoints.scope)
        .append_pair("access_type", "offline")
        .append_pair("prompt", endpoints.prompt)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .finish();
    format!("{}?{}", endpoints.auth_url, query)
}

/// Classification of an OAuth error response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthErrorKind {
    ReauthRequired,
    InteractionRequired,
    Transient,
    Other,
}

/// Classify an OAuth `error` code from the token endpoint.
pub fn classify_oauth_error(error: &str) -> OAuthErrorKind {
    match error {
        "invalid_grant" => OAuthErrorKind::ReauthRequired,
        "interaction_required" | "consent_required" | "login_required" => {
            OAuthErrorKind::InteractionRequired
        }
        "temporarily_unavailable" | "server_error" => OAuthErrorKind::Transient,
        _ => OAuthErrorKind::Other,
    }
}

/// Parsed token endpoint response. `Debug` is redacted.
#[derive(Clone, Default)]
pub struct TokenResponse {
    pub access_token: Option<Zeroizing<String>>,
    pub refresh_token: Option<Zeroizing<String>>,
    pub expires_in: Option<u64>,
    pub id_token: Option<String>,
    /// What the user allowed, when the provider says so.
    pub scope: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in", &self.expires_in)
            .field("id_token", &self.id_token.as_ref().map(|_| "<redacted>"))
            .field("scope", &self.scope)
            .field("error", &self.error)
            .field("error_description", &self.error_description)
            .finish()
    }
}

impl TokenResponse {
    /// Whether the user left out the calendars at Google's sign-in.
    pub fn lacks_google_calendars(&self) -> bool {
        self.scope.as_deref().is_some_and(|scope| {
            !scope
                .split_whitespace()
                .any(|scope| scope == GOOGLE_CALENDAR_SCOPE)
        })
    }
}

/// The tenant that Microsoft puts all private accounts in.
const PRIVATE_MICROSOFT_TENANT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// The payload of an OIDC `id_token`, unverified.
fn id_token_payload(id_token: &str) -> Option<serde_json::Value> {
    let payload = id_token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice(&decoded).ok()
}

/// Whether this is a private account at Microsoft (Outlook.com, Hotmail, Live)
/// and none of a company. Unverified like the address below: it only chooses
/// between two servers of Microsoft.
pub fn is_private_microsoft_hint(id_token: &str) -> bool {
    id_token_payload(id_token).is_some_and(|json| json["tid"] == PRIVATE_MICROSOFT_TENANT)
}

/// Extract the email address from an OIDC `id_token` JWT payload.
///
/// UNVERIFIED HINT ONLY: the signature, issuer, audience and nonce are NOT
/// checked here. Never use for authentication/authorization decisions.
pub fn email_from_id_token_unverified_hint(id_token: &str) -> Option<String> {
    let json = id_token_payload(id_token)?;
    // Microsoft leaves out "email" for accounts without a mail address on file.
    let email = ["email", "preferred_username"]
        .iter()
        .find_map(|claim| json.get(claim)?.as_str())?;
    if email.contains('@') {
        Some(email.to_lowercase())
    } else {
        None
    }
}

/// The result of a loopback auth code capture.
#[derive(Debug, Clone)]
pub struct AuthCodeResponse {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub params: HashMap<String, String>,
}

/// The page the browser shows after a failed sign-in, in both languages
/// because the server does not know which one the app uses.
fn failure_page(status: &str, detail: Option<&str>) -> String {
    let failed = |lang| t(lang, StringKey::OauthPageFailed);
    let body = format!(
        "<html><body style=\"font-family:sans-serif;padding:2rem\"><h3>{}</h3><h3>{}</h3>{}</body></html>",
        failed(Language::En),
        failed(Language::De),
        escape_html(detail.unwrap_or_default())
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Loopback HTTP server for the OAuth redirect. Dropping the wait closes it.
///
/// `expected_state` is MANDATORY (never `Option`): every callback — both
/// authorization codes and error responses — MUST carry the exact matching
/// `state` parameter or be rejected with HTTP 400 without ending the wait.
pub struct LoopbackCallbackServer {
    listener: TcpListener,
    expected_state: String,
}

impl LoopbackCallbackServer {
    /// Bind an ephemeral loopback port with a mandatory non-empty `expected_state`.
    /// `redirect` is [`OAuthEndpoints::redirect`]; the address comes back with
    /// the port in it.
    pub async fn bind(
        redirect: &str,
        callback_path: &str,
        expected_state: String,
    ) -> Result<(Self, String), AppError> {
        if expected_state.trim().is_empty() {
            return Err(AppError::InvalidInput);
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| AppError::Unavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| AppError::Unavailable)?
            .port();
        let redirect_uri = format!("{redirect}:{port}{callback_path}");
        Ok((
            Self {
                listener,
                expected_state,
            },
            redirect_uri,
        ))
    }

    /// Wait for the OAuth callback. Callbacks with wrong/missing `state` (on
    /// BOTH code and error callbacks) receive HTTP 400 and the wait continues.
    pub async fn wait_for_code(self, callback_path: &str) -> Result<AuthCodeResponse, AppError> {
        let accept = async {
            loop {
                let (mut stream, _) = self
                    .listener
                    .accept()
                    .await
                    .map_err(|_| AppError::Unavailable)?;
                let answer = handle_callback(&mut stream, callback_path, &self.expected_state);
                if let Ok(Some(response)) =
                    tokio::time::timeout(CALLBACK_READ_TIMEOUT, answer).await
                {
                    return Ok(response);
                }
            }
        };
        match tokio::time::timeout(LOGIN_TIMEOUT, accept).await {
            Ok(result) => result,
            Err(_) => Err(AppError::Unavailable),
        }
    }
}

/// Read a complete HTTP request (handling fragmented TCP packets) up to
/// the header terminator or the size bound.
async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Result<Vec<u8>, AppError> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| AppError::Unavailable)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_CALLBACK_REQUEST_BYTES {
            return Err(AppError::InvalidInput);
        }
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    Ok(buf)
}

/// Handle one HTTP request on the loopback server. Returns `Some` only when
/// the path matches AND `state == expected_state`.
async fn handle_callback(
    stream: &mut tokio::net::TcpStream,
    callback_path: &str,
    expected_state: &str,
) -> Option<AuthCodeResponse> {
    let buf = read_http_request(stream).await.ok()?;
    if buf.is_empty() {
        return None;
    }
    let request = String::from_utf8_lossy(&buf);
    let request_line = request.lines().next()?;
    let mut parts = request_line.split_whitespace();
    let _method = parts.next()?;
    let raw_target = parts.next()?;

    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_target, ""),
    };

    if path == "/" && query.is_empty() {
        let body = "<html><body style=\"font-family:sans-serif;padding:2rem\"><h3>Angemeldet.</h3>Du kannst dieses Fenster schlie&szlig;en und zu Ferripost zur&uuml;ckkehren.</body></html>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes()).await;
        return None;
    }

    if path != callback_path {
        let response = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(response.as_bytes()).await;
        return None;
    }

    let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();

    let code = params.get("code").cloned();
    let state = params.get("state").cloned();
    let error = params.get("error").cloned();

    // Mandatory state validation on ALL callbacks (both code and error):
    // mismatched/missing state returns HTTP 400 and never consumes/aborts wait.
    if state.as_deref() != Some(expected_state) {
        let response = failure_page("400 Bad Request", None);
        let _ = stream.write_all(response.as_bytes()).await;
        return None;
    }

    let response = if code.is_some() {
        "HTTP/1.1 302 Found\r\nLocation: /\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_owned()
    } else {
        failure_page("200 OK", error.as_deref())
    };
    let _ = stream.write_all(response.as_bytes()).await;

    Some(AuthCodeResponse {
        code,
        state,
        error,
        params,
    })
}

/// Token endpoint transport — injectable for tests.
#[path = "oauth_transport.rs"]
mod transport;
pub use transport::*;

#[derive(Debug, Clone, Copy)]
enum BroadcastErrorKind {
    InvalidInput,
    Unavailable,
    PolicyDenied,
    Cancelled,
}

impl From<BroadcastErrorKind> for AppError {
    fn from(kind: BroadcastErrorKind) -> Self {
        match kind {
            BroadcastErrorKind::InvalidInput => AppError::InvalidInput,
            BroadcastErrorKind::Unavailable => AppError::Unavailable,
            BroadcastErrorKind::PolicyDenied => AppError::PolicyDenied,
            BroadcastErrorKind::Cancelled => AppError::Cancelled,
        }
    }
}

impl From<&AppError> for BroadcastErrorKind {
    fn from(error: &AppError) -> Self {
        match error {
            AppError::InvalidInput => Self::InvalidInput,
            AppError::PolicyDenied => Self::PolicyDenied,
            AppError::Cancelled => Self::Cancelled,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Clone)]
enum RefreshBroadcast {
    Success(Arc<Zeroizing<String>>),
    Failure(BroadcastErrorKind),
}

/// Cache, generation and leader are one atomic account transition. The lock
/// covers vault mutations, never the network exchange.
#[derive(Default)]
struct Session {
    generation: u64,
    cached: Option<(Zeroizing<String>, u64)>,
    leader: Option<tokio::sync::watch::Sender<Option<RefreshBroadcast>>>,
}

impl Session {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached = None;
        self.broadcast(RefreshBroadcast::Failure(BroadcastErrorKind::Cancelled));
    }

    fn broadcast(&mut self, result: RefreshBroadcast) {
        if let Some(tx) = self.leader.take() {
            let _ = tx.send(Some(result));
        }
    }
}

type Sessions = Arc<Mutex<HashMap<String, Session>>>;

/// Created synchronously when the slot is claimed, including for futures
/// that are discarded without ever being polled.
struct LeaderGuard {
    sessions: Sessions,
    key: String,
    generation: u64,
    finished: bool,
}

impl LeaderGuard {
    fn finish(&mut self, result: &Result<Zeroizing<String>, AppError>) {
        self.finished = true;
        if let Ok(mut sessions) = self.sessions.lock()
            && let Some(session) = sessions.get_mut(&self.key)
            && session.generation == self.generation
        {
            session.broadcast(match result {
                Ok(token) => RefreshBroadcast::Success(Arc::new(token.clone())),
                Err(e) => RefreshBroadcast::Failure(e.into()),
            });
        }
    }
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(&Err(AppError::Cancelled));
        }
    }
}

/// OAuth2 PKCE client with cancellation-safe singleflight refresh + vault persistence.
pub struct PkceOAuthClient {
    endpoints: OAuthEndpoints,
    client_id: String,
    client_secret: Zeroizing<String>,
    vault: Arc<dyn SecretVault>,
    sessions: Sessions,
}

impl fmt::Debug for PkceOAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceOAuthClient")
            .field("endpoints", &self.endpoints)
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl PkceOAuthClient {
    pub fn new(
        endpoints: OAuthEndpoints,
        client_id: String,
        client_secret: String,
        vault: Arc<dyn SecretVault>,
    ) -> Self {
        Self {
            endpoints,
            client_id,
            client_secret: Zeroizing::new(client_secret),
            vault,
            sessions: Arc::default(),
        }
    }

    /// Vault label of the refresh token.
    pub fn refresh_key(email: &str) -> String {
        // Native accounts share the desktop vault namespace. Email-based
        // callers retain the original label, including across upgrades.
        if let Some(id) = email
            .strip_prefix("account:")
            .and_then(|id| id.parse::<u64>().ok())
        {
            return format!("account:{id}:oauth_refresh");
        }
        format!("oauth:refresh:{}", email.to_lowercase())
    }

    /// For synchronous transport factories after an async refresh.
    pub fn cached_access_token(&self, account: &str) -> Option<Zeroizing<String>> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        let sessions = self.sessions.lock().ok()?;
        let (token, expires) = sessions.get(&account.to_lowercase())?.cached.as_ref()?;
        (*expires > now).then(|| token.clone())
    }

    pub fn forget(&self, email: &str) -> Result<(), AppError> {
        let key = email.to_lowercase();
        let mut sessions = self.sessions.lock().map_err(|_| AppError::Unavailable)?;
        sessions.entry(key.clone()).or_default().invalidate();
        self.vault
            .remove(&Self::refresh_key(&key))
            .map_err(|_| AppError::Unavailable)
    }

    pub fn store_refresh_token(&self, email: &str, token: &str) -> Result<(), AppError> {
        let key = email.to_lowercase();
        let mut sessions = self.sessions.lock().map_err(|_| AppError::Unavailable)?;
        self.vault
            .put(
                &Self::refresh_key(&key),
                Zeroizing::new(token.as_bytes().to_vec()),
            )
            .map_err(|_| AppError::Unavailable)?;
        sessions.entry(key).or_default().invalidate();
        Ok(())
    }

    /// The leader owns its slot until completion or cancellation.
    pub fn access_token(
        &self,
        email: &str,
        exchange: Arc<dyn TokenExchange>,
    ) -> ServiceFuture<'static, Zeroizing<String>> {
        let key = email.to_lowercase();

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let Ok(mut sessions) = self.sessions.lock() else {
            return Box::pin(std::future::ready(Err(AppError::Unavailable)));
        };
        let session = sessions.entry(key.clone()).or_default();
        if let Some((token, expires_at)) = &session.cached
            && expires_at.saturating_sub(60) > now_secs
        {
            return Box::pin(std::future::ready(Ok(token.clone())));
        }
        if let Some(tx) = &session.leader {
            let result_rx = tx.subscribe();
            return Box::pin(async move {
                let mut rx = result_rx;
                loop {
                    let current = rx.borrow().clone();
                    if let Some(broadcast) = current {
                        return match broadcast {
                            RefreshBroadcast::Success(arc_token) => Ok((*arc_token).clone()),
                            RefreshBroadcast::Failure(kind) => Err(kind.into()),
                        };
                    }
                    if rx.changed().await.is_err() {
                        return Err(AppError::Unavailable);
                    }
                }
            });
        }

        let endpoints = self.endpoints.clone();
        let client_id = self.client_id.clone();
        let client_secret = self.client_secret.clone();
        let vault = self.vault.clone();
        let generation = session.generation;
        session.leader = Some(tokio::sync::watch::channel(None).0);
        let mut guard = LeaderGuard {
            sessions: self.sessions.clone(),
            key: key.clone(),
            generation,
            finished: false,
        };
        let key_owned = key;
        let shared = self.sessions.clone();

        Box::pin(async move {
            let result = async {
                let refresh = {
                    let sessions = shared.lock().map_err(|_| AppError::Unavailable)?;
                    if sessions
                        .get(&key_owned)
                        .is_none_or(|s| s.generation != generation)
                    {
                        return Err(AppError::Cancelled);
                    }
                    vault
                        .get(&Self::refresh_key(&key_owned))
                        .map_err(|_| AppError::Unavailable)?
                        .ok_or(AppError::PolicyDenied)?
                };
                let refresh_str = Zeroizing::new(
                    std::str::from_utf8(&refresh)
                        .map_err(|_| AppError::Unavailable)?
                        .to_owned(),
                );

                let mut params: Vec<(String, Zeroizing<String>)> = vec![
                    ("client_id".to_owned(), Zeroizing::new(client_id.clone())),
                    ("refresh_token".to_owned(), refresh_str),
                    (
                        "grant_type".to_owned(),
                        Zeroizing::new("refresh_token".to_owned()),
                    ),
                ];
                if !client_secret.is_empty() {
                    params.push(("client_secret".to_owned(), client_secret.clone()));
                }

                let response = exchange.exchange(&endpoints.token_url, &params).await?;

                let mut sessions = shared.lock().map_err(|_| AppError::Unavailable)?;
                let session = sessions
                    .get_mut(&key_owned)
                    .filter(|s| s.generation == generation)
                    .ok_or(AppError::Cancelled)?;
                if let Some(error) = &response.error {
                    return Err(match classify_oauth_error(error) {
                        OAuthErrorKind::ReauthRequired => {
                            vault
                                .remove(&Self::refresh_key(&key_owned))
                                .map_err(|_| AppError::Unavailable)?;
                            AppError::PolicyDenied
                        }
                        OAuthErrorKind::InteractionRequired => AppError::PolicyDenied,
                        _ => AppError::Unavailable,
                    });
                }
                let access = response.access_token.ok_or(AppError::Unavailable)?;
                if let Some(rotated) = response.refresh_token {
                    vault
                        .put(
                            &Self::refresh_key(&key_owned),
                            Zeroizing::new(rotated.as_bytes().to_vec()),
                        )
                        .map_err(|_| AppError::Unavailable)?;
                }
                let expiry = now_secs.saturating_add(response.expires_in.unwrap_or(3600));
                session.cached = Some((access.clone(), expiry));
                Ok(access)
            }
            .await;

            guard.finish(&result);
            result
        })
    }

    /// Exchange an authorization code for tokens (interactive login leg 2).
    pub fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        exchange: Arc<dyn TokenExchange>,
    ) -> ServiceFuture<'static, TokenResponse> {
        let endpoints = self.endpoints.clone();
        let client_id = self.client_id.clone();
        let client_secret = self.client_secret.clone();
        let code = Zeroizing::new(code.to_owned());
        let verifier = Zeroizing::new(verifier.to_owned());
        let redirect_uri = Zeroizing::new(redirect_uri.to_owned());
        Box::pin(async move {
            let mut params = vec![
                ("client_id".to_owned(), Zeroizing::new(client_id)),
                ("code".to_owned(), code),
                ("code_verifier".to_owned(), verifier),
                (
                    "grant_type".to_owned(),
                    Zeroizing::new("authorization_code".to_owned()),
                ),
                ("redirect_uri".to_owned(), redirect_uri),
            ];
            if !client_secret.is_empty() {
                params.push(("client_secret".to_owned(), client_secret));
            }
            exchange.exchange(&endpoints.token_url, &params).await
        })
    }

    pub fn redirect(&self) -> &'static str {
        self.endpoints.redirect
    }

    /// The authorization URL for the interactive login (leg 1).
    pub fn auth_url(&self, redirect_uri: &str, challenge: &str, state: &str) -> String {
        build_auth_url(
            &self.endpoints,
            &self.client_id,
            redirect_uri,
            challenge,
            state,
        )
    }
}

#[cfg(test)]
#[path = "oauth_tests.rs"]
mod tests;
