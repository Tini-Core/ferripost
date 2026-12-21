//! Fast CI loopback HTTP LLM tests: a real in-process HTTP server on
//! `127.0.0.1:0` exercises the providers end to end — SSE streaming with
//! mid-stream cancellation, OpenRouter ZDR headers, redirect rejection,
//! System One `decide_each` with UTF-8-safe truncation, the reasoning-effort
//! retry, and the triage hybrid mode.

use ferripost_ai::providers::systemone::{Answer, Question, SystemOneClient};
use ferripost_ai::providers::{
    AiProfile, ApiStyle, ChatCompletionsProvider, LlmRequest, LocalOnlyGate, ProfilePreset,
    ProviderError,
};
use ferripost_ai::triage::TriageInput;
use ferripost_ai::triage::models::{SystemOneHybridModel, TriageModel};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// A local_only gate that is inactive (loopback tests need no kill-switch).
fn test_gate() -> LocalOnlyGate {
    LocalOnlyGate::new(Arc::new(AtomicBool::new(false)))
}

/// One captured HTTP request.
#[derive(Clone, Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A scripted response: status, extra headers, body. `delay_ms` before the
/// body is written (SSE drip-feed).
#[derive(Clone)]
struct ScriptedResponse {
    status: u16,
    headers: Vec<(String, String)>,
    chunks: Vec<(String, u64)>,
}

impl ScriptedResponse {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            chunks: vec![(body.to_owned(), 0)],
        }
    }

    fn sse(chunks: Vec<(&str, u64)>) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
            chunks: chunks.into_iter().map(|(c, d)| (c.to_owned(), d)).collect(),
        }
    }
}

/// Spawns a loopback HTTP server on an ephemeral port. Every request is
/// captured; the handler picks the response. Returns (base_url, captured).
async fn spawn_server(
    handler: Arc<dyn Fn(&CapturedRequest) -> ScriptedResponse + Send + Sync>,
) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured2 = Arc::clone(&captured);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            let captured = Arc::clone(&captured2);
            tokio::spawn(async move {
                // Read the request head.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    let n = socket.read(&mut chunk).await.expect("read");
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
                        break pos;
                    }
                    if buf.len() > 1024 * 1024 {
                        return;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                let mut lines = head.split("\r\n");
                let request_line = lines.next().unwrap_or("");
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let mut headers = Vec::new();
                let mut content_length = 0usize;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_owned();
                        let value = v.trim().to_owned();
                        if key.eq_ignore_ascii_case("content-length") {
                            content_length = value.parse().unwrap_or(0);
                        }
                        headers.push((key, value));
                    }
                }
                // Read the body.
                let mut body = buf[header_end + 4..].to_vec();
                while body.len() < content_length {
                    let n = socket.read(&mut chunk).await.expect("read");
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                body.truncate(content_length);
                let request = CapturedRequest {
                    method,
                    path,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                };
                captured
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(request.clone());
                let response = handler(&request);
                // Write the response.
                let reason = match response.status {
                    200 => "OK",
                    400 => "Bad Request",
                    404 => "Not Found",
                    302 => "Found",
                    _ => "Status",
                };
                let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, reason);
                for (k, v) in &response.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("Connection: close\r\n");
                if response.chunks.len() == 1 && response.chunks[0].1 == 0 {
                    head.push_str(&format!(
                        "Content-Length: {}\r\n\r\n",
                        response.chunks[0].0.len()
                    ));
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(response.chunks[0].0.as_bytes()).await;
                } else {
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    for (chunk, delay_ms) in &response.chunks {
                        if *delay_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
                        }
                        if socket.write_all(chunk.as_bytes()).await.is_err() {
                            break; // client went away (cancellation)
                        }
                    }
                }
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{addr}/v1"), captured)
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn profile(base_url: &str, preset: ProfilePreset, is_local: bool) -> AiProfile {
    AiProfile {
        id: "p1".to_owned(),
        name: "Loopback".to_owned(),
        base_url: base_url.to_owned(),
        api_style: ApiStyle::Chat,
        is_local,
        preset,
        managed: false,
    }
}

/// SSE streaming assembles deltas; the OpenRouter ZDR headers and body are
/// sent exactly as specified.
#[tokio::test]
async fn sse_streaming_and_openrouter_zdr() {
    let handler = Arc::new(|_req: &CapturedRequest| {
        ScriptedResponse::sse(vec![
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hallo\"}}]}\n\n",
                0,
            ),
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\" Welt\"}}]}\n\n",
                5,
            ),
            (
                "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}
data: {\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"cost\":0.002}}\n\n",
                5,
            ),
            ("data: [DONE]\n\n", 0),
        ])
    });
    let (base, captured) = spawn_server(handler).await;
    let provider = ChatCompletionsProvider::new(
        profile(&base, ProfilePreset::Openrouter, false),
        Some(ferripost_ai::providers::ApiKey::new("sk-test".to_owned())),
        test_gate(),
    )
    .expect("provider")
    .with_budget(Arc::new(ferripost_ai::budget::BudgetEnforcer::new(
        Arc::new(ferripost_db::DbHandle::open_in_memory().expect("db")),
    )));
    let req = LlmRequest::single("openai/gpt-test", "sys", "user");
    let mut deltas = String::new();
    let result = provider
        .stream_request(
            &req,
            ferripost_core::DispatchContext::plain(ferripost_core::TargetLocality::Local),
            &mut |d| deltas.push_str(d),
            &CancellationToken::new(),
        )
        .await
        .expect("stream");
    assert_eq!(result.text, "Hallo Welt");
    assert_eq!(deltas, "Hallo Welt");
    assert_eq!(result.finish_reason.as_deref(), Some("stop"));
    assert_eq!(result.usage.input_tokens, 10);
    assert_eq!(result.usage.output_tokens, 5);
    assert!((result.usage.cost_usd - 0.002).abs() < 1e-12);

    // The captured request carries the ZDR body and attribution headers.
    let requests = captured.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/chat/completions");
    assert_eq!(request.header("authorization"), Some("Bearer sk-test"));
    assert_eq!(
        request.header("http-referer"),
        Some("https://github.com/Tini-Core/ferripost")
    );
    assert_eq!(request.header("x-title"), Some("Ferripost"));
    let body: serde_json::Value = serde_json::from_str(&request.body).expect("body json");
    assert_eq!(body["provider"]["data_collection"], "deny");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["model"], "openai/gpt-test");
}

/// Mid-stream cancellation aborts immediately with Cancelled.
#[tokio::test]
async fn sse_mid_stream_cancellation_aborts() {
    let handler = Arc::new(|_req: &CapturedRequest| {
        ScriptedResponse::sse(vec![
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n",
                0,
            ),
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"second\"}}]}\n\n",
                300,
            ),
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"third\"}}]}\n\n",
                300,
            ),
        ])
    });
    let (base, _captured) = spawn_server(handler).await;
    let provider = ChatCompletionsProvider::new(
        profile(&base, ProfilePreset::Custom, true),
        None,
        test_gate(),
    )
    .expect("provider");
    let req = LlmRequest::single("local-model", "sys", "user");
    let cancel = CancellationToken::new();
    let cancel2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        cancel2.cancel();
    });
    let mut deltas = String::new();
    let result = provider
        .stream_request(
            &req,
            ferripost_core::DispatchContext::plain(ferripost_core::TargetLocality::Local),
            &mut |d| deltas.push_str(d),
            &cancel,
        )
        .await;
    assert!(matches!(result, Err(ProviderError::Cancelled)));
    // Only the first delta arrived before the abort.
    assert_eq!(deltas, "first");
}

/// A 302 redirect is NEVER followed (redirect policy none): the client
/// surfaces the 302 instead of leaking the API key to the redirect target.
#[tokio::test]
async fn redirect_302_is_not_followed() {
    // Target server that would receive the key if redirects were followed.
    let target_hits = Arc::new(Mutex::new(0usize));
    let hits = Arc::clone(&target_hits);
    let (target_base, _) = spawn_server(Arc::new(move |_req| {
        *hits.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        ScriptedResponse::json(
            200,
            "{\"choices\":[{\"message\":{\"content\":\"leaked\"}}]}",
        )
    }))
    .await;

    let target = target_base.clone();
    let handler = Arc::new(move |_req: &CapturedRequest| ScriptedResponse {
        status: 302,
        headers: vec![("Location".to_owned(), format!("{target}/chat/completions"))],
        chunks: vec![(String::new(), 0)],
    });
    let (base, _) = spawn_server(handler).await;
    let provider = ChatCompletionsProvider::new(
        profile(&base, ProfilePreset::Custom, false),
        Some(ferripost_ai::providers::ApiKey::new("sk-secret".to_owned())),
        test_gate(),
    )
    .expect("provider");
    let req = LlmRequest::single("m", "sys", "user");
    let result = provider
        .complete_request(
            &req,
            ferripost_core::DispatchContext::plain(ferripost_core::TargetLocality::Local),
            &CancellationToken::new(),
        )
        .await;
    // The 302 surfaces as an HTTP error; the redirect target was never hit.
    assert!(matches!(
        result,
        Err(ProviderError::Http { status: 302, .. })
    ));
    assert_eq!(*target_hits.lock().unwrap_or_else(|e| e.into_inner()), 0);
}

/// A server that rejects `reasoning_effort` with 400 gets exactly one retry
/// without the field.
#[tokio::test]
async fn reasoning_effort_400_retries_once_without() {
    let handler = Arc::new(|req: &CapturedRequest| {
        let body: serde_json::Value =
            serde_json::from_str(&req.body).unwrap_or(serde_json::Value::Null);
        if body.get("reasoning_effort").is_some() {
            ScriptedResponse::json(400, "{\"error\":\"unknown parameter\"}")
        } else {
            ScriptedResponse::json(
                200,
                "{\"choices\":[{\"message\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}",
            )
        }
    });
    let (base, captured) = spawn_server(handler).await;
    // Local profile: defaults to reasoning_effort "none".
    let provider = ChatCompletionsProvider::new(
        profile(&base, ProfilePreset::Custom, true),
        None,
        test_gate(),
    )
    .expect("provider");
    let req = LlmRequest::single("local-model", "sys", "user");
    let result = provider
        .complete_request(
            &req,
            ferripost_core::DispatchContext::plain(ferripost_core::TargetLocality::Local),
            &CancellationToken::new(),
        )
        .await
        .expect("complete");
    assert_eq!(result.text, "answer");
    let requests = captured.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(requests.len(), 2, "exactly one retry without the field");
    let first: serde_json::Value = serde_json::from_str(&requests[0].body).expect("json");
    let second: serde_json::Value = serde_json::from_str(&requests[1].body).expect("json");
    assert_eq!(first["reasoning_effort"], "none");
    assert!(second.get("reasoning_effort").is_none());
}

/// System One `decide_each`: one request per question, merged answers, and
/// UTF-8-safe 40 KiB state truncation.
#[tokio::test]
async fn systemone_decide_each_and_truncation() {
    let handler = Arc::new(|req: &CapturedRequest| {
        assert_eq!(req.path, "/v1/systemone");
        let body: serde_json::Value = serde_json::from_str(&req.body).expect("body");
        let questions = body["questions"].as_object().expect("questions");
        let mut answers = serde_json::Map::new();
        for (name, question) in questions {
            match question["type"].as_str().unwrap_or("") {
                "noul" => {
                    answers.insert(
                        name.clone(),
                        serde_json::json!({"type": "noul", "noul": 0.7}),
                    );
                }
                "choice" => {
                    answers.insert(
                        name.clone(),
                        serde_json::json!({
                            "type": "choice",
                            "choice": "work",
                            "probabilities": {"work": 0.7, "other": 0.3},
                            "confidence": 0.8
                        }),
                    );
                }
                _ => {
                    answers.insert(
                        name.clone(),
                        serde_json::json!({
                            "type": "score",
                            "score": 15.0,
                            "legend": {},
                            "probabilities": {},
                            "confidence": 0.6
                        }),
                    );
                }
            }
        }
        ScriptedResponse::json(
            200,
            &serde_json::json!({
                "model": "clef-flash",
                "answers": answers,
                "usage": {"input_tokens": 100, "output_tokens": 20}
            })
            .to_string(),
        )
    });
    let (base, captured) = spawn_server(handler).await;
    // base includes /v1; the client strips it for the Ollama root.
    let client =
        SystemOneClient::new(&base, None, "clef-flash", test_gate(), false).expect("client");

    let mut questions: BTreeMap<String, Question> = BTreeMap::new();
    questions.insert(
        "category".to_owned(),
        Question::Choice {
            instructions: "Kategorie?".to_owned(),
            criteria: [
                ("work".to_owned(), "Work".to_owned()),
                ("other".to_owned(), "Other".to_owned()),
            ]
            .into_iter()
            .collect(),
        },
    );
    questions.insert(
        "needs_reply".to_owned(),
        Question::Noul {
            instructions: "Antwort erwartet?".to_owned(),
            criteria: None,
        },
    );
    questions.insert(
        "priority".to_owned(),
        Question::Score {
            instructions: "Priorität?".to_owned(),
            criteria: vec!["1".to_owned(), "2".to_owned(), "3".to_owned()],
        },
    );

    // Huge multi-byte state: must be truncated UTF-8-safely to ~40 KiB.
    let huge_state = "ä".repeat(50_000); // 100_000 bytes
    let result = client
        .decide_each(
            &questions,
            |_| huge_state.clone(),
            ferripost_core::DispatchContext::plain(ferripost_core::TargetLocality::Local),
            &CancellationToken::new(),
        )
        .await
        .expect("decide_each");
    assert_eq!(result.calls, 3, "one request per question");
    assert!(result.truncated, "state was truncated");
    assert_eq!(result.input_tokens, 300);
    assert_eq!(result.output_tokens, 60);
    assert!(matches!(
        result.answers.get("category"),
        Some(Answer::Choice { choice, .. }) if choice == "work"
    ));
    assert_eq!(
        result.answers.get("needs_reply").map(Answer::noul_value),
        Some(0.7)
    );

    // Every captured request stayed within the body limit and the state
    // truncation never split a UTF-8 code point.
    let requests = captured.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(requests.len(), 3);
    for request in requests.iter() {
        assert!(request.body.len() <= ferripost_ai::providers::systemone::MAX_BODY_BYTES);
        let body: serde_json::Value = serde_json::from_str(&request.body).expect("body");
        let state = body["state"].as_str().expect("state");
        assert!(state.len() <= ferripost_ai::providers::systemone::MAX_STATE_BYTES);
        assert!(state.ends_with(ferripost_ai::providers::systemone::TRUNCATION_MARKER));
        // Each request carries exactly one question (decide_each).
        assert_eq!(body["questions"].as_object().map(|q| q.len()), Some(1));
    }
}

/// The triage hybrid mode end to end against the loopback System One server:
/// write-gates + deterministic extractive summary.
#[tokio::test]
async fn triage_hybrid_mode_end_to_end() {
    let handler = Arc::new(|req: &CapturedRequest| {
        let body: serde_json::Value = serde_json::from_str(&req.body).expect("body");
        let questions = body["questions"].as_object().expect("questions");
        let mut answers = serde_json::Map::new();
        for (name, question) in questions {
            let answer = match (name.as_str(), question["type"].as_str().unwrap_or("")) {
                ("category", _) => serde_json::json!({
                    "type": "choice", "choice": "work",
                    "probabilities": {"work": 0.9}, "confidence": 0.9
                }),
                ("priority", _) => serde_json::json!({
                    "type": "score", "score": 20.0, "legend": {},
                    "probabilities": {}, "confidence": 0.8
                }),
                (_, "noul") => serde_json::json!({"type": "noul", "noul": 0.8}),
                _ => serde_json::json!({"type": "noul", "noul": 0.1}),
            };
            answers.insert(name.clone(), answer);
        }
        ScriptedResponse::json(
            200,
            &serde_json::json!({
                "model": "clef-flash",
                "answers": answers,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            })
            .to_string(),
        )
    });
    let (base, _captured) = spawn_server(handler).await;
    let client = Arc::new(
        SystemOneClient::new(&base, None, "clef-flash", test_gate(), false).expect("client"),
    );
    let model = SystemOneHybridModel::new(client);
    let input = TriageInput {
        message_id: 1,
        account_id: 1,
        account_email: "me@example.invalid".to_owned(),
        account_name: None,
        subject: Some("Projekt Update".to_owned()),
        from_name: Some("Boss".to_owned()),
        from_addr: Some("boss@example.invalid".to_owned()),
        date: None,
        body: "Der Bericht ist fertig. Bitte prüfe ihn bis Freitag.".to_owned(),
        to_json: None,
        list_unsubscribe: false,
        known_contact: false,
        folder_special_use: "\\Inbox".to_owned(),
        account_created_at: None,
        encrypted: false,
        protection: ferripost_core::ProtectedMailClass::Plain,
    };
    let verdict = model
        .classify(&input, &CancellationToken::new())
        .await
        .expect("classify");
    assert_eq!(verdict.category, "work");
    // Score 20/25 over 5 criteria → priority 4.
    assert_eq!(verdict.priority, 4);
    // needs_reply 0.8 >= 0.6 threshold.
    assert!(verdict.needs_reply);
    assert!(verdict.addressed_to_me);
    // Deterministic extractive summary (priority 4 >= 3 gate open).
    assert!(
        verdict.summary.contains("Bericht"),
        "got: {}",
        verdict.summary
    );
}

/// `local_only` blocks external requests before any network I/O, and
/// non-loopback plain HTTP is refused at URL validation.
#[tokio::test]
async fn local_only_and_http_rules_hold_at_the_url_layer() {
    use ferripost_core::{AiPolicy, DispatchContext, TargetLocality};
    let plain_remote = DispatchContext::plain(TargetLocality::Remote);
    let plain_local = DispatchContext::plain(TargetLocality::Local);

    // Non-loopback plain HTTP: refused.
    let result = ferripost_ai::providers::secure_endpoint(
        "http://example.com/v1",
        "chat/completions",
        false,
        AiPolicy::Local,
        plain_remote,
    );
    assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    // Loopback plain HTTP: allowed.
    assert!(
        ferripost_ai::providers::secure_endpoint(
            "http://127.0.0.1:1234/v1",
            "models",
            false,
            AiPolicy::Local,
            plain_local,
        )
        .is_ok()
    );
    // local_only blocks even HTTPS non-loopback.
    let result = ferripost_ai::providers::secure_endpoint(
        "https://api.example.com/v1",
        "models",
        true,
        AiPolicy::All,
        plain_remote,
    );
    assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    // local_only keeps loopback working.
    assert!(
        ferripost_ai::providers::secure_endpoint(
            "http://localhost:11434/v1",
            "models",
            true,
            AiPolicy::Local,
            plain_local,
        )
        .is_ok()
    );
    // Credentials in URLs are refused outright.
    let result = ferripost_ai::providers::secure_endpoint(
        "https://user:pass@example.com/v1",
        "models",
        false,
        AiPolicy::Local,
        plain_remote,
    );
    assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
}
