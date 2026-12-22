//! Review 3 regression tests for `ferripost-ai`:
//! - P0-1: Recording-backend proofs that decrypted PGP/S/MIME mail NEVER
//!   reaches a remote endpoint (0 calls) under `AiPolicy::Off` or
//!   `AiPolicy::Local` across chat, drafts, triage, embeddings, and provider
//!   `secure_endpoint` dispatch.
//! - P1-10: `BudgetEnforcer` wired into billable OpenRouter requests blocks
//!   over-budget calls before hitting the network (0 HTTP requests), logs
//!   actual usage on success, and releases holds on failure/cancellation.
//! - P1-10: `ProfileRegistry` records failed vault removals into durable
//!   `vault_pending_deletes` and sweeps them cleanly once the vault recovers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ferripost_ai::budget::{BudgetEnforcer, DAILY_BUDGET_KEY, today_key, usage_summary};
use ferripost_ai::chat::ChatEngine;
use ferripost_ai::drafts::{DraftEngine, DraftInput, DraftServiceImpl, ThreadMessage};
use ferripost_ai::embeddings::{EMBEDDING_DIMENSIONS, EmbeddingBackend, EmbeddingIndexer};
use ferripost_ai::providers::registry::{ProfileInput, ProfilePatch, ProfileRegistry};
use ferripost_ai::providers::{
    AiPolicy, AiPolicyGate, AiProfile, ApiStyle, ChatCompletionsProvider, DispatchContext,
    LlmRequest, LlmResult, LocalOnlyGate, ProfilePreset, ProtectedMailClass, ProviderError,
    ResponsesProvider, TargetLocality,
};
use ferripost_ai::tasks::ResolvedTask;
use ferripost_ai::triage::{ChatComplete, PGP_AI_POLICY_KEY, TriageEngine, run_triage};
use ferripost_core::{AccountId, AppError, MessageId, ServiceFuture, ThreadKey};
use ferripost_db::DbHandle;
use ferripost_db::repos::settings_ai;
use ferripost_db::vault::{MemoryVault, Secret, SecretVault, VaultError};
use rusqlite::params;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// A provider outside this computer.
fn remote_profile() -> AiProfile {
    AiProfile {
        id: "p_remote".into(),
        name: "Remote".into(),
        base_url: "https://api.example.invalid/v1".into(),
        api_style: ApiStyle::Chat,
        is_local: false,
        preset: ProfilePreset::Custom,
        managed: false,
    }
}

/// Recording chat backend that counts every invocation and fails closed if any
/// disallowed protected mail ever reaches it.
struct RecordingChat {
    calls: AtomicUsize,
}

impl RecordingChat {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ChatComplete for RecordingChat {
    fn complete<'a>(
        &'a self,
        _req: &'a LlmRequest,
        _ctx: DispatchContext,
        _cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(LlmResult {
                text: r#"{"category":"work","priority":3,"summary":"ok","action_items":[],"needs_reply":false,"addressed_to_me":true,"confidence":0.9}"#.to_owned(),
                ..LlmResult::default()
            })
        })
    }

    fn stream<'a>(
        &'a self,
        _req: &'a LlmRequest,
        _ctx: DispatchContext,
        on_delta: &'a mut (dyn FnMut(&str) + Send),
        _cancel: &'a CancellationToken,
    ) -> ServiceFuture<'a, LlmResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            on_delta("ok");
            Ok(LlmResult {
                text: "ok".to_owned(),
                ..LlmResult::default()
            })
        })
    }
}

/// Recording embedding backend that counts passage batches sent to it.
struct RecordingEmbedder {
    batches: AtomicUsize,
    passages: AtomicUsize,
}

impl RecordingEmbedder {
    fn new() -> Self {
        Self {
            batches: AtomicUsize::new(0),
            passages: AtomicUsize::new(0),
        }
    }

    fn batch_count(&self) -> usize {
        self.batches.load(Ordering::SeqCst)
    }
}

#[derive(Clone)]
struct RecordingEmbedderHandle(Arc<RecordingEmbedder>);

impl EmbeddingBackend for RecordingEmbedderHandle {
    fn embed_passages<'a>(
        &'a self,
        texts: &'a [String],
    ) -> ServiceFuture<'a, Vec<Box<[f32; EMBEDDING_DIMENSIONS]>>> {
        self.0.batches.fetch_add(1, Ordering::SeqCst);
        self.0.passages.fetch_add(texts.len(), Ordering::SeqCst);
        let n = texts.len();
        Box::pin(async move {
            Ok((0..n)
                .map(|_| Box::new([0.0f32; EMBEDDING_DIMENSIONS]))
                .collect())
        })
    }

    fn embed_query<'a>(
        &'a self,
        _text: &'a str,
    ) -> ServiceFuture<'a, Box<[f32; EMBEDDING_DIMENSIONS]>> {
        Box::pin(async move { Ok(Box::new([0.0f32; EMBEDDING_DIMENSIONS])) })
    }
}

fn seed_mail_db(
    policy: &str,
    encrypted: bool,
    signature: Option<&str>,
) -> (Arc<DbHandle>, AccountId, MessageId, ThreadKey) {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (account_id, message_id, thread_key) = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO accounts (account_name, email, provider, credential_type, imap_host, imap_port, smtp_host, smtp_port, created_at)
                 VALUES ('Test', 'me@example.invalid', 'imap', 'password', 'imap.example.invalid', 993, 'smtp.example.invalid', 465, 1000)",
                [],
            )?;
            let account_id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO folders (account_id, path, special_use)
                 VALUES (?1, 'INBOX', '\\Inbox')",
                [account_id],
            )?;
            let folder_id = tx.last_insert_rowid();
            let thread_key = "thr-secret-1".to_owned();
            tx.execute(
                "INSERT INTO messages (account_id, folder_id, uid, thread_key, subject, from_name, from_addr, date, snippet)
                 VALUES (?1, ?2, 1, ?3, 'Confidential Budget', 'Alice', 'alice@example.invalid', 2000, 'decrypted secret body')",
                params![account_id, folder_id, thread_key],
            )?;
            let message_id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO message_bodies (message_id, text_plain) VALUES (?1, 'decrypted secret body about confidential budget')",
                [message_id],
            )?;
            ferripost_db::repos::messages::refresh_message_search_index(tx, message_id)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            tx.execute(
                "INSERT OR REPLACE INTO message_embedding_state (message_id, content_hash, updated_at) VALUES (?1, 'hash-1', 1000)",
                [message_id],
            )?;
            if encrypted || signature.is_some() {
                tx.execute(
                    "INSERT INTO message_security (message_id, format, encrypted, signature, checked_at)
                     VALUES (?1, 'pgp', ?2, ?3, 1000)",
                    params![message_id, i64::from(encrypted), signature.unwrap_or("none")],
                )?;
            }
            settings_ai::set_setting(tx, PGP_AI_POLICY_KEY, policy)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok((account_id, message_id, thread_key))
        })
        .expect("seed");
    (
        db,
        AccountId::try_from(account_id).expect("account id"),
        MessageId::try_from(message_id).expect("message id"),
        ThreadKey(thread_key),
    )
}

#[tokio::test]
async fn p0_1_chat_drafts_triage_embeddings_never_dispatch_protected_mail_to_remote() {
    for policy in ["off", "local"] {
        for (encrypted, signature) in [(true, None), (false, Some("valid"))] {
            let (db, account_id, message_id, thread_key) =
                seed_mail_db(policy, encrypted, signature);
            let cancel = CancellationToken::new();

            // 1. Chat (remote target): MUST deny and make 0 calls to backend.
            let chat_backend = Arc::new(RecordingChat::new());
            let chat_engine = ChatEngine::new(Arc::clone(&db), chat_backend.clone(), "m")
                .with_target_locality(TargetLocality::Remote);
            let res = chat_engine
                .ask_stream(account_id, "Confidential", &mut |_| {}, &cancel)
                .await;
            assert!(
                matches!(res, Err(AppError::PolicyDenied)),
                "chat must deny policy={policy} encrypted={encrypted} sig={signature:?}"
            );
            assert_eq!(chat_backend.call_count(), 0, "chat sent 0 calls");

            // 2. Drafts (remote target): MUST deny and make 0 calls to backend.
            let draft_backend = Arc::new(RecordingChat::new());
            let draft_engine = Arc::new(
                DraftEngine::new(draft_backend.clone(), "m")
                    .with_ai_policy(AiPolicyGate::new(if policy == "off" {
                        AiPolicy::Off
                    } else {
                        AiPolicy::Local
                    }))
                    .with_target_locality(TargetLocality::Remote),
            );
            let draft_service = DraftServiceImpl::new(Arc::clone(&db), Arc::clone(&draft_engine));
            let res = draft_service
                .draft_reply_for_thread(&thread_key, "Reply briefly", &cancel)
                .await;
            assert!(
                matches!(res, Err(AppError::PolicyDenied)),
                "drafts must deny policy={policy} encrypted={encrypted} sig={signature:?}"
            );
            assert_eq!(draft_backend.call_count(), 0, "drafts sent 0 calls");

            // Direct DraftEngine::draft_nudge with encrypted thread also denies.
            let nudge_input = DraftInput {
                thread: vec![ThreadMessage {
                    from_name: Some("Alice".into()),
                    from_addr: Some("alice@example.invalid".into()),
                    date: Some(2000),
                    body: "secret".into(),
                    own: false,
                    protection: if encrypted {
                        ProtectedMailClass::Encrypted
                    } else {
                        ProtectedMailClass::SignedOnly
                    },
                }],
                ..DraftInput::default()
            };
            let res = draft_engine
                .draft_nudge(&nudge_input, &mut |_| {}, &cancel)
                .await;
            assert!(matches!(res, Err(AppError::PolicyDenied)));
            assert_eq!(draft_backend.call_count(), 0);

            // 3. Triage (remote model): MUST deny and make 0 calls to backend.
            let triage_backend = Arc::new(RecordingChat::new());
            let engine = TriageEngine::Models {
                decision: None,
                text: Some(ResolvedTask {
                    profile: remote_profile(),
                    model: "m".to_owned(),
                    client: triage_backend.clone(),
                }),
            };
            let res = run_triage(&db, &engine, message_id.0.get(), &cancel).await;
            assert!(
                matches!(res, Err(AppError::PolicyDenied)),
                "triage must deny policy={policy} encrypted={encrypted} sig={signature:?}"
            );
            assert_eq!(triage_backend.call_count(), 0, "triage sent 0 calls");

            // 4. Embeddings (remote target): MUST filter protected row out → 0 batches!
            let embed_backend = Arc::new(RecordingEmbedder::new());
            let indexer = EmbeddingIndexer::new(
                Arc::clone(&db),
                RecordingEmbedderHandle(Arc::clone(&embed_backend)),
            )
            .with_target_locality(TargetLocality::Remote);
            let written = indexer.run_pending(10, &cancel).await.expect("run_pending");
            assert_eq!(
                written, 0,
                "protected message must not be embedded remotely"
            );
            assert_eq!(
                embed_backend.batch_count(),
                0,
                "embedding backend must receive 0 calls for disallowed protected mail"
            );
        }
    }
}

#[tokio::test]
async fn p0_1_off_policy_blocks_local_embeddings_and_provider_dispatch_too() {
    let (db, _account_id, _message_id, _thread_key) = seed_mail_db("off", true, None);
    let cancel = CancellationToken::new();

    // Local embedder with AiPolicy::Off: 0 batches!
    let embed_backend = Arc::new(RecordingEmbedder::new());
    let indexer = EmbeddingIndexer::new(
        Arc::clone(&db),
        RecordingEmbedderHandle(Arc::clone(&embed_backend)),
    )
    .with_target_locality(TargetLocality::Local);
    let written = indexer.run_pending(10, &cancel).await.expect("run_pending");
    assert_eq!(written, 0);
    assert_eq!(embed_backend.batch_count(), 0);

    // Direct provider dispatch enforces AiPolicyGate inside secure_endpoint
    // even if a caller passes TargetLocality::Local for a remote HTTPS host.
    let chat = ChatCompletionsProvider::new(
        remote_profile().clone(),
        None,
        LocalOnlyGate::new(Arc::new(AtomicBool::new(false))),
    )
    .expect("chat")
    .with_ai_policy(AiPolicyGate::new(AiPolicy::Local));
    let req = LlmRequest::single("m", "sys", "decrypted body");
    // Caller lies and claims Local locality — secure_endpoint overrides from
    // the actual URL host (Remote) and STILL denies!
    let spoofed_ctx = DispatchContext::new(ProtectedMailClass::Encrypted, TargetLocality::Local);
    let res = chat.complete_request(&req, spoofed_ctx, &cancel).await;
    assert!(matches!(res, Err(ProviderError::PolicyDenied(_))));

    let responses = ResponsesProvider::new(
        remote_profile(),
        None,
        LocalOnlyGate::new(Arc::new(AtomicBool::new(false))),
    )
    .expect("responses")
    .with_ai_policy(AiPolicyGate::new(AiPolicy::Local));
    let res = responses.complete_request(&req, spoofed_ctx, &cancel).await;
    assert!(matches!(res, Err(ProviderError::PolicyDenied(_))));
}

async fn spawn_counting_http_server(
    status: u16,
    body: &'static str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let handle = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.flush().await;
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), hits, handle)
}

#[tokio::test]
async fn p1_10_budget_enforcer_blocks_over_budget_openrouter_before_http_and_reconciles() {
    let (base, hits, server) = spawn_counting_http_server(
        200,
        r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":50,"cost":0.02}}"#,
    )
    .await;

    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    // Set daily cap to $0.025: one $0.01 reservation fits, reconciles to $0.02,
    // then the second $0.01 reservation ($0.02 + $0.01 = $0.03 > $0.025) MUST
    // be blocked before hitting the network!
    db.write(|tx| {
        settings_ai::set_setting(tx, DAILY_BUDGET_KEY, "0.025")
            .map_err(|_| rusqlite::Error::InvalidQuery)
    })
    .expect("set cap");

    let enforcer = Arc::new(BudgetEnforcer::new(Arc::clone(&db)));
    let openrouter_profile = AiProfile {
        id: "openrouter".into(),
        name: "OpenRouter".into(),
        base_url: base,
        api_style: ApiStyle::Chat,
        is_local: false,
        preset: ProfilePreset::Openrouter,
        managed: false,
    };
    let provider = ChatCompletionsProvider::new(
        openrouter_profile,
        None,
        LocalOnlyGate::new(Arc::new(AtomicBool::new(false))),
    )
    .expect("provider")
    .with_budget(Arc::clone(&enforcer));

    let req = LlmRequest::single("openai/gpt-test", "sys", "hello");
    let ctx = DispatchContext::plain(TargetLocality::Local);
    let cancel = CancellationToken::new();

    // First call succeeds and reconciles actual cost ($0.02) into ai_usage_log.
    let res = provider
        .complete_request(&req, ctx, &cancel)
        .await
        .expect("first call under budget");
    assert_eq!(res.text, "ok");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    let today = today_key(chrono::Local::now());
    let summary = db
        .read(|conn| usage_summary(conn, &today).map_err(|_| rusqlite::Error::InvalidQuery))
        .expect("summary");
    assert!((summary.today_cost_usd - 0.02).abs() < 1e-9);

    // Second call exceeds cap → blocked BEFORE hitting HTTP server!
    let res2 = provider.complete_request(&req, ctx, &cancel).await;
    assert!(
        matches!(res2, Err(ProviderError::PolicyDenied(_))),
        "over-budget request must be denied, got {res2:?}"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "over-budget request MUST send 0 additional HTTP requests"
    );

    server.abort();
}

#[tokio::test]
async fn p1_10_failed_openrouter_request_releases_budget_hold() {
    let (base, hits, server) = spawn_counting_http_server(500, r#"{"error":"boom"}"#).await;

    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    // Cap = $0.015: only one $0.01 reservation fits at a time.
    db.write(|tx| {
        settings_ai::set_setting(tx, DAILY_BUDGET_KEY, "0.015")
            .map_err(|_| rusqlite::Error::InvalidQuery)
    })
    .expect("set cap");
    let enforcer = Arc::new(BudgetEnforcer::new(Arc::clone(&db)));
    let profile = AiProfile {
        id: "openrouter".into(),
        name: "OpenRouter".into(),
        base_url: base,
        api_style: ApiStyle::Chat,
        is_local: false,
        preset: ProfilePreset::Openrouter,
        managed: false,
    };
    let provider = ChatCompletionsProvider::new(
        profile,
        None,
        LocalOnlyGate::new(Arc::new(AtomicBool::new(false))),
    )
    .expect("provider")
    .with_budget(Arc::clone(&enforcer));

    let req = LlmRequest::single("openai/gpt-test", "sys", "hello");
    let ctx = DispatchContext::plain(TargetLocality::Local);
    let cancel = CancellationToken::new();

    // First call gets HTTP 500 → reservation drops and releases hold!
    assert!(matches!(
        provider.complete_request(&req, ctx, &cancel).await,
        Err(ProviderError::Http { status: 500, .. })
    ));
    // Second call is NOT blocked by a leaked hold — it reaches the server too!
    assert!(matches!(
        provider.complete_request(&req, ctx, &cancel).await,
        Err(ProviderError::Http { status: 500, .. })
    ));
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    server.abort();
}

#[test]
fn p1_10_profile_registry_queues_and_sweeps_failed_vault_deletes() {
    struct ToggleRemoveVault {
        inner: MemoryVault,
        fail_remove: AtomicBool,
    }
    impl SecretVault for ToggleRemoveVault {
        fn get(&self, label: &str) -> Result<Option<Secret>, VaultError> {
            self.inner.get(label)
        }
        fn put(&self, label: &str, value: Secret) -> Result<(), VaultError> {
            self.inner.put(label, value)
        }
        fn remove(&self, label: &str) -> Result<(), VaultError> {
            if self.fail_remove.load(Ordering::SeqCst) {
                return Err(VaultError);
            }
            self.inner.remove(label)
        }
    }

    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let vault = Arc::new(ToggleRemoveVault {
        inner: MemoryVault::default(),
        fail_remove: AtomicBool::new(false),
    });
    let registry = ProfileRegistry::new(
        Arc::clone(&db),
        vault.clone(),
        Arc::new(AtomicBool::new(false)),
    );

    let profile = registry
        .create_profile(&ProfileInput {
            name: "Cloud".into(),
            base_url: "https://api.example.invalid/v1".into(),
            api_style: ApiStyle::Chat,
            is_local: false,
        })
        .expect("create");
    registry
        .set_profile_key(&profile.id, "sk-old-secret")
        .expect("set key");
    let old_label = ferripost_ai::providers::registry::profile_secret_key(
        &ferripost_ai::providers::registry::AiProfileLike::from(&profile),
    );

    // Simulate transient Keychain failure during URL change.
    vault.fail_remove.store(true, Ordering::SeqCst);
    registry
        .update_profile(
            &profile.id,
            &ProfilePatch {
                base_url: Some("https://other.example.invalid/v1".into()),
                ..ProfilePatch::default()
            },
        )
        .expect("update succeeds while queuing pending cleanup");
    assert!(
        vault.get(&old_label).expect("get").is_some(),
        "still in vault while vault.remove failed"
    );

    // Vault recovers → sweep cleans up the orphaned key!
    vault.fail_remove.store(false, Ordering::SeqCst);
    let swept = registry.sweep_pending_vault_deletes().expect("sweep");
    assert_eq!(swept, 1);
    assert!(
        vault.get(&old_label).expect("get").is_none(),
        "pending vault delete swept cleanly"
    );
}

#[tokio::test]
async fn openrouter_without_budget_never_reaches_transport() {
    let (base_url, hits, server) = spawn_counting_http_server(200, "{}").await;
    let profile = AiProfile {
        id: "openrouter".into(),
        name: "OpenRouter".into(),
        base_url,
        api_style: ApiStyle::Chat,
        is_local: true,
        preset: ProfilePreset::Openrouter,
        managed: false,
    };
    let gate = LocalOnlyGate::new(Arc::new(AtomicBool::new(false)));
    let chat = ChatCompletionsProvider::new(profile.clone(), None, gate.clone()).expect("chat");
    let responses = ResponsesProvider::new(profile, None, gate).expect("responses");
    let req = LlmRequest::single("model", "system", "test");
    let ctx = DispatchContext::plain(TargetLocality::Local);
    let cancel = CancellationToken::new();
    for result in [
        chat.complete_request(&req, ctx, &cancel).await,
        chat.stream_request(&req, ctx, &mut |_| {}, &cancel).await,
        responses.complete_request(&req, ctx, &cancel).await,
        responses
            .stream_request(&req, ctx, &mut |_| {}, &cancel)
            .await,
    ] {
        assert!(matches!(result, Err(ProviderError::PolicyDenied(_))));
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
}
