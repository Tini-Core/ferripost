//! Hardened WebDAV HTTP client on `reqwest`.
//!
//! Security properties:
//! - `redirect::Policy::none()` — redirects are followed manually (max 5 hops)
//! - Credentials are bound to one configured [`ApprovedOrigin`]; they are
//!   attached only when the current hop resolves to exactly that origin
//! - `Authorization` / `Cookie` / `Proxy-Authorization` caller headers are
//!   stripped on EVERY redirect hop (never recopied across origins)
//! - Private request bodies (`PUT`/`POST`/`REPORT`/`PROPFIND` with a body)
//!   are never replayed to a foreign origin
//! - HTTPS→HTTP downgrade rejected on every hop
//! - The `Authorization` value (Basic or Bearer) is held in `Zeroizing<String>` and attached as a
//!   `HeaderValue` marked `set_sensitive(true)`; `Debug` redacts credentials
//! - 401 from a foreign origin → [`DavError::CrossOriginAuth`]
//! - HTTPS-only for all non-loopback hosts
//! - 30 s timeout, streaming 32 MiB response size cap

use std::fmt;
use std::time::Duration;

use base64::Engine;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, LOCATION};
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

use super::url::{ApprovedOrigin, assert_secure_url, same_origin};
use super::xml::{self, Multistatus, XmlError};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_BYTES: usize = 32 * 1024 * 1024;
pub const DEFAULT_MAX_REDIRECTS: u32 = 5;

/// Headers that must never be recopied across a redirect hop.
const SENSITIVE_HEADERS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

/// Methods whose bodies are private and must not be replayed cross-origin.
const BODY_METHODS: [&str; 5] = ["PUT", "POST", "REPORT", "PROPFIND", "PATCH"];

#[derive(Debug, Error)]
pub enum DavError {
    #[error("sign-in failed (401): check the username and password")]
    Auth,
    #[error("the server redirects to {0} — enter this address explicitly")]
    CrossOriginAuth(String),
    #[error("HTTP {status}{dav_error}")]
    Http {
        status: u16,
        dav_error: String,
        retry_after_ms: Option<u64>,
    },
    #[error("network error: {0}")]
    Transport(String),
    #[error("timed out")]
    Timeout,
    #[error("response too large")]
    ResponseTooLarge,
    #[error("too many redirects")]
    TooManyRedirects,
    #[error("redirect without a target")]
    RedirectNoTarget,
    #[error("refused a redirect to another host ({0})")]
    CrossOriginRefused(String),
    #[error("refused a redirect from https to http")]
    DowngradeRefused,
    /// A private request body is never sent on to another origin.
    #[error("the server redirects to {0} — enter this address explicitly")]
    MovedElsewhere(Url),
    #[error("no such service found on this server")]
    NoService,
    #[error("invalid XML: {0}")]
    InvalidXml(String),
    #[error("unexpected status {0} (207 expected)")]
    UnexpectedStatus(u16),
    /// The calendar service cannot store this, however often it is sent.
    #[error("the calendar service does not support {0}")]
    Unsupported(&'static str),
    #[error("the answer of the calendar service cannot be read")]
    InvalidAnswer,
    /// Some steps of a change were made before one failed. What is left can
    /// be sent again on top of `etag`.
    #[error("only a part of the change was made: {source}")]
    PartlyDone {
        etag: Option<String>,
        source: Box<DavError>,
    },
    #[error(transparent)]
    Url(#[from] super::url::UrlError),
}

impl DavError {
    /// The request did not get through, the sign-in was refused or the server
    /// asked for a break: the next request would fail as well.
    pub fn stops_sync(&self) -> bool {
        matches!(
            self,
            Self::Auth
                | Self::CrossOriginAuth(_)
                | Self::Transport(_)
                | Self::Timeout
                | Self::Http { status: 429, .. }
        )
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    fn http(status: u16, dav_error: Option<String>, retry_after_ms: Option<u64>) -> Self {
        let dav_error = match dav_error {
            Some(e) => format!(" ({e})"),
            None => String::new(),
        };
        Self::Http {
            status,
            dav_error,
            retry_after_ms,
        }
    }
}

impl From<XmlError> for DavError {
    fn from(e: XmlError) -> Self {
        Self::InvalidXml(e.to_string())
    }
}

/// Credentials for a calendar account, bound to one [`ApprovedOrigin`]. The
/// secret and the header value made from it are zeroized on drop and redacted
/// in `Debug`.
#[derive(Clone)]
pub enum DavCredentials {
    Password {
        username: String,
        password: Zeroizing<String>,
    },
    /// An OAuth access token.
    Token(Zeroizing<String>),
}

impl fmt::Debug for DavCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password { username, .. } => f
                .debug_struct("DavCredentials")
                .field("username", username)
                .field("password", &"<redacted>")
                .finish(),
            Self::Token(_) => f.write_str("DavCredentials(<redacted>)"),
        }
    }
}

impl DavCredentials {
    pub fn new(username: String, password: String) -> Self {
        Self::Password {
            username,
            password: Zeroizing::new(password),
        }
    }

    /// The `Authorization` header value, zeroized on drop.
    fn auth_header(&self) -> Zeroizing<String> {
        Zeroizing::new(match self {
            Self::Password { username, password } => {
                let pair = Zeroizing::new(format!("{username}:{}", password.as_str()));
                let encoded = base64::engine::general_purpose::STANDARD.encode(pair.as_bytes());
                format!("Basic {encoded}")
            }
            Self::Token(token) => format!("Bearer {}", token.as_str()),
        })
    }
}

#[derive(Clone)]
pub struct DavClientOptions {
    pub credentials: DavCredentials,
    /// The one origin credentials may be sent to.
    pub approved_origin: ApprovedOrigin,
    pub timeout: Duration,
    pub max_response_bytes: usize,
    pub max_redirects: u32,
    /// Follow redirects to another origin (HTTPS only) WITHOUT credentials.
    /// Only sensible during discovery.
    pub follow_cross_origin: bool,
    pub user_agent: String,
}

impl fmt::Debug for DavClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DavClientOptions")
            .field("credentials", &self.credentials)
            .field("approved_origin", &self.approved_origin)
            .field("timeout", &self.timeout)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("max_redirects", &self.max_redirects)
            .field("follow_cross_origin", &self.follow_cross_origin)
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

impl DavClientOptions {
    /// Create options bound to the origin of `base_url`.
    pub fn new(username: String, password: String, base_url: &str) -> Result<Self, DavError> {
        Self::signed_in(DavCredentials::new(username, password), base_url)
    }

    /// Options that send `credentials` to the origin of `base_url` only.
    pub fn signed_in(credentials: DavCredentials, base_url: &str) -> Result<Self, DavError> {
        let base = Url::parse(base_url).map_err(|_| DavError::Transport("invalid URL".into()))?;
        let approved_origin =
            ApprovedOrigin::of(&base).ok_or_else(|| DavError::Transport("invalid URL".into()))?;
        Ok(Self {
            credentials,
            approved_origin,
            timeout: DEFAULT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_BYTES,
            max_redirects: DEFAULT_MAX_REDIRECTS,
            follow_cross_origin: false,
            user_agent: "Ferripost".to_owned(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct DavResponseRaw {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    /// Final URL after redirects.
    pub url: String,
}

impl DavResponseRaw {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

#[derive(Debug, Clone, Default)]
pub struct DavRequestInit {
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub depth: Option<&'static str>,
}

/// Lean WebDAV client. Reusable for CalDAV and CardDAV.
pub struct DavHttpClient {
    inner: reqwest::Client,
    opts: DavClientOptions,
    auth_header: Zeroizing<String>,
}

impl fmt::Debug for DavHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DavHttpClient")
            .field("opts", &self.opts)
            .field("auth_header", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl DavHttpClient {
    pub fn new(opts: DavClientOptions) -> Result<Self, DavError> {
        ferripost_core::ensure_hybrid_tls_provider()
            .map_err(|_| DavError::Transport("hybrid PQ TLS provider unavailable".to_owned()))?;
        let inner = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(opts.timeout)
            .build()
            .map_err(|e| DavError::Transport(e.to_string()))?;
        let auth_header = opts.credentials.auth_header();
        Ok(Self {
            inner,
            opts,
            auth_header,
        })
    }

    /// The approved origin this client sends credentials to.
    pub fn approved_origin(&self) -> &ApprovedOrigin {
        &self.opts.approved_origin
    }

    /// Raw request with manual redirect handling. Does not error on HTTP
    /// error status.
    pub async fn raw(
        &self,
        method: &str,
        url: &str,
        init: &DavRequestInit,
    ) -> Result<DavResponseRaw, DavError> {
        let mut current = Url::parse(url).map_err(|_| DavError::Transport("invalid URL".into()))?;
        let mut cur_method = method.to_owned();
        let mut body = init.body.clone();
        let method_has_body = BODY_METHODS.contains(&cur_method.to_ascii_uppercase().as_str());

        for hop in 0..=self.opts.max_redirects {
            assert_secure_url(&current)?;
            let mut headers = HeaderMap::new();
            headers.insert(
                reqwest::header::USER_AGENT,
                HeaderValue::from_str(&self.opts.user_agent)
                    .unwrap_or_else(|_| HeaderValue::from_static("Ferripost")),
            );
            headers.insert(reqwest::header::ACCEPT, HeaderValue::from_static("*/*"));
            for (k, v) in &init.headers {
                // Strip sensitive caller headers on every hop after the first;
                // on the first hop they are only kept for the approved origin.
                let lower = k.to_ascii_lowercase();
                if SENSITIVE_HEADERS.contains(&lower.as_str())
                    && (hop > 0 || !self.opts.approved_origin.matches(&current))
                {
                    continue;
                }
                if let (Ok(name), Ok(value)) = (
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    headers.insert(name, value);
                }
            }
            // Credentials only to the one approved origin.
            if self.opts.approved_origin.matches(&current)
                && let Ok(mut v) = HeaderValue::from_str(&self.auth_header)
            {
                v.set_sensitive(true);
                headers.insert(AUTHORIZATION, v);
            }
            if let Some(depth) = init.depth {
                headers.insert("depth", HeaderValue::from_static(depth));
            }

            let method_parsed = reqwest::Method::from_bytes(cur_method.as_bytes())
                .map_err(|_| DavError::Transport("invalid method".into()))?;
            let mut req = self.inner.request(method_parsed, current.clone());
            req = req.headers(headers);
            if let Some(b) = body.take() {
                req = req.body(b);
            }
            let response = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    return Err(if e.is_timeout() {
                        DavError::Timeout
                    } else {
                        DavError::Transport(e.to_string())
                    });
                }
            };

            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let Some(location) = location else {
                    return Err(DavError::RedirectNoTarget);
                };
                let next = current
                    .join(&location)
                    .map_err(|_| DavError::Transport("invalid redirect target".into()))?;
                assert_secure_url(&next)?;
                let cross_origin = !same_origin(&next, &current);
                if cross_origin {
                    // A private body is never replayed to a foreign origin.
                    if method_has_body && init.body.is_some() {
                        return Err(DavError::MovedElsewhere(next));
                    }
                    if !self.opts.follow_cross_origin {
                        let host = next.host_str().unwrap_or("?").to_owned();
                        return Err(DavError::CrossOriginRefused(host));
                    }
                    if next.scheme() != "https" {
                        return Err(DavError::DowngradeRefused);
                    }
                }
                if current.scheme() == "https" && next.scheme() != "https" {
                    return Err(DavError::DowngradeRefused);
                }
                if status == 303 {
                    cur_method = "GET".to_owned();
                    body = None;
                } else if cross_origin {
                    // Same-origin redirects may keep the body; cross-origin
                    // ones never replay it (checked above for body methods).
                    body = None;
                } else {
                    body = init.body.clone();
                }
                current = next;
                continue;
            }

            // Stream the body with a hard size cap.
            let declared = response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<usize>().ok());
            if declared.is_some_and(|n| n > self.opts.max_response_bytes) {
                return Err(DavError::ResponseTooLarge);
            }
            let headers = response.headers().clone();
            let mut bytes = Vec::new();
            let mut stream = response.bytes_stream();
            use futures_util::StreamExt;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| DavError::Transport(e.to_string()))?;
                bytes.extend_from_slice(&chunk);
                if bytes.len() > self.opts.max_response_bytes {
                    return Err(DavError::ResponseTooLarge);
                }
            }
            let final_url = current.to_string();
            return Ok(DavResponseRaw {
                status,
                headers,
                body: bytes,
                url: final_url,
            });
        }
        Err(DavError::TooManyRedirects)
    }

    /// Request with error mapping: 401 → Auth/CrossOriginAuth, ≥ 400 → Http.
    pub async fn request(
        &self,
        method: &str,
        url: &str,
        init: &DavRequestInit,
    ) -> Result<DavResponseRaw, DavError> {
        let res = self.raw(method, url, init).await?;
        if res.status == 401 {
            let final_url = Url::parse(&res.url).ok();
            let cross = final_url.is_some_and(|f| !self.opts.approved_origin.matches(&f));
            if cross {
                return Err(DavError::CrossOriginAuth(res.url.clone()));
            }
            return Err(DavError::Auth);
        }
        if res.status >= 400 {
            return Err(http_error(&res));
        }
        Ok(res)
    }

    /// PROPFIND → Multistatus (207).
    pub async fn propfind(
        &self,
        url: &str,
        body: &str,
        depth: &'static str,
    ) -> Result<Multistatus, DavError> {
        let init = DavRequestInit {
            headers: vec![(
                CONTENT_TYPE.as_str().to_owned(),
                "application/xml; charset=utf-8".to_owned(),
            )],
            body: Some(body.as_bytes().to_vec()),
            depth: Some(depth),
        };
        let res = self.request("PROPFIND", url, &init).await?;
        parse_multistatus_response(&res, url)
    }

    /// REPORT → Multistatus.
    pub async fn report(
        &self,
        url: &str,
        body: &str,
        depth: &'static str,
    ) -> Result<Multistatus, DavError> {
        let init = DavRequestInit {
            headers: vec![(
                CONTENT_TYPE.as_str().to_owned(),
                "application/xml; charset=utf-8".to_owned(),
            )],
            body: Some(body.as_bytes().to_vec()),
            depth: Some(depth),
        };
        let res = self.request("REPORT", url, &init).await?;
        parse_multistatus_response(&res, url)
    }

    /// OPTIONS → values of the DAV header as a token list.
    pub async fn options_request(&self, url: &str) -> Result<(Vec<String>, Vec<String>), DavError> {
        let res = self
            .request("OPTIONS", url, &DavRequestInit::default())
            .await?;
        let split = |v: Option<&str>| -> Vec<String> {
            v.unwrap_or("")
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        };
        Ok((split(res.header("dav")), split(res.header("allow"))))
    }

    /// PUT of a resource. Returns (status, etag).
    pub async fn put(
        &self,
        url: &str,
        body: &str,
        content_type: &str,
        if_match: Option<&str>,
        if_none_match: bool,
    ) -> Result<(u16, Option<String>), DavError> {
        let mut headers = vec![(CONTENT_TYPE.as_str().to_owned(), content_type.to_owned())];
        if let Some(etag) = if_match {
            headers.push(("if-match".to_owned(), etag.to_owned()));
        }
        if if_none_match {
            headers.push(("if-none-match".to_owned(), "*".to_owned()));
        }
        let init = DavRequestInit {
            headers,
            body: Some(body.as_bytes().to_vec()),
            depth: None,
        };
        let res = self.request("PUT", url, &init).await?;
        let etag = res.header("etag").map(str::to_owned);
        Ok((res.status, etag))
    }

    pub async fn delete(&self, url: &str, if_match: Option<&str>) -> Result<u16, DavError> {
        let headers = if_match
            .map(|e| vec![("if-match".to_owned(), e.to_owned())])
            .unwrap_or_default();
        let init = DavRequestInit {
            headers,
            body: None,
            depth: None,
        };
        let res = self.request("DELETE", url, &init).await?;
        Ok(res.status)
    }

    pub async fn get(&self, url: &str) -> Result<(String, Option<String>, u16), DavError> {
        let res = self.request("GET", url, &DavRequestInit::default()).await?;
        let etag = res.header("etag").map(str::to_owned);
        Ok((res.text(), etag, res.status))
    }
}

fn http_error(res: &DavResponseRaw) -> DavError {
    let mut dav_error: Option<String> = None;
    let content_type = res.header("content-type").unwrap_or("");
    if content_type.to_ascii_lowercase().contains("xml") && !res.body.is_empty() {
        let text = res.text();
        if let Ok(root) = xml::parse_xml(&text)
            && root.name == "error"
        {
            dav_error = root.children.first().map(|c| c.name.clone());
        }
    } else if content_type.contains("json") {
        dav_error = json_error_code(&res.body);
    }
    let retry_after = res.header("retry-after").and_then(parse_retry_after);
    DavError::http(res.status, dav_error, retry_after)
}

/// The code in the error answer of a Google or Microsoft service. Its message
/// can quote what the user wrote, so it is left out.
fn json_error_code(body: &[u8]) -> Option<String> {
    let answer: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = answer.get("error")?;
    let code = error
        .get("status")
        .or_else(|| error.get("code"))?
        .as_str()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    (code.len() <= 100 && code.chars().all(plain)).then(|| code.to_owned())
}

fn parse_retry_after(value: &str) -> Option<u64> {
    if let Ok(secs) = value.parse::<u64>() {
        return Some(secs.min(3600) * 1000);
    }
    None
}

fn parse_multistatus_response(
    res: &DavResponseRaw,
    request_url: &str,
) -> Result<Multistatus, DavError> {
    if res.status != 207 {
        return Err(DavError::UnexpectedStatus(res.status));
    }
    let text = res.text();
    let root = xml::parse_xml(&text)?;
    let base = if res.url.is_empty() {
        request_url
    } else {
        &res.url
    };
    Ok(xml::parse_multistatus(&root, base)?)
}
