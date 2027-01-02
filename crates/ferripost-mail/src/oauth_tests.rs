use super::*;
use ferripost_db::vault::{MemoryVault, Secret, VaultError};
use std::sync::atomic::Ordering;

#[test]
fn pkce_pair_is_s256() {
    let pair = pkce_pair();
    assert_eq!(pair.verifier.len(), 43);
    assert_eq!(pair.challenge.len(), 43);
    let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(pair.verifier.as_bytes()));
    assert_eq!(pair.challenge, expected);
}

#[test]
fn pkce_pair_debug_is_redacted() {
    let pair = pkce_pair();
    let debug = format!("{pair:?}");
    assert!(!debug.contains(pair.verifier.as_str()));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn auth_url_contains_all_params() {
    let endpoints = OAuthEndpoints::google();
    let url = build_auth_url(
        &endpoints,
        "client123",
        "http://127.0.0.1:8080/callback",
        "challenge123",
        "state456",
    );
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert!(url.contains("client_id=client123"));
    assert!(url.contains("response_type=code"));
    assert!(url.contains("code_challenge=challenge123"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state=state456"));
    assert!(url.contains("access_type=offline"));
}

#[test]
fn every_login_lets_the_user_choose_the_account() {
    for (endpoints, prompt) in [
        (OAuthEndpoints::google(), "prompt=consent+select_account&"),
        (OAuthEndpoints::microsoft(), "prompt=select_account&"),
    ] {
        let url = build_auth_url(&endpoints, "id", "http://127.0.0.1:1/", "c", "s");
        assert!(url.contains(prompt), "{url}");
    }
}

#[test]
fn auth_url_uses_standard_form_encoding() {
    let endpoints = OAuthEndpoints::google();
    let url = build_auth_url(
        &endpoints,
        "client id&co",
        "http://127.0.0.1:8080/cb",
        "chal",
        "st=te",
    );
    assert!(url.contains("client+id%26co") || url.contains("client%20id%26co"));
    assert!(url.contains("st%3Dte"));
}

#[test]
fn classify_errors() {
    assert_eq!(
        classify_oauth_error("invalid_grant"),
        OAuthErrorKind::ReauthRequired
    );
    assert_eq!(
        classify_oauth_error("interaction_required"),
        OAuthErrorKind::InteractionRequired
    );
    assert_eq!(
        classify_oauth_error("server_error"),
        OAuthErrorKind::Transient
    );
    assert_eq!(
        classify_oauth_error("something_else"),
        OAuthErrorKind::Other
    );
}

#[test]
fn email_from_jwt_is_unverified_hint() {
    let payload = URL_SAFE_NO_PAD.encode(b"{\"email\":\"User@Example.COM\"}");
    let jwt = format!("h.{payload}.s");
    assert_eq!(
        email_from_id_token_unverified_hint(&jwt).as_deref(),
        Some("user@example.com")
    );
    assert!(email_from_id_token_unverified_hint("not-a-jwt").is_none());
    let payload = URL_SAFE_NO_PAD.encode(b"{\"preferred_username\":\"ann@example.com\"}");
    assert_eq!(
        email_from_id_token_unverified_hint(&format!("h.{payload}.s")).as_deref(),
        Some("ann@example.com")
    );
}

#[test]
fn private_microsoft_accounts_are_told_from_those_of_companies() {
    let token = |tenant: &str| {
        let payload = URL_SAFE_NO_PAD.encode(format!("{{\"tid\":\"{tenant}\"}}"));
        format!("h.{payload}.s")
    };
    assert!(is_private_microsoft_hint(&token(PRIVATE_MICROSOFT_TENANT)));
    assert!(!is_private_microsoft_hint(&token(
        "00000000-0000-0000-0000-000000000000"
    )));
    assert!(!is_private_microsoft_hint("not-a-jwt"));
}

#[tokio::test]
async fn the_browser_comes_back_to_the_registered_address() {
    for (endpoints, start) in [
        (OAuthEndpoints::google(), "http://127.0.0.1:"),
        (OAuthEndpoints::microsoft(), "http://localhost:"),
        (OAuthEndpoints::microsoft_calendars(), "http://localhost:"),
    ] {
        let (_server, address) =
            LoopbackCallbackServer::bind(endpoints.redirect, "/", "state".to_owned())
                .await
                .expect("bind");
        let port = address.strip_prefix(start).expect("registered address");
        assert!(port.trim_end_matches('/').parse::<u16>().is_ok());
    }
}

#[test]
fn a_box_left_empty_at_google_is_noticed() {
    let answer = |scope: Option<&str>| TokenResponse {
        scope: scope.map(str::to_owned),
        ..Default::default()
    };
    assert!(!answer(None).lacks_google_calendars());
    assert!(!answer(Some(&OAuthEndpoints::google_calendars().scope)).lacks_google_calendars());
    let contacts = "openid https://www.googleapis.com/auth/carddav";
    assert!(answer(Some(contacts)).lacks_google_calendars());
}

#[test]
fn token_response_debug_is_redacted() {
    let response = TokenResponse {
        access_token: Some(Zeroizing::new("SYNTHETIC-ACCESS-SECRET".to_owned())),
        refresh_token: Some(Zeroizing::new("SYNTHETIC-REFRESH-SECRET".to_owned())),
        expires_in: Some(3600),
        id_token: Some("SYNTHETIC-ID-TOKEN".to_owned()),
        scope: None,
        error: None,
        error_description: None,
    };
    let debug = format!("{response:?}");
    assert!(!debug.contains("SYNTHETIC-ACCESS-SECRET"));
    assert!(!debug.contains("SYNTHETIC-REFRESH-SECRET"));
    assert!(!debug.contains("SYNTHETIC-ID-TOKEN"));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn escape_html_neutralizes_markup() {
    assert_eq!(
        escape_html("<script>alert(1)</script>"),
        "&lt;script&gt;alert(1)&lt;/script&gt;"
    );
    assert_eq!(escape_html("a&b\"c'd"), "a&amp;b&quot;c&#39;d");
}

#[tokio::test]
async fn bind_rejects_empty_expected_state() {
    assert!(
        LoopbackCallbackServer::bind("http://127.0.0.1", "/callback", String::new())
            .await
            .is_err()
    );
    assert!(
        LoopbackCallbackServer::bind("http://127.0.0.1", "/callback", "   ".to_owned())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn loopback_captures_code_and_redirects() {
    let (server, redirect_uri) =
        LoopbackCallbackServer::bind("http://127.0.0.1", "/callback", "xyz".to_owned())
            .await
            .expect("bind");
    assert!(redirect_uri.starts_with("http://127.0.0.1:"));
    assert!(redirect_uri.ends_with("/callback"));

    let port = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/callback")
        .parse::<u16>()
        .expect("port");

    let waiter = tokio::spawn(async move { server.wait_for_code("/callback").await });

    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    stream
        .write_all(b"GET /callback?code=abc123&state=xyz HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .expect("write");
    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.expect("read");
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.starts_with("HTTP/1.1 302"));
    assert!(response.contains("Location: /"));

    let result = waiter.await.expect("join").expect("code");
    assert_eq!(result.code.as_deref(), Some("abc123"));
    assert_eq!(result.state.as_deref(), Some("xyz"));
}

#[tokio::test]
async fn loopback_error_response_requires_state_and_escapes_html() {
    let (server, redirect_uri) =
        LoopbackCallbackServer::bind("http://127.0.0.1", "/callback", "good-state".to_owned())
            .await
            .expect("bind");
    let port = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/callback")
        .parse::<u16>()
        .expect("port");
    let waiter = tokio::spawn(async move { server.wait_for_code("/callback").await });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Forged error callback WITHOUT state MUST be rejected (400) and MUST NOT abort wait.
    let mut forged = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    forged
        .write_all(b"GET /callback?error=access_denied HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("write");
    let mut buf = vec![0u8; 2048];
    let n = forged.read(&mut buf).await.expect("read");
    let forged_resp = String::from_utf8_lossy(&buf[..n]);
    assert!(
        forged_resp.starts_with("HTTP/1.1 400"),
        "error callback without state must be 400, got: {forged_resp}"
    );
    drop(forged);

    // Genuine error callback WITH matching state escapes HTML and resolves wait.
    let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    stream
        .write_all(
            b"GET /callback?error=%3Cscript%3Ealert(1)%3C/script%3E&state=good-state HTTP/1.1\r\nHost: x\r\n\r\n",
        )
        .await
        .expect("write");
    let n = stream.read(&mut buf).await.expect("read");
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(!response.contains("<script>"));
    assert!(response.contains("&lt;script&gt;"));

    let result = waiter.await.expect("join").expect("response");
    assert!(result.code.is_none());
    assert!(result.error.is_some());
}

#[tokio::test]
async fn wrong_state_rejected_without_consuming() {
    let (server, redirect_uri) = LoopbackCallbackServer::bind(
        "http://127.0.0.1",
        "/callback",
        "expected-state-123".to_owned(),
    )
    .await
    .expect("bind");
    let port = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/callback")
        .parse::<u16>()
        .expect("port");

    let waiter = tokio::spawn(async move { server.wait_for_code("/callback").await });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    stream
        .write_all(b"GET /callback?code=abc&state=wrong-state HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("write");
    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.expect("read");
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.starts_with("HTTP/1.1 400"), "got: {response}");
    drop(stream);

    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    stream
        .write_all(b"GET /callback?code=abc&state=expected-state-123 HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("write");
    let n = stream.read(&mut buf).await.expect("read");
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.starts_with("HTTP/1.1 302"), "got: {response}");

    let result = waiter.await.expect("join").expect("code");
    assert_eq!(result.code.as_deref(), Some("abc"));
    assert_eq!(result.state.as_deref(), Some("expected-state-123"));
}

#[tokio::test]
async fn fragmented_request_is_fully_read() {
    let (server, redirect_uri) =
        LoopbackCallbackServer::bind("http://127.0.0.1", "/callback", "s".to_owned())
            .await
            .expect("bind");
    let port = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/callback")
        .parse::<u16>()
        .expect("port");

    let waiter = tokio::spawn(async move { server.wait_for_code("/callback").await });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .expect("connect");
    stream.write_all(b"GET /call").await.expect("w1");
    tokio::time::sleep(Duration::from_millis(10)).await;
    stream.write_all(b"back?code=frag").await.expect("w2");
    tokio::time::sleep(Duration::from_millis(10)).await;
    stream
        .write_all(b"mented&state=s HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("w3");

    let mut buf = vec![0u8; 1024];
    let n = stream.read(&mut buf).await.expect("read");
    let response = String::from_utf8_lossy(&buf[..n]);
    assert!(response.starts_with("HTTP/1.1 302"), "got: {response}");

    let result = waiter.await.expect("join").expect("code");
    assert_eq!(result.code.as_deref(), Some("fragmented"));
}

#[tokio::test]
async fn reqwest_exchange_rejects_non_https() {
    let exchange = ReqwestTokenExchange::new().expect("client");
    let result = exchange
        .exchange("http://insecure.example/token", &[])
        .await;
    assert!(result.is_err());
}

/// Dropping the singleflight leader future mid-refresh MUST
/// NOT wedge subsequent refreshes or stranded followers.
#[tokio::test]
async fn probe_3_dropped_singleflight_leader_does_not_wedge_client() {
    struct HangingExchange {
        entered: Arc<tokio::sync::Notify>,
    }
    impl TokenExchange for HangingExchange {
        fn exchange(
            &self,
            _url: &str,
            _params: &[(String, Zeroizing<String>)],
        ) -> ServiceFuture<'_, TokenResponse> {
            let entered = Arc::clone(&self.entered);
            Box::pin(async move {
                entered.notify_one();
                std::future::pending::<()>().await;
                unreachable!()
            })
        }
    }

    struct HealthyExchange;
    impl TokenExchange for HealthyExchange {
        fn exchange(
            &self,
            _url: &str,
            _params: &[(String, Zeroizing<String>)],
        ) -> ServiceFuture<'_, TokenResponse> {
            Box::pin(async move {
                Ok(TokenResponse {
                    access_token: Some(Zeroizing::new("fresh-token".to_owned())),
                    expires_in: Some(3600),
                    ..Default::default()
                })
            })
        }
    }

    let vault = Arc::new(MemoryVault::new());
    let client = PkceOAuthClient::new(
        OAuthEndpoints::google(),
        "cid".to_owned(),
        String::new(),
        vault,
    );
    client
        .store_refresh_token("user@example.invalid", "rt-1")
        .expect("store");

    let unpolled = client.access_token("user@example.invalid", Arc::new(HealthyExchange));
    let follower = client.access_token("user@example.invalid", Arc::new(HealthyExchange));
    drop(unpolled);
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(300), follower).await,
        Ok(Err(AppError::Cancelled))
    ));

    let entered = Arc::new(tokio::sync::Notify::new());
    let leader_fut = client.access_token(
        "user@example.invalid",
        Arc::new(HangingExchange {
            entered: Arc::clone(&entered),
        }),
    );
    let follower_fut = client.access_token("user@example.invalid", Arc::new(HealthyExchange));

    let leader = tokio::spawn(leader_fut);
    entered.notified().await;
    // Drop/abort leader mid-refresh!
    leader.abort();
    let _ = leader.await;

    // Follower must unblock cleanly (Cancelled), not hang forever.
    let follower_res = tokio::time::timeout(Duration::from_millis(300), follower_fut)
        .await
        .expect("follower must not wedge");
    assert!(matches!(follower_res, Err(AppError::Cancelled)));

    // Subsequent refresh with healthy transport succeeds immediately.
    let token = tokio::time::timeout(
        Duration::from_millis(300),
        client.access_token("user@example.invalid", Arc::new(HealthyExchange)),
    )
    .await
    .expect("subsequent refresh must not time out")
    .expect("healthy refresh");
    assert_eq!(token.as_str(), "fresh-token");
}

/// A stale `invalid_grant` response MUST NOT delete a freshly
/// re-authorized refresh token stored via `store_refresh_token`.
#[tokio::test]
async fn stale_invalid_grant_does_not_delete_reauthorized_refresh_token() {
    struct GatedInvalidGrant {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    impl TokenExchange for GatedInvalidGrant {
        fn exchange(
            &self,
            _url: &str,
            _params: &[(String, Zeroizing<String>)],
        ) -> ServiceFuture<'_, TokenResponse> {
            let entered = Arc::clone(&self.entered);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                Ok(TokenResponse {
                    error: Some("invalid_grant".to_owned()),
                    ..Default::default()
                })
            })
        }
    }

    let vault = Arc::new(MemoryVault::new());
    let client = Arc::new(PkceOAuthClient::new(
        OAuthEndpoints::google(),
        "cid".to_owned(),
        String::new(),
        vault.clone(),
    ));
    client
        .store_refresh_token("user@example.invalid", "rt-old")
        .expect("store old");

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fut = client.access_token(
        "user@example.invalid",
        Arc::new(GatedInvalidGrant {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    );
    let task = tokio::spawn(fut);
    entered.notified().await;

    // User re-authorizes with a fresh token while old refresh is in flight.
    client
        .store_refresh_token("user@example.invalid", "rt-fresh")
        .expect("reauth");
    release.notify_one();
    assert!(task.await.expect("join").is_err());

    // The newly stored token MUST still be intact in the vault!
    let stored = vault
        .get("oauth:refresh:user@example.invalid")
        .expect("get")
        .expect("fresh token must NOT be deleted by stale invalid_grant");
    assert_eq!(stored.as_slice(), b"rt-fresh");
}

/// A vault write failure during refresh-token rotation MUST propagate
/// as `Err` instead of being silently ignored.
#[tokio::test]
async fn rotation_write_failure_propagates() {
    struct FailPutVault {
        inner: MemoryVault,
        fail_put: std::sync::atomic::AtomicBool,
    }
    impl SecretVault for FailPutVault {
        fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
            self.inner.get(label)
        }
        fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
            if self.fail_put.load(Ordering::SeqCst) {
                return Err(VaultError);
            }
            self.inner.put(label, value)
        }
        fn remove(&self, label: &str) -> Result<(), VaultError> {
            self.inner.remove(label)
        }
    }

    struct RotatingExchange;
    impl TokenExchange for RotatingExchange {
        fn exchange(
            &self,
            _url: &str,
            _params: &[(String, Zeroizing<String>)],
        ) -> ServiceFuture<'_, TokenResponse> {
            Box::pin(async move {
                Ok(TokenResponse {
                    access_token: Some(Zeroizing::new("acc-new".to_owned())),
                    refresh_token: Some(Zeroizing::new("rt-rotated".to_owned())),
                    expires_in: Some(3600),
                    ..Default::default()
                })
            })
        }
    }

    let vault = Arc::new(FailPutVault {
        inner: MemoryVault::new(),
        fail_put: std::sync::atomic::AtomicBool::new(false),
    });
    let client = PkceOAuthClient::new(
        OAuthEndpoints::google(),
        "cid".to_owned(),
        String::new(),
        vault.clone(),
    );
    client
        .store_refresh_token("user@example.invalid", "rt-1")
        .expect("store");
    vault.fail_put.store(true, Ordering::SeqCst);

    let res = client
        .access_token("user@example.invalid", Arc::new(RotatingExchange))
        .await;
    assert!(
        res.is_err(),
        "failed refresh-token rotation write must propagate error"
    );
}

#[test]
fn native_account_sessions_use_the_desktop_refresh_label() {
    assert_eq!(
        PkceOAuthClient::refresh_key("account:42"),
        "account:42:oauth_refresh"
    );
    assert_eq!(
        PkceOAuthClient::refresh_key("user@example.invalid"),
        "oauth:refresh:user@example.invalid"
    );
}
