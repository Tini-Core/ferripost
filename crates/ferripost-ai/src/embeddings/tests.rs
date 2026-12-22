use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ferripost_core::AppError;
use ferripost_db::DbHandle;
use ferripost_search::QueryEmbedder;
use rusqlite::params;

use super::indexer::{clean_for_embedding, passage_text};
use super::model::mean;
use super::*;

/// Gives every text a vector that shows its length, and remembers the texts.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Vec<String>>>>);

impl Embedder for Recorder {
    fn embed(&self, kind: TextKind, texts: Vec<String>) -> ServiceFuture<'_, Vec<Vector>> {
        assert_eq!(kind, TextKind::Passage);
        let vectors = texts
            .iter()
            .map(|text| Box::new([text.len() as f32; EMBEDDING_DIMENSIONS]))
            .collect();
        self.0.lock().expect("texts").push(texts);
        Box::pin(async move { Ok(vectors) })
    }
}

/// A tiny model whose vectors count words, in the place of the real one.
fn fixture_model() -> SearchModel {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/search-model");
    SearchModel::new(ModelFiles { dir })
}

fn similarity(a: &Vector, b: &Vector) -> f32 {
    a.iter().zip(b.iter()).map(|(a, b)| a * b).sum()
}

#[test]
fn the_mean_leaves_padding_out() {
    let mut states = vec![0.0; 2 * EMBEDDING_DIMENSIONS];
    states[0] = 3.0;
    states[1] = 4.0;
    states[EMBEDDING_DIMENSIONS] = 100.0;
    let vector = mean(&states, &[1, 0]);
    assert!((vector[0] - 0.6).abs() < 1e-6 && (vector[1] - 0.8).abs() < 1e-6);
}

#[tokio::test]
async fn the_model_answers_in_order_whatever_shares_a_batch() {
    let model = fixture_model();
    let texts = ["the invoice", "garden of the holiday roof"].map(str::to_owned);
    let together = model
        .embed(TextKind::Passage, texts.to_vec())
        .await
        .expect("both");
    let alone = model
        .embed(TextKind::Passage, vec![texts[0].clone()])
        .await
        .expect("one");
    assert!((similarity(&together[0], &alone[0]) - 1.0).abs() < 1e-5);
    let question = QueryEmbedder::embed_query(&model, "invoice")
        .await
        .expect("question");
    let question = Box::new(<[f32; EMBEDDING_DIMENSIONS]>::try_from(question).expect("size"));
    assert!(similarity(&question, &together[0]) > similarity(&question, &together[1]));
}

#[tokio::test]
async fn without_the_model_there_is_no_vector_and_no_error() {
    let model = SearchModel::new(ModelFiles::new(Path::new("/nonexistent")));
    let vector = QueryEmbedder::embed_query(&model, "invoice").await;
    assert_eq!(vector.expect("no error"), Vec::<f32>::new());
    let refused = model.embed(TextKind::Passage, vec!["invoice".to_owned()]);
    assert!(matches!(refused.await, Err(AppError::Unavailable)));
}

#[test]
fn clean_for_embedding_removes_noise() {
    let text = "See [image:photo.png] https://example.com/x (  ) ---- bold == text";
    assert_eq!(clean_for_embedding(text), "See bold == text");
}

#[test]
fn passage_text_names_sender_and_attachments() {
    let text = passage_text(
        Some("Betreff"),
        Some("Anna"),
        Some("anna@example.invalid"),
        "Body https://spam.example",
        Some("a.pdf b.png"),
    );
    assert_eq!(text, "Betreff\nVon: Anna\nBody\nAnhaenge: a.pdf b.png");
    let text = passage_text(None, None, Some("bob@example.invalid"), "x", None);
    assert_eq!(text, "\nVon: bob@example.invalid\nx");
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
                    "INSERT INTO folders(account_id,path,special_use) VALUES(1,'INBOX','\\Inbox')",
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
                        "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,from_name,body_state)
                         VALUES(1,1,(SELECT coalesce(max(uid),0)+1 FROM messages WHERE folder_id=1),?1,?2,'sender@example.invalid','Sender','full') RETURNING id",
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

async fn index_all(fixture: &Fixture) -> (usize, Vec<Vec<String>>) {
    let recorder = Recorder::default();
    let indexer = EmbeddingIndexer::new(Arc::clone(&fixture.db), recorder.clone());
    let mut total = 0;
    loop {
        match indexer.run_batch().await.expect("batch") {
            0 => break,
            done => total += done,
        }
    }
    let texts = recorder.0.lock().expect("texts").clone();
    (total, texts)
}

#[tokio::test]
async fn new_and_changed_mail_gets_a_vector() {
    let fixture = Fixture::new();
    let message = fixture.seed_message("Wintergarten", "Der Wintergarten wird gebaut.");
    assert_eq!(index_all(&fixture).await.0, 1);
    let counts = || fixture.db.read(index_counts).expect("counts");
    assert_eq!((counts().eligible, counts().indexed), (1, 1));
    let bytes: Vec<u8> = fixture
        .db
        .read(|conn| conn.query_row("SELECT embedding FROM message_vecs", [], |row| row.get(0)))
        .expect("vector");
    assert_eq!(bytes.len(), EMBEDDING_DIMENSIONS * 4);

    fixture
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE message_bodies SET text_plain = NULL, html_raw = '<p>Neu</p>'
                 WHERE message_id = ?1",
                [message],
            )?;
            ferripost_db::repos::messages::refresh_message_search_index(tx, message).map_err(db_err)
        })
        .expect("update");
    assert_eq!(counts().indexed, 0);
    let (done, texts) = index_all(&fixture).await;
    assert_eq!(done, 1);
    // A mail without plain text counts with the text of its HTML.
    assert!(texts[0][0].ends_with("\nNeu"));
}

#[tokio::test]
async fn small_batches_with_the_newest_mail_first() {
    let fixture = Fixture::new();
    for day in 0..10 {
        let id = fixture.seed_message(&format!("Tag {day}"), "Text");
        let date = |tx: &rusqlite::Connection| {
            tx.execute("UPDATE messages SET date = ?1 WHERE id = ?2", [day, id])
        };
        fixture.db.write(|tx| date(tx)).expect("date");
    }
    let (done, texts) = index_all(&fixture).await;
    assert_eq!(done, 10);
    assert_eq!(texts.iter().map(Vec::len).collect::<Vec<_>>(), [8, 2]);
    assert!(texts[0][0].starts_with("Tag 9"));
}

#[tokio::test]
async fn mail_the_ai_may_not_read_does_not_hold_up_the_rest() {
    let fixture = Fixture::new();
    fixture.seed_message("Offen", "Text");
    // More than one batch, and newer.
    for number in 0..9 {
        let id = fixture.seed_message(&format!("Geheim {number}"), "Text");
        fixture
            .db
            .write(|tx| {
                tx.execute("UPDATE messages SET date = 5 WHERE id = ?1", [id])?;
                tx.execute(
                    "INSERT INTO message_security(message_id, format, encrypted, checked_at)
                     VALUES (?1, 'pgp', 1, 0)",
                    [id],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO settings(key, value) VALUES ('pgp.aiPolicy', 'off')",
                    [],
                )
            })
            .expect("protect");
    }
    let (done, texts) = index_all(&fixture).await;
    assert_eq!(done, 1);
    assert!(texts[0][0].starts_with("Offen"));
}

/// Fetches about 300 MB; the CI runs it once on a real Mac.
#[tokio::test]
#[ignore = "downloads the real model"]
async fn the_real_model_finds_meaning_across_languages() {
    let dir = std::env::var_os("FERRIPOST_MODEL_DIR").map(PathBuf::from);
    let files = ModelFiles::new(&dir.expect("FERRIPOST_MODEL_DIR"));
    if !files.is_cached() {
        files.download().await.expect("download");
    }
    let model = SearchModel::new(files);
    let passages = [
        "Your invoice for the kitchen renovation is attached.",
        "Der Flug nach Lissabon startet am Freitag um neun Uhr.",
        "The football match was cancelled because of rain.",
    ];
    let passages = model
        .embed(TextKind::Passage, passages.map(str::to_owned).to_vec())
        .await
        .expect("passages");
    for (question, expected) in [
        ("Was kostet der Umbau der Küche?", 0),
        ("when do we fly to Portugal", 1),
        ("Spiel abgesagt", 2),
    ] {
        let vectors = model.embed(TextKind::Query, vec![question.to_owned()]);
        let question_vector = &vectors.await.expect("question")[0];
        let best = (0..passages.len())
            .max_by(|a, b| {
                similarity(question_vector, &passages[*a])
                    .total_cmp(&similarity(question_vector, &passages[*b]))
            })
            .expect("best");
        assert_eq!(best, expected, "{question}");
    }
}
