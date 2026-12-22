//! Search by meaning from the stored mail to the result list.

use std::path::Path;

use ferripost_ai::embeddings::EMBEDDING_MODEL;
use gpui::TestAppContext;
use tokio_util::sync::CancellationToken;

use super::background::search_index::{fill_index, status};
use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::settings_ui::ModelState;

/// Puts the tiny model of the tests where the app keeps the real one.
fn install_model(root: &Path) {
    let from =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ferripost-ai/tests/fixtures/search-model");
    let to = root.join("models").join(EMBEDDING_MODEL);
    std::fs::create_dir_all(to.join("onnx")).expect("model folder");
    for file in ["tokenizer.json", "onnx/model_quantized.onnx"] {
        std::fs::copy(from.join(file), to.join(file)).expect("model file");
    }
}

#[gpui::test]
fn mail_is_found_by_meaning_once_the_model_is_there(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_, _, message) = seed_mail(&db).expect("seed");
    // Nothing for the search by words: these words are only in the index of meanings.
    db.write(|tx| {
        tx.execute(
            "UPDATE messages SET subject = 'x', from_addr = NULL, body_state = 'full' WHERE id = ?1",
            [message],
        )?;
        tx.execute(
            "INSERT INTO message_bodies(message_id, text_plain) VALUES (?1, 'the garden')
             ON CONFLICT(message_id) DO UPDATE SET text_plain = excluded.text_plain",
            [message],
        )?;
        ferripost_db::repos::refresh_message_search_index(tx, message)
            .map_err(ferripost_db::DbError::into_rusqlite)?;
        tx.execute("DELETE FROM messages_fts", [])
    })
    .expect("mail");
    assert_eq!(status(&services).state, ModelState::Missing);

    install_model(dir.path());
    let model = services.search_index.model().clone();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(fill_index(&services, model, &CancellationToken::new()))
        .expect("index");
    let shown = status(&services);
    assert_eq!(shown.state, ModelState::Ready);
    assert_eq!((shown.indexed, shown.eligible), (1, 1));

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.run_search("garden".to_owned(), cx));
    let search = shell.update(cx, |shell, _| shell.search_task.take());
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.executor().block_test(search.expect("a search runs"));
    let palette = shell.read_with(cx, |shell, _| shell.palette.clone());
    palette.read_with(cx, |palette, _| {
        assert_eq!(palette.hits.len(), 1);
        assert_eq!(palette.hits[0].thread_key, "thread-1");
    });
}
