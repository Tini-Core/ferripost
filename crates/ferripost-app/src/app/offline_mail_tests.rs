//! Mails whose server is out of reach, through the whole shell.

use ferripost_core::MailOutcome;
use ferripost_db::repos::{self, OutboxState};
use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::app::drafts_tests::{Desk, desk, in_sheet, mail};
use crate::chrome::ToastKind;
use crate::composer::{Composer as _, ReplyMode};
use crate::lists::inbox_list::InboxActionEvent;
use crate::lists::{EchoState, Mbox, PlannedAction};
use crate::shell::Shell;

fn now() -> i64 {
    chrono::Local::now().timestamp_millis()
}

fn echoes(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<EchoState> {
    shell.update(cx, |shell, cx| {
        shell
            .inbox_list
            .update(cx, |list, _| list.mbox = Mbox::Sent);
        shell.show_echoes(cx);
        let list = shell.inbox_list.read(cx);
        list.echoes.iter().map(|echo| echo.state).collect()
    })
}

/// The outbox tried, and found no way to the server.
fn no_connection(desk: &Desk, shell: &Entity<Shell>, id: i64, cx: &mut VisualTestContext) {
    desk.db
        .write_err(|tx| {
            repos::reschedule_outbox(tx, id, now(), false)?;
            repos::postpone_due(tx, desk.account, now(), 30_000)
        })
        .expect("waits");
    shell.update(cx, |shell, cx| {
        shell.mails_wait_for_connection(desk.account, &[id], true, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_mail_without_a_connection_is_shown_and_can_be_edited(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Plan"), cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.run_until_parked();
    let id = desk.outbox()[0].0;
    assert_eq!(echoes(&shell, cx), [EchoState::Sending]);

    no_connection(&desk, &shell, id, cx);
    assert_eq!(echoes(&shell, cx), [EchoState::Offline]);
    shell.update(cx, |shell, _| {
        let toast = shell.toasts.current.take().expect("says so");
        assert_eq!(toast.kind, ToastKind::Action);
        assert!(toast.action.is_some());
    });

    // It says so once, not after each look.
    shell.update(cx, |shell, cx| {
        shell.mails_wait_for_connection(desk.account, &[id], false, cx);
        assert!(shell.toasts.current.is_none());
        assert!(!shell.undo_last_send(cx), "nobody thinks of it now");
    });
    assert!(desk.texts().is_empty(), "no draft beside it");

    let list = shell.read_with(cx, |shell, _| shell.inbox_list.clone());
    list.update(cx, |_, cx| {
        cx.emit(InboxActionEvent::Planned {
            outbox_id: id,
            action: PlannedAction::Edit,
        });
    });
    cx.run_until_parked();
    assert_eq!(desk.outbox()[0].1, OutboxState::Canceled);
    assert_eq!(in_sheet(&shell, cx).subject, "Plan");
    assert!(echoes(&shell, cx).is_empty());
}

/// Its thread is back in the list while it waits, and is archived when the
/// reply is out.
#[gpui::test]
fn a_reply_that_waits_does_not_hide_its_thread(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("thread-1", cx);
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("card");
        card.update(cx, |card, cx| {
            card.restore(&mail("Re: Plan"), true, cx);
            card.send(cx);
        });
    });
    cx.run_until_parked();
    let id = desk.outbox()[0].0;
    shell.read_with(cx, |shell, _| assert!(shell.is_about_to_leave("thread-1")));

    no_connection(&desk, &shell, id, cx);
    shell.read_with(cx, |shell, cx| {
        assert!(!shell.is_about_to_leave("thread-1"));
        let rows = &shell.inbox_list.read(cx).rows;
        assert!(rows.iter().any(|row| row.thread_key == "thread-1"));
    });

    shell.update(cx, |shell, cx| {
        shell.mail_finished(id, MailOutcome::Sent, false, cx);
    });
    cx.run_until_parked();
    let left: i64 = desk
        .db
        .read(|c| Ok(c.query_row("SELECT count(*) FROM messages", [], |row| row.get(0))?))
        .expect("count");
    assert_eq!(left, 0);
}
