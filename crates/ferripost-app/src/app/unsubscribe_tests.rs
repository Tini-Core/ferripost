//! Leaving a newsletter in the running shell, without a network.

use std::sync::Arc;

use ferripost_core::MailOutcome;
use ferripost_db::DbHandle;
use ferripost_db::repos::{OutboxRecord, OutboxState};
use ferripost_mail::outbox::SendOutcome;
use ferripost_mail::smtp::SendResult;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::params;
use tempfile::TempDir;

use super::*;
use crate::app::background::outbox::book_outcome;
use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
use crate::keyboard::EscapeCascade;

const PAGE: &str = "<https://news.example/leave?id=1>";
const MAIL: &str = "<mailto:leave@news.example?subject=out%201>, <https://news.example/leave?id=1>";

/// What the server is told to move.
const ARCHIVED: &str = "op_queue WHERE kind = 'move'";

struct Desk {
    _dir: TempDir,
    db: Arc<DbHandle>,
    shell: Entity<Shell>,
}

/// An inbox with an ordinary thread and three issues of a newsletter, the
/// latest of them open.
fn desk<'a>(
    header: &str,
    one_click: bool,
    cx: &'a mut TestAppContext,
) -> (Desk, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, folder, _) = seed_mail(&db).expect("seed");
    db.write(|tx| {
        for n in 1..=3 {
            tx.execute(
                "INSERT INTO messages(account_id, folder_id, uid, thread_key, subject, from_name,
                   from_addr, date, body_state, list_unsubscribe, list_unsubscribe_url,
                   list_unsubscribe_post)
                 VALUES(?1, ?2, 10 + ?3, 'issue-' || ?3, 'Issue ' || ?3, 'Field Notes',
                   'editor@news.example', 5000 + ?3, 'full', 1, ?4, ?5)",
                params![account, folder, n, header, one_click],
            )?;
        }
        Ok(())
    })
    .expect("issues");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.open_from_list("issue-3".to_owned(), cx)
    });
    cx.run_until_parked();
    let desk = Desk {
        _dir: dir,
        db,
        shell,
    };
    (desk, cx)
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

impl Desk {
    fn overlay(&self, cx: &VisualTestContext) -> Option<Overlay> {
        self.shell
            .read_with(cx, |shell, cx| shell.state.read(cx).overlay)
    }

    fn listed(&self, cx: &VisualTestContext) -> Vec<String> {
        self.shell.read_with(cx, |shell, cx| {
            let rows = &shell.inbox_list.read(cx).rows;
            rows.iter().map(|row| row.thread_key.clone()).collect()
        })
    }

    fn outbox(&self) -> Vec<OutboxRecord> {
        self.db
            .read_err(|conn| {
                let ids: Vec<i64> = conn
                    .prepare("SELECT id FROM outbox ORDER BY id")?
                    .query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let rows = ids.into_iter().map(|id| repos::get_outbox(conn, id));
                let rows: Result<Vec<_>, DbError> = rows.collect();
                Ok::<_, DbError>(rows?.into_iter().flatten().collect())
            })
            .expect("outbox")
    }

    fn count(&self, table: &str) -> i64 {
        self.db
            .read(|conn| {
                let sql = format!("SELECT count(*) FROM {table}");
                Ok(conn.query_row(&sql, [], |row| row.get(0))?)
            })
            .expect("count")
    }

    fn left_at(&self) -> Option<i64> {
        self.db
            .read_err(|conn| {
                let mail = "SELECT id FROM messages WHERE thread_key = 'issue-3'";
                let id = conn.query_row(mail, [], |row| row.get(0))?;
                repos::get_newsletter(conn, id)
            })
            .expect("newsletter")
            .expect("still there")
            .unsubscribed_at
    }

    fn question(&self, cx: &VisualTestContext) -> UnsubscribeQuestion {
        self.shell.read_with(cx, |shell, cx| {
            let dialog = shell.unsubscribe.read(cx);
            dialog.question().cloned().expect("a question")
        })
    }

    fn answer(&self, accepted: bool, cx: &mut VisualTestContext) {
        let question = self.question(cx);
        let UnsubscribeRoute::OneClick(url) = question.route.clone() else {
            panic!("no request: {question:?}");
        };
        self.shell.update(cx, |shell, cx| {
            let issues = shell.unsubscribe.read(cx).issues_to_archive();
            shell.unsubscribe_answered(&question, &url, &issues, accepted, cx);
        });
        cx.run_until_parked();
    }

    fn toast(&self, cx: &VisualTestContext) -> String {
        self.shell.read_with(cx, |shell, _| {
            let toast = shell.toasts.current.as_ref();
            toast.map(|toast| toast.text.clone()).unwrap_or_default()
        })
    }
}

#[gpui::test]
fn nothing_happens_before_the_user_confirms(cx: &mut TestAppContext) {
    let (desk, cx) = desk(MAIL, true, cx);
    click("message-unsubscribe", cx);
    assert_eq!(desk.overlay(cx), Some(Overlay::Unsubscribe));
    assert!(cx.debug_bounds("unsubscribe-archive").is_some());
    // Keys do not reach the mail behind the dialog.
    cx.simulate_keystrokes("e");
    cx.run_until_parked();
    cx.dispatch_action(EscapeCascade);
    cx.run_until_parked();
    assert_eq!(desk.overlay(cx), None);

    click("message-unsubscribe", cx);
    click("unsubscribe-cancel", cx);
    assert_eq!(desk.overlay(cx), None);
    assert_eq!(desk.outbox().len(), 0);
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(desk.left_at(), None);
}

#[gpui::test]
fn ordinary_mail_has_no_button(cx: &mut TestAppContext) {
    let (desk, cx) = desk("<https://localhost/leave>", true, cx);
    assert!(cx.debug_bounds("message-unsubscribe").is_none());
    desk.shell.update(cx, |shell, cx| {
        shell.open_from_list("thread-1".to_owned(), cx);
        let commands = shell.palette_commands(cx);
        assert!(commands.iter().all(|command| command.id != "unsubscribe"));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("message-unsubscribe").is_none());
}

#[gpui::test]
fn a_mail_can_be_taken_back_without_a_trace(cx: &mut TestAppContext) {
    let (desk, cx) = desk(MAIL, false, cx);
    click("message-unsubscribe", cx);
    click("unsubscribe-confirm", cx);
    assert_eq!(desk.overlay(cx), None);
    let queued = desk.outbox();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].state, OutboxState::Pending);
    let payload = OutboxPayload::read(&queued[0].payload_json).expect("payload");
    assert_eq!(payload.to, ["leave@news.example"]);
    assert_eq!(payload.subject, "out 1");
    assert_eq!(desk.listed(cx), ["thread-1"], "hidden while it waits");
    assert_eq!(desk.count(ARCHIVED), 0, "but not archived yet");

    desk.shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    assert_eq!(desk.outbox()[0].state, OutboxState::Canceled);
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(desk.count("drafts"), 0, "nobody wrote it");
    assert_eq!(desk.left_at(), None);
    desk.shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), crate::shell::ShellView::Inbox);
        let selected = shell.inbox_list.read(cx).selected_key.clone();
        assert_eq!(selected.as_deref(), Some("issue-3"));
    });
}

#[gpui::test]
fn the_issues_are_archived_once_the_mail_is_out(cx: &mut TestAppContext) {
    let (desk, cx) = desk(MAIL, false, cx);
    click("message-unsubscribe", cx);
    click("unsubscribe-confirm", cx);
    let row = desk.outbox().remove(0);
    let payload = OutboxPayload::read(&row.payload_json).expect("payload");
    let sent = SendOutcome::Sent(SendResult {
        rejected: Vec::new(),
        sent_copy: None,
    });
    desk.db
        .write_err(|tx| book_outcome(tx, &row, &payload, &sent, 77))
        .expect("booked");
    assert_eq!(desk.left_at(), Some(77));
    desk.shell.update(cx, |shell, cx| {
        shell.mail_finished(row.id, MailOutcome::Sent, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(desk.listed(cx), ["thread-1"]);
    assert!(desk.count(ARCHIVED) > 0);
}

#[gpui::test]
fn a_mail_that_failed_leaves_everything_in_the_inbox(cx: &mut TestAppContext) {
    let (desk, cx) = desk(MAIL, false, cx);
    click("message-unsubscribe", cx);
    click("unsubscribe-confirm", cx);
    let row = desk.outbox().remove(0);
    let payload = OutboxPayload::read(&row.payload_json).expect("payload");
    let failed = SendOutcome::Failed("550 no".to_owned());
    desk.db
        .write_err(|tx| book_outcome(tx, &row, &payload, &failed, 77))
        .expect("booked");
    desk.shell.update(cx, |shell, cx| {
        shell.mail_finished(row.id, MailOutcome::Failed, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(desk.left_at(), None);
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(desk.count("drafts"), 1, "it can be sent again");
}

#[gpui::test]
fn an_accepted_request_archives_with_one_undo(cx: &mut TestAppContext) {
    let (desk, cx) = desk(PAGE, true, cx);
    click("message-unsubscribe", cx);
    assert_eq!(desk.question(cx).issues, ["issue-3", "issue-2", "issue-1"]);
    desk.answer(true, cx);
    assert_eq!(desk.overlay(cx), None);
    assert!(desk.left_at().is_some());
    assert_eq!(desk.listed(cx), ["thread-1"]);
    assert_eq!(desk.toast(cx), "Unsubscribed from Field Notes. 3 archived.");

    desk.shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(desk.count(ARCHIVED), 0);
    // The mail says so from now on, and can still be left again.
    desk.shell.update(cx, |shell, cx| {
        shell.open_from_list("issue-3".to_owned(), cx);
    });
    cx.run_until_parked();
    click("message-unsubscribe", cx);
    assert!(cx.debug_bounds("unsubscribe-again").is_some());
}

#[gpui::test]
fn old_issues_stay_when_the_user_wants_that(cx: &mut TestAppContext) {
    let (desk, cx) = desk(PAGE, true, cx);
    click("message-unsubscribe", cx);
    click("unsubscribe-archive", cx);
    desk.answer(true, cx);
    assert!(desk.left_at().is_some());
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(desk.toast(cx), "Unsubscribed from Field Notes.");
}

#[gpui::test]
fn a_refused_request_changes_nothing_and_offers_the_website(cx: &mut TestAppContext) {
    let (desk, cx) = desk(PAGE, true, cx);
    click("message-unsubscribe", cx);
    // Without a network the request fails at once.
    click("unsubscribe-confirm", cx);
    desk.shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.unsubscribe.read(cx).phase(), UnsubscribePhase::Failed);
    });
    assert_eq!(desk.left_at(), None);
    assert_eq!(desk.listed(cx).len(), 4);
    assert_eq!(cx.opened_url(), None);
    click("unsubscribe-confirm", cx);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://news.example/leave?id=1")
    );
    assert_eq!(desk.left_at(), None, "nobody knows what happens there");
}

#[gpui::test]
fn a_late_answer_reaches_a_user_who_moved_on(cx: &mut TestAppContext) {
    let (desk, cx) = desk(PAGE, true, cx);
    click("message-unsubscribe", cx);
    cx.dispatch_action(EscapeCascade);
    cx.run_until_parked();
    desk.answer(false, cx);
    assert_eq!(desk.overlay(cx), None);
    assert!(desk.toast(cx).starts_with("news.example did not confirm"));
    desk.shell.update(cx, |shell, cx| {
        shell.open_from_list("thread-1".to_owned(), cx);
    });
    desk.answer(true, cx);
    desk.shell.read_with(cx, |shell, cx| {
        let selected = shell.inbox_list.read(cx).selected_key.clone();
        assert_eq!(selected.as_deref(), Some("thread-1"), "stays open");
    });
}

#[gpui::test]
fn local_only_sends_no_request_to_a_website(cx: &mut TestAppContext) {
    let (desk, cx) = desk(MAIL, true, cx);
    desk.shell.update(cx, |shell, _| {
        shell.services.ai_registry().set_local_only(true);
    });
    click("message-unsubscribe", cx);
    let route = desk.question(cx).route;
    assert!(matches!(route, UnsubscribeRoute::Mail(_)), "{route:?}");
}

#[gpui::test]
fn enter_confirms_but_not_while_it_is_held(cx: &mut TestAppContext) {
    let (desk, cx) = desk(PAGE, false, cx);
    desk.shell.update(cx, |shell, cx| {
        let commands = shell.palette_commands(cx);
        assert!(commands.iter().any(|command| command.id == "unsubscribe"));
    });
    click("message-unsubscribe", cx);
    let keystroke = gpui::Keystroke::parse("enter").expect("key");
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke,
        is_held: true,
        prefer_character_input: false,
    });
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);
    assert_eq!(desk.overlay(cx), Some(Overlay::Unsubscribe));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.opened_url().is_some());
    assert_eq!(desk.overlay(cx), None);
}
