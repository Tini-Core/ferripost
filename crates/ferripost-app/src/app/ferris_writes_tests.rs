//! Ferris writes in new mail, replies and follow-ups, with a synthetic model
//! server on this computer.

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use ferripost_ai::providers::ApiStyle;
use ferripost_ai::providers::registry::ProfileInput;
use ferripost_db::DbHandle;
use gpui::{Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

use super::background;
use super::ferris_writes::Desk;
use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::composer::{Composer as _, FerrisBar, ReplyMode, RichDocument, RichEditorView};
use crate::shell::{Shell, ShellView};

/// Answers every request with the next prepared text.
pub(super) struct Model {
    pub(super) prompts: Receiver<String>,
    pub(super) answers: Sender<&'static str>,
}

fn serve(listener: std::net::TcpListener) -> Model {
    let (prompt_tx, prompts) = channel();
    let (answers, answer_rx) = channel::<&str>();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { return };
            let mut reader = BufReader::new(&socket);
            let mut length = 0;
            let mut first = String::new();
            reader.read_line(&mut first).expect("request");
            // The app also looks which models there are and what they can do.
            if !first.starts_with("POST") || first.contains("/api/show") {
                let _ = write!(
                    socket,
                    "HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = size.trim().parse().expect("length");
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("body");
            let prompt = String::from_utf8(body).expect("text");
            let streamed = prompt.contains("\"stream\":true");
            let _ = prompt_tx.send(prompt);
            let Ok(answer) = answer_rx.recv() else { return };
            let (kind, body) = if streamed {
                let delta = serde_json::json!({"choices": [{"delta": {"content": answer}}]});
                let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
                ("text/event-stream", body)
            } else {
                let whole = serde_json::json!({"choices": [{"message": {"content": answer}}]});
                ("application/json", whole.to_string())
            };
            // The app may have hung up already.
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    Model { prompts, answers }
}

pub(super) struct Fixture {
    pub(super) shell: Entity<Shell>,
    pub(super) db: std::sync::Arc<DbHandle>,
    pub(super) model: Model,
    _runtime: std::sync::Arc<tokio::runtime::Runtime>,
    _dir: TempDir,
}

pub(super) fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let runtime = background::build_tokio_runtime().expect("runtime");
    services.set_tokio(runtime.handle().clone());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base_url = format!("http://{}/v1", listener.local_addr().expect("address"));
    let profile = services
        .ai_registry()
        .create_profile(&ProfileInput {
            name: "test-model".into(),
            base_url,
            api_style: ApiStyle::Chat,
            is_local: true,
        })
        .expect("profile");
    db.write(|tx| {
        ferripost_db::repos::set_setting(tx, "ai.draftProfile", &profile.id)
            .and_then(|()| ferripost_db::repos::set_setting(tx, "ai.draftModel", "test-model"))
    })
    .expect("assign model");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let fixture = Fixture {
        shell,
        db,
        model: serve(listener),
        _runtime: runtime,
        _dir: dir,
    };
    (fixture, cx)
}

fn text(editor: &Entity<RichEditorView>, cx: &mut VisualTestContext) -> String {
    editor.read_with(cx, |editor, _| editor.document().to_plain_text().to_owned())
}

fn wait(bar: &Entity<FerrisBar>, cx: &mut VisualTestContext) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if !bar.read_with(cx, |bar, _| bar.is_busy()) {
            return;
        }
        assert!(Instant::now() < deadline, "Ferris never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn ferris_answers_the_open_conversation(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    let (bar, editor) = fixture.shell.update(cx, |shell, cx| {
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("reply");
        let card = card.read(cx);
        (card.ferris_bar(), card.editor())
    });
    bar.update(cx, |bar, cx| {
        bar.set_note("say yes", cx);
        bar.ask(cx);
    });
    fixture.model.answers.send("Ja, gerne.\n").expect("model");
    wait(&bar, cx);
    assert_eq!(text(&editor, cx), "Ja, gerne.");
    let prompt = fixture.model.prompts.recv().expect("prompt");
    assert!(prompt.contains("say yes"));
    assert!(prompt.contains("friend@example.invalid"));

    bar.update(cx, |bar, cx| bar.undo(cx));
    assert_eq!(text(&editor, cx), "");

    // Esc stops, and what the user wrote is back.
    editor.update(cx, |editor, cx| {
        editor.set_document(RichDocument::from_plain_text("Mein Text"), cx);
    });
    bar.update(cx, |bar, cx| bar.redraft(cx));
    cx.run_until_parked();
    assert!(bar.read_with(cx, |bar, _| bar.is_busy()));
    fixture.shell.update(cx, |shell, cx| {
        assert!(shell.stop_ferris_or_dictation(cx));
        assert!(!shell.stop_ferris_or_dictation(cx));
    });
    assert_eq!(text(&editor, cx), "Mein Text");
}

#[gpui::test]
fn new_mail_gets_text_and_a_subject(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    let sheet = fixture.shell.update(cx, |shell, cx| {
        shell.new_compose(cx);
        shell.compose_sheet.clone()
    });
    let (bar, editor) = sheet.read_with(cx, |sheet, _| (sheet.ferris_bar(), sheet.editor()));
    bar.update(cx, |bar, cx| {
        bar.set_note("invite Jan", cx);
        bar.ask(cx);
    });
    let answer = "SUBJECT: Einladung\n---\nKommst du?";
    fixture.model.answers.send(answer).expect("model");
    wait(&bar, cx);
    assert_eq!(text(&editor, cx), "Kommst du?");
    sheet.read_with(cx, |sheet, _| assert_eq!(sheet.subject(), "Einladung"));

    // Another try has a subject now, so the model writes only the text.
    let _ = fixture.model.prompts.recv();
    bar.update(cx, |bar, cx| bar.try_again(cx));
    fixture.model.answers.send("Komm doch!").expect("model");
    wait(&bar, cx);
    assert_eq!(text(&editor, cx), "Komm doch!");
    let prompt = fixture.model.prompts.recv().expect("prompt");
    assert!(prompt.contains("Subject (given): Einladung"));
}

#[gpui::test]
fn a_follow_up_is_kept_and_errors_change_nothing(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    let id = fixture
        .db
        .write(|tx| {
            tx.execute_batch(
                "INSERT INTO folders(id,account_id,path,special_use) VALUES(50,1,'Sent','\\Sent');
                 INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_addr,
                                      to_json,date)
                 VALUES(50,1,50,1,'sent','Offer','synthetic@example.invalid',
                        '[{\"address\":\"jan@example.invalid\"}]',1000);
                 INSERT INTO followups(message_id,thread_key,state)
                 VALUES(50,'sent','waiting');",
            )?;
            Ok(50_i64)
        })
        .expect("follow-up");
    let (bar, editor) = fixture.shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Waiting, cx);
        shell.open_waiting_item(&id.to_string(), cx);
        let sheet = shell.waiting_sheet.read(cx);
        (sheet.ferris_bar(), sheet.editor())
    });
    cx.run_until_parked();
    bar.update(cx, |bar, cx| bar.redraft(cx));
    fixture
        .model
        .answers
        .send("Kurze Erinnerung")
        .expect("model");
    wait(&bar, cx);
    assert_eq!(text(&editor, cx), "Kurze Erinnerung");
    let saved: String = fixture
        .db
        .read(|conn| Ok(conn.query_row("SELECT nudge_draft FROM followups", [], |row| row.get(0))?))
        .expect("saved");
    assert_eq!(saved, "Kurze Erinnerung");

    bar.update(cx, |bar, cx| bar.ask(cx));
    fixture.model.answers.send(" ").expect("model");
    wait(&bar, cx);
    assert_eq!(text(&editor, cx), "Kurze Erinnerung");
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-bar-error").is_some());
}

/// ⌘J goes to the note and opens the reply for it when there is none.
#[gpui::test]
fn the_shortcut_opens_the_reply_with_the_note(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    fixture.shell.update(cx, |shell, cx| {
        shell.open_from_list("thread-1".to_owned(), cx);
        shell.focus_ferris_note(cx);
    });
    cx.run_until_parked();
    let bar = fixture.shell.update(cx, |shell, cx| {
        assert_eq!(shell.drafts.reply_thread(), Some("thread-1"));
        shell.handle_ferris_bar(Desk::Reply, &crate::composer::FerrisBarEvent::Stopped, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("reply");
        card.read(cx).ferris_bar()
    });
    let focus = bar.read_with(cx, |bar, _| bar.focus_handle());
    assert!(cx.update(|window, _| focus.is_focused(window)));
}

/// What the user types is saved after a short pause, in every composer.
#[gpui::test]
fn drafts_are_saved_while_typing(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    let saved = |key: &str| {
        let draft = fixture
            .db
            .read_err(|conn| ferripost_db::repos::get_draft(conn, key))
            .expect("read");
        draft.map(|draft| draft.text)
    };
    fixture.shell.update(cx, |shell, cx| {
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("reply");
        let editor = card.read(cx).editor();
        editor.update(cx, |editor, cx| editor.insert_text("Half a", cx));
    });
    cx.run_until_parked();
    assert_eq!(saved("thread-1"), None);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(saved("thread-1").as_deref(), Some("Half a"));

    fixture.shell.update(cx, |shell, cx| {
        shell.new_compose(cx);
        let editor = shell.compose_sheet.read(cx).editor();
        editor.update(cx, |editor, cx| editor.insert_text("New", cx));
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(saved("new").as_deref(), Some("New"));
}

#[gpui::test]
fn ferris_does_not_go_on_writing_in_the_mail_of_a_clicked_link(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    let (bar, editor) = fixture.shell.update(cx, |shell, cx| {
        shell.new_compose(cx);
        let sheet = shell.compose_sheet.read(cx);
        (sheet.ferris_bar(), sheet.editor())
    });
    editor.update(cx, |editor, cx| {
        editor.set_document(RichDocument::from_plain_text("my own words"), cx);
    });
    bar.update(cx, |bar, cx| {
        bar.set_note("polish this", cx);
        bar.ask(cx);
    });
    cx.run_until_parked();
    fixture
        .model
        .prompts
        .recv_timeout(Duration::from_secs(5))
        .expect("prompt");
    cx.update(|_, cx| super::mailto::open(vec!["mailto:ada@x.example?body=Hi".to_owned()], cx));
    cx.run_until_parked();
    fixture
        .shell
        .update(cx, |shell, cx| shell.open_waiting_mail_links(cx));
    fixture.model.answers.send("a late answer").expect("answer");
    wait(&bar, cx);
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "Hi");
    let drafts = fixture
        .db
        .read_err(ferripost_db::repos::list_drafts)
        .expect("drafts");
    let mut texts: Vec<_> = drafts.into_iter().map(|draft| draft.text).collect();
    texts.sort();
    assert_eq!(texts, ["Hi", "my own words"]);
}
