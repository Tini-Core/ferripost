//! OAuth token endpoint transport (split from oauth.rs for file size).
//!
//! Production `ReqwestTokenExchange` enforces hybrid PQ TLS (`aws_lc_rs`),
//! HTTPS-only token URLs, `redirect::Policy::none()`, and zeroized secret
//! parameter values.

use std::time::Duration;

use ferripost_core::{AppError, ServiceFuture};
use zeroize::Zeroizing;

use super::TokenResponse;

/// Token endpoint transport — injectable for tests.
/// Secret values (refresh tokens, client secrets, PKCE verifiers) stay inside
/// [`Zeroizing<String>`] across the transport boundary.
pub trait TokenExchange: Send + Sync {
    /// POST form params to the token endpoint.
    fn exchange(
        &self,
        token_url: &str,
        params: &[(String, Zeroizing<String>)],
    ) -> ServiceFuture<'_, TokenResponse>;
}

/// Production token exchange over `reqwest` with hybrid PQ TLS, HTTPS-only
/// enforcement and `redirect::Policy::none()`.
pub struct ReqwestTokenExchange {
    client: reqwest::Client,
}

impl ReqwestTokenExchange {
    pub fn new() -> Result<Self, AppError> {
        ferripost_core::ensure_hybrid_tls_provider()?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| AppError::Unavailable)?;
        Ok(Self { client })
    }
}

impl TokenExchange for ReqwestTokenExchange {
    fn exchange(
        &self,
        token_url: &str,
        params: &[(String, Zeroizing<String>)],
    ) -> ServiceFuture<'_, TokenResponse> {
        if !token_url.starts_with("https://") {
            return Box::pin(std::future::ready(Err(AppError::PolicyDenied)));
        }
        let client = self.client.clone();
        let url = token_url.to_owned();
        // Encode directly into a zeroizing form body so secret values are
        // never copied into plain non-zeroizing `String`s.
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in params {
            serializer.append_pair(k, v.as_str());
        }
        let form_body = Zeroizing::new(serializer.finish());
        Box::pin(async move {
            let response = client
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_body.as_bytes().to_vec())
                .send()
                .await
                .map_err(|_| AppError::Unavailable)?;
            parse_token_response(&read_answer(response).await?)
        })
    }
}

/// Largest answer of a token endpoint that is read.
const MAX_ANSWER_BYTES: usize = 256 * 1024;

/// Reads the answer, which holds tokens, without keeping copies of it.
async fn read_answer(mut response: reqwest::Response) -> Result<Zeroizing<String>, AppError> {
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| AppError::Unavailable)? {
        if body.len() + chunk.len() > MAX_ANSWER_BYTES {
            return Err(AppError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    let text = std::str::from_utf8(&body).map_err(|_| AppError::Unavailable)?;
    Ok(Zeroizing::new(text.to_owned()))
}

/// Parse a token endpoint JSON response into a `TokenResponse`.
fn parse_token_response(body: &str) -> Result<TokenResponse, AppError> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| AppError::Unavailable)?;
    Ok(TokenResponse {
        access_token: json
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(|s| Zeroizing::new(s.to_owned())),
        refresh_token: json
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| Zeroizing::new(s.to_owned())),
        expires_in: json.get("expires_in").and_then(|v| v.as_u64()),
        id_token: json
            .get("id_token")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        scope: json
            .get("scope")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        error: json
            .get("error")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        error_description: json
            .get("error_description")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
    })
}
