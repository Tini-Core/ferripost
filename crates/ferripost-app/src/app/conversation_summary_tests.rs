//! "Summarize thread" from the click to the finished summary, with a synthetic
//! model server on this computer.

use std::time::{Duration, Instant};

use ferripost_core::i18n::StringKey;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

use super::ferris_writes_tests::{Fixture, fixture};
use crate::reader::SummaryView;

const ANSWER: &str = r#"{"gist": "Anna plans the booklet.",
  "decided": [{"text": "500 pieces.", "email": 2}],
  "open": [],
  "expected_of_user": [{"text": "Send the address.", "email": 1, "due": "2026-12-24"}]}"#;

/// Texts for the two emails of "thread-1", a long third one, and "thread-2".
fn prepare(fixture: &Fixture) {
    fixture
        .db
        .write(|tx| {
            Ok(tx.execute_batch(
                "UPDATE messages SET body_state = 'full';
                 INSERT INTO message_bodies(message_id,text_plain)
                 SELECT id, 'Shall we order 500?' FROM messages;
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date,
                                      body_state)
                 SELECT account_id, folder_id, 80, 'thread-2', 'Lunch', from_addr, 500, 'full'
                 FROM messages LIMIT 1;",
            )?)
        })
        .expect("texts");
    add_mail(fixture, 90);
}

/// Another long email in "thread-1".
fn add_mail(fixture: &Fixture, uid: i64) {
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_name,
                                      from_addr,date,body_state,seen)
                 SELECT account_id, folder_id, ?1, thread_key, subject, 'Anna',
                        'anna@example.invalid', 1000 + ?1 * 60000, 'full', 1
                 FROM messages WHERE thread_key = 'thread-1' ORDER BY id LIMIT 1",
                [uid],
            )?;
            let text = "500 pieces are fine.\n".repeat(80);
            Ok(tx.execute(
                "INSERT INTO message_bodies(message_id,text_plain) VALUES(last_insert_rowid(),?1)",
                [text],
            )?)
        })
        .expect("mail");
}

fn summary(fixture: &Fixture, cx: &mut VisualTestContext) -> Option<SummaryView> {
    fixture.shell.read_with(cx, |shell, cx| {
        shell.email_sheet.read(cx).summary().cloned()
    })
}

fn wait(fixture: &Fixture, cx: &mut VisualTestContext) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if summary(fixture, cx) != Some(SummaryView::Reading) {
            return;
        }
        assert!(Instant::now() < deadline, "Ferris never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn open(fixture: &Fixture, cx: &mut VisualTestContext, thread: &str) {
    fixture.shell.update(cx, |shell, cx| {
        shell.open_from_list(thread.to_owned(), cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_click_summarizes_the_conversation(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    prepare(&fixture);
    open(&fixture, cx, "thread-1");
    click("email-sheet-summarize", cx);
    assert!(cx.debug_bounds("summary-reading").is_some());

    // It goes on while the user looks at another email.
    open(&fixture, cx, "thread-2");
    assert_eq!(summary(&fixture, cx), None);
    fixture.model.answers.send(ANSWER).expect("model");
    let prompt = fixture.model.prompts.recv().expect("prompt");
    assert!(prompt.contains("Email 3 of 3") && prompt.contains("500 pieces"));
    open(&fixture, cx, "thread-1");
    wait(&fixture, cx);
    let Some(SummaryView::Ready { summary: ready, .. }) = summary(&fixture, cx) else {
        panic!("a summary");
    };
    assert_eq!(ready.gist, "Anna plans the booklet.");
    assert!(cx.debug_bounds("summary-expected").is_some());

    // The older email is far below. Its link brings it to the top.
    let messages = |cx: &mut VisualTestContext| {
        let sheet = fixture
            .shell
            .read_with(cx, |shell, _| shell.email_sheet.clone());
        sheet.read_with(cx, |sheet, _| sheet.scroll_offset())
    };
    assert_eq!(messages(cx), gpui::px(0.));
    click("summary-source-expected-0", cx);
    assert!(messages(cx) < gpui::px(-300.));

    // Asking again shows what is there, without another question.
    fixture
        .shell
        .update(cx, |shell, cx| shell.summarize("thread-1", cx));
    cx.run_until_parked();
    assert_eq!(messages(cx), gpui::px(0.));
    assert!(fixture.model.prompts.try_recv().is_err());

    click("summary-close", cx);
    assert_eq!(summary(&fixture, cx), None);
    assert!(cx.debug_bounds("email-sheet-summarize").is_some());
}

#[gpui::test]
fn a_new_email_makes_the_summary_outdated(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    prepare(&fixture);
    open(&fixture, cx, "thread-1");
    fixture.model.answers.send(ANSWER).expect("model");
    cx.simulate_keystrokes("shift-s");
    wait(&fixture, cx);
    assert!(matches!(
        summary(&fixture, cx),
        Some(SummaryView::Ready {
            outdated: false,
            ..
        })
    ));
    let _ = fixture.model.prompts.recv();

    add_mail(&fixture, 91);
    open(&fixture, cx, "thread-1");
    assert!(cx.debug_bounds("summary-outdated").is_some());
    fixture.model.answers.send(ANSWER).expect("model");
    click("summary-again", cx);
    wait(&fixture, cx);
    let prompt = fixture.model.prompts.recv().expect("prompt");
    assert!(prompt.contains("Email 4 of 4"));
    assert!(matches!(
        summary(&fixture, cx),
        Some(SummaryView::Ready {
            outdated: false,
            ..
        })
    ));
}

#[gpui::test]
fn a_failure_is_said_and_can_be_repeated(cx: &mut TestAppContext) {
    let (fixture, cx) = fixture(cx);
    prepare(&fixture);
    open(&fixture, cx, "thread-1");
    for _ in 0..2 {
        fixture.model.answers.send("no idea").expect("model");
    }
    cx.simulate_keystrokes("shift-s");
    wait(&fixture, cx);
    assert_eq!(
        summary(&fixture, cx),
        Some(SummaryView::Failed(StringKey::SummaryFailed))
    );
    fixture.model.answers.send(ANSWER).expect("model");
    click("summary-again", cx);
    wait(&fixture, cx);
    assert!(matches!(
        summary(&fixture, cx),
        Some(SummaryView::Ready { .. })
    ));
}
