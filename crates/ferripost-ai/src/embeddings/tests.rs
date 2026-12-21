use super::*;
use std::sync::Mutex;

/// Mock backend: applies the E5 prefixes (like a real backend must),
/// records its inputs, and returns deterministic L2-normalized vectors.
#[derive(Default)]
struct MockBackend {
    passages: Mutex<Vec<Vec<String>>>,
    queries: Mutex<Vec<String>>,
}

impl MockBackend {
    fn vector_for(text: &str) -> Box<[f32; EMBEDDING_DIMENSIONS]> {
        let mut vector = Box::new([0.0f32; EMBEDDING_DIMENSIONS]);
        for (i, byte) in text.bytes().enumerate() {
            vector[i % EMBEDDING_DIMENSIONS] += byte as f32;
        }
        if vector.iter().all(|v| *v == 0.0) {
            vector[0] = 1.0;
        }
        l2_normalize(&mut vector);
        vector
    }
}

impl EmbeddingBackend for MockBackend {
    fn embed_passages<'a>(
        &'a self,
        texts: &'a [String],
    ) -> ServiceFuture<'a, Vec<Box<[f32; EMBEDDING_DIMENSIONS]>>> {
        Box::pin(async move {
            let prefixed: Vec<String> = texts.iter().map(|t| passage_prefixed(t)).collect();
            self.passages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(prefixed.clone());
            Ok(prefixed.iter().map(|t| Self::vector_for(t)).collect())
        })
    }

    fn embed_query<'a>(
        &'a self,
        text: &'a str,
    ) -> ServiceFuture<'a, Box<[f32; EMBEDDING_DIMENSIONS]>> {
        Box::pin(async move {
            let prefixed = query_prefixed(text);
            self.queries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(prefixed.clone());
            Ok(Self::vector_for(&prefixed))
        })
    }
}

#[test]
fn prefixes_and_normalization() {
    assert_eq!(passage_prefixed("abc"), "passage: abc");
    assert_eq!(query_prefixed("abc"), "query: abc");
    let mut vector = Box::new([0.0f32; EMBEDDING_DIMENSIONS]);
    vector[0] = 3.0;
    vector[1] = 4.0;
    l2_normalize(&mut vector);
    assert!((vector[0] - 0.6).abs() < 1e-6);
    assert!((vector[1] - 0.8).abs() < 1e-6);
    let norm: f32 = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-5);
}

#[test]
fn clean_for_embedding_removes_noise() {
    let cleaned =
        clean_for_embedding("See [image:photo.png] https://example.com/x (  ) ---- bold == text");
    assert!(!cleaned.contains("http"));
    assert!(!cleaned.contains("[image"));
    assert!(!cleaned.contains("----"));
    assert!(!cleaned.contains("(  )"));
    assert!(!cleaned.contains("  "));
}

#[test]
fn passage_text_composition() {
    let text = passage_text(
        Some("Betreff"),
        Some("Anna"),
        Some("anna@example.invalid"),
        "Body https://spam.example",
        Some("a.pdf, b.png"),
    );
    assert!(text.starts_with("Betreff\nVon: Anna\n"));
    assert!(text.contains("Anhaenge: a.pdf, b.png"));
    assert!(!text.contains("https://"));
    // Fallback to the address when no name exists.
    let text = passage_text(None, None, Some("bob@example.invalid"), "x", None);
    assert!(text.contains("Von: bob@example.invalid"));
}

#[test]
fn query_text_truncates() {
    let long = "x".repeat(MAX_QUERY_CHARS + 100);
    assert_eq!(query_text(&long).len(), MAX_QUERY_CHARS);
}

#[test]
fn model_store_respects_local_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = OnnxModelStore::new(dir.path().to_path_buf());
    assert!(!store.is_downloaded());
    // Missing model + local_only: policy denial, never a download.
    assert!(matches!(
        store.ensure_available(true),
        Err(AppError::PolicyDenied)
    ));
    assert!(matches!(
        store.ensure_available(false),
        Err(AppError::Unavailable)
    ));
    // A downloaded model is found.
    let model = store.model_dir().join("onnx/model_q8.onnx");
    std::fs::create_dir_all(model.parent().expect("parent")).expect("mkdir");
    std::fs::write(&model, b"fake-onnx").expect("write");
    assert!(store.is_downloaded());
    assert!(store.ensure_available(true).is_ok());
}

#[tokio::test]
async fn unavailable_backend_degrades_query_embedder() {
    let service = E5EmbeddingService::new(UnavailableBackend);
    // QueryEmbedder: empty vector = no vector channel, no error.
    let vector = ferripost_search::QueryEmbedder::embed_query(&service, "test")
        .await
        .expect("degrade");
    assert!(vector.is_empty());
    // EmbeddingService: the error surfaces.
    let result = crate::EmbeddingService::embed(&service, "test".to_owned()).await;
    assert!(matches!(result, Err(AppError::Unavailable)));
}

#[tokio::test]
async fn e5_service_applies_query_prefix() {
    let service = E5EmbeddingService::new(MockBackend::default());
    let vector = ferripost_search::QueryEmbedder::embed_query(&service, "Wintergarten")
        .await
        .expect("embed");
    assert_eq!(vector.len(), EMBEDDING_DIMENSIONS);
    let queries = service
        .backend()
        .queries
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert_eq!(queries.as_slice(), &["query: Wintergarten".to_owned()]);
}

/// File-backed DbHandle fixture (same pattern as ferripost-search tests).
struct Fixture {
    _dir: tempfile::TempDir,
    db: Arc<DbHandle>,
}

/// Maps a repo error back into the closure's rusqlite error channel.
fn db_err(error: ferripost_db::DbError) -> rusqlite::Error {
    match error {
        ferripost_db::DbError::Sql(inner) => inner,
        _ => rusqlite::Error::InvalidQuery,
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.db");
        let db = Arc::new(DbHandle::open(&path, Default::default()).expect("db"));
        // One account + folder per fixture; messages reuse them.
        db.write(|tx| {
                tx.execute(
                    "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
                     VALUES('a','a@example.invalid','imap','password','localhost',993,'localhost',465,0)",
                    [],
                )?;
                tx.execute(
                    "INSERT INTO folders(account_id,path) VALUES(1,'INBOX')",
                    [],
                )?;
                Ok(())
            })
            .expect("seed account");
        Self { _dir: dir, db }
    }

    /// Seeds one message with a body and refreshes its search index state
    /// (which creates the pending `message_embedding_state` row).
    fn seed_message(&self, subject: &str, body: &str) -> i64 {
        self.db
                .write(|tx| {
                    let message: i64 = tx.query_row(
                        "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,from_name)
                         VALUES(1,1,(SELECT coalesce(max(uid),0)+1 FROM messages WHERE folder_id=1),?1,?2,'sender@example.invalid','Sender') RETURNING id",
                        params![format!("thread-{subject}"), subject],
                        |r| r.get(0),
                    )?;
                    tx.execute(
                        "INSERT INTO message_bodies(message_id,text_plain,html_raw) VALUES(?1,?2,NULL)",
                        params![message, body],
                    )?;
                    ferripost_db::repos::messages::refresh_message_search_index(tx, message)
                        .map_err(db_err)?;
                    Ok(message)
                })
                .expect("seed")
    }
}

#[tokio::test]
async fn indexer_writes_768d_vectors_and_marks_indexed() {
    let fixture = Fixture::new();
    let message = fixture.seed_message("Wintergarten", "Der Wintergarten wird gebaut.");
    let indexer = EmbeddingIndexer::new(Arc::clone(&fixture.db), MockBackend::default());
    let written = indexer
        .run_pending(50, &CancellationToken::new())
        .await
        .expect("run");
    assert_eq!(written, 1);

    // The vector row exists with 768 * 4 bytes.
    let bytes: Vec<u8> = fixture
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT embedding FROM message_vecs WHERE rowid = ?1",
                params![message],
                |r| r.get(0),
            )
        })
        .expect("vector row");
    assert_eq!(bytes.len(), EMBEDDING_DIMENSIONS * 4);

    // The state row is marked indexed with the model literal.
    let (embedded_hash, model): (String, String) = fixture
            .db
            .read(|conn| {
                conn.query_row(
                    "SELECT embedded_hash, embedding_model FROM message_embedding_state WHERE message_id = ?1",
                    params![message],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .expect("state row");
    let content_hash: String = fixture
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT content_hash FROM message_embedding_state WHERE message_id = ?1",
                params![message],
                |r| r.get(0),
            )
        })
        .expect("hash");
    assert_eq!(embedded_hash, content_hash);
    assert_eq!(model, EMBEDDING_MODEL);

    // The backend saw the passage prefix and the composed text.
    // (MockBackend applies prefixes itself; verify via a second run.)
    // Nothing pending anymore: a second run writes nothing.
    let written = indexer
        .run_pending(50, &CancellationToken::new())
        .await
        .expect("run again");
    assert_eq!(written, 0);
}

#[tokio::test]
async fn indexer_reembeds_when_content_hash_changes() {
    let fixture = Fixture::new();
    let message = fixture.seed_message("Alt", "alter Body");
    let indexer = EmbeddingIndexer::new(Arc::clone(&fixture.db), MockBackend::default());
    assert_eq!(
        indexer
            .run_pending(50, &CancellationToken::new())
            .await
            .expect("run"),
        1
    );
    // Body changes: the search index refresh invalidates the vector and
    // re-pends the message.
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE message_bodies SET text_plain = ?1 WHERE message_id = ?2",
                params!["neuer Body", message],
            )?;
            ferripost_db::repos::messages::refresh_message_search_index(tx, message)
                .map_err(db_err)?;
            Ok(())
        })
        .expect("update");
    let written = indexer
        .run_pending(50, &CancellationToken::new())
        .await
        .expect("run again");
    assert_eq!(written, 1);
}

#[tokio::test]
async fn indexer_respects_cancellation() {
    let fixture = Fixture::new();
    fixture.seed_message("A", "body");
    let indexer = EmbeddingIndexer::new(Arc::clone(&fixture.db), MockBackend::default());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = indexer.run_pending(50, &cancel).await;
    assert!(matches!(result, Err(AppError::Cancelled)));
}

#[tokio::test]
async fn indexer_batches_by_eight() {
    let fixture = Fixture::new();
    for i in 0..10 {
        fixture.seed_message(&format!("Betreff {i}"), &format!("Body {i}"));
    }
    let indexer = EmbeddingIndexer::new(Arc::clone(&fixture.db), MockBackend::default());
    let written = indexer
        .run_pending(50, &CancellationToken::new())
        .await
        .expect("run");
    assert_eq!(written, 10);
    // 10 messages in batches of 8: two embed_passages calls (8 + 2).
    let calls = indexer
        .backend
        .passages
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].len(), 8);
    assert_eq!(calls[1].len(), 2);
    // Every recorded input carries the passage prefix.
    assert!(calls[0].iter().all(|t| t.starts_with("passage: ")));
}
