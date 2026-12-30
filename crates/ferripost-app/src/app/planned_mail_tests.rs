//! Choosing when a mail goes out, through the whole shell.

use ferripost_core::MailOutcome;
use ferripost_db::{repos, repos::OutboxState};
use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::app::drafts_tests::{Desk, desk, in_sheet, mail, payload};
use crate::chrome::ToastKind;
use crate::composer::{Composer as _, ReplyMode, RestoredDraft, SendBlocker};
use crate::keyboard::Overlay;
use crate::lists::inbox_list::InboxActionEvent;
use crate::lists::{EchoState, Mbox, PlannedAction};
use crate::overlays::TimeMenuEvent;
use crate::shell::{Shell, ShellView};

const DAY_MS: i64 = 86_400_000;

fn now() -> i64 {
    chrono::Local::now().timestamp_millis()
}

fn menu_open(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| {
        shell.state.read(cx).overlay == Some(Overlay::TimeMenu)
    })
}

fn pick(shell: &Entity<Shell>, at: i64, cx: &mut VisualTestContext) {
    assert!(menu_open(shell, cx));
    let menu = shell.read_with(cx, |shell, _| shell.time_menu.clone());
    menu.update(cx, |_, cx| cx.emit(TimeMenuEvent::Pick(at)));
    cx.run_until_parked();
    assert!(!menu_open(shell, cx));
}

/// Writes a new mail and presses the button beside Send.
fn write_for_later(shell: &Entity<Shell>, draft: &RestoredDraft, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| shell.open_compose(draft, cx));
    cx.run_until_parked();
    let button = cx.debug_bounds("compose-send-later").expect("button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

fn plan(desk: &Desk, shell: &Entity<Shell>, at: i64, cx: &mut VisualTestContext) -> i64 {
    write_for_later(shell, &mail("Plan"), cx);
    pick(shell, at, cx);
    let &(id, state, send_at) = desk.outbox().last().expect("queued");
    assert_eq!((state, send_at), (OutboxState::Pending, at));
    id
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

/// Whether the compose view holds the mail again, with its file under a new
/// name of its own.
fn comes_back(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    let mut draft = in_sheet(shell, cx);
    let wanted = mail("Plan");
    for (file, old) in draft.attachments.iter_mut().zip(&wanted.attachments) {
        file.key.clone_from(&old.key);
    }
    draft == wanted
}

fn press(shell: &Entity<Shell>, id: i64, action: PlannedAction, cx: &mut VisualTestContext) {
    let list = shell.read_with(cx, |shell, _| shell.inbox_list.clone());
    list.update(cx, |_, cx| {
        cx.emit(InboxActionEvent::Planned {
            outbox_id: id,
            action,
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_mail_waits_for_the_chosen_time_and_comes_back_whole(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    let at = now() + DAY_MS;
    let id = plan(&desk, &shell, at, cx);
    assert!(desk.texts().is_empty(), "no draft beside it");
    assert!(in_sheet(&shell, cx).is_empty());
    assert_eq!(echoes(&shell, cx), [EchoState::Planned(at)]);

    // The undo key works while the toast offers it.
    shell.update(cx, |shell, cx| {
        let toast = shell.toasts.current.clone().expect("says when");
        assert_eq!(toast.kind, ToastKind::Action);
        assert!(shell.undo_last_send(cx));
    });
    assert_eq!(desk.outbox()[0].1, OutboxState::Canceled);
    assert!(comes_back(&shell, cx));

    // Later it must not take back a mail that nobody thinks of.
    let id = {
        let again = plan(&desk, &shell, at, cx);
        assert_ne!(again, id);
        again
    };
    shell.update(cx, |shell, cx| {
        shell.toasts = Default::default();
        assert!(!shell.undo_last_send(cx));
    });
    press(&shell, id, PlannedAction::Edit, cx);
    assert!(comes_back(&shell, cx));
    assert!(echoes(&shell, cx).is_empty());
}

#[gpui::test]
fn closing_the_menu_changes_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(crate::app::menus::key_bindings()));
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    write_for_later(&shell, &mail("Plan"), cx);
    let editor = shell.read_with(cx, |shell, cx| shell.compose_sheet.read(cx).editor());
    let focus = editor.read_with(cx, |editor, _| editor.focus_handle());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("cmd-shift-enter");
    cx.run_until_parked();
    assert!(menu_open(&shell, cx), "the key opens it, too");
    cx.update(|window, _| assert!(!focus.is_focused(window)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!menu_open(&shell, cx));
    cx.update(|window, _| assert!(focus.is_focused(window), "typing goes on"));
    assert!(desk.outbox().is_empty());
    assert!(comes_back(&shell, cx));
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Compose);
        assert!(shell.time_question.is_none());
    });

    // Another view came up under the menu.
    write_for_later(&shell, &mail("Plan"), cx);
    shell.update(cx, |shell, cx| shell.set_view(ShellView::Inbox, cx));
    pick(&shell, now() + DAY_MS, cx);
    assert!(desk.outbox().is_empty());
}

/// The answer to a question about a mail for later must not send it now.
#[gpui::test]
fn confirming_a_question_still_asks_for_the_time(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    write_for_later(&shell, &mail(" "), cx);
    assert!(!menu_open(&shell, cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let blocked = sheet.read_with(cx, |sheet, _| sheet.last_send_blocked());
    assert_eq!(blocked, Some(SendBlocker::EmptySubject));
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.run_until_parked();
    assert!(desk.outbox().is_empty());
    let at = now() + DAY_MS;
    pick(&shell, at, cx);
    assert_eq!(desk.outbox()[0].2, at);

    // Dismissed, the question is over: Send means now again.
    write_for_later(&shell, &mail(" "), cx);
    let dismiss = cx.debug_bounds("send-warning-dismiss").expect("button");
    cx.simulate_click(dismiss.center(), gpui::Modifiers::default());
    sheet.update(cx, |sheet, cx| sheet.set_subject("Now", cx));
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.run_until_parked();
    assert!(!menu_open(&shell, cx));
    assert!(desk.outbox()[1].2 < now() + DAY_MS);
}

#[gpui::test]
fn the_time_can_be_changed_until_the_mail_goes_out(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    let id = plan(&desk, &shell, now() + DAY_MS, cx);
    let later = now() + 2 * DAY_MS;
    press(&shell, id, PlannedAction::ChangeTime, cx);
    pick(&shell, later, cx);
    assert_eq!(desk.outbox(), [(id, OutboxState::Pending, later)]);
    assert_eq!(echoes(&shell, cx), [EchoState::Planned(later)]);

    // "Send now" can still be undone.
    press(&shell, id, PlannedAction::SendNow, cx);
    let left = desk.outbox()[0].2 - now();
    assert!((14_000..=120_000).contains(&left), "{left}");
    assert_eq!(echoes(&shell, cx), [EchoState::Sending]);
    shell.read_with(cx, |shell, _| {
        let toast = shell.toasts.current.as_ref().expect("countdown");
        assert_eq!(toast.kind, ToastKind::Countdown);
    });

    // While the menu was open the mail went out.
    press(&shell, id, PlannedAction::ChangeTime, cx);
    desk.db
        .write_err(|tx| repos::claim_due_outbox(tx, now() + left, 1))
        .expect("claim");
    pick(&shell, later, cx);
    assert_eq!(desk.outbox()[0].1, OutboxState::Sending);
}

#[gpui::test]
fn after_a_restart_only_a_missed_time_starts_a_countdown(cx: &mut TestAppContext) {
    let desk = desk();
    let (first, cx) = desk.start(cx);
    let at = now() + DAY_MS;
    let kept = plan(&desk, &first, at, cx);
    let missed = plan(&desk, &first, at + 1, cx);
    desk.db
        .write_err(|tx| {
            repos::reschedule_outbox(tx, missed, now() - 60_000, true)?;
            repos::hold_waiting_outbox(tx, now())
        })
        .expect("as after a start");
    let (shell, cx) = desk.start(cx);
    assert_eq!(
        echoes(&shell, cx),
        [EchoState::Sending, EchoState::Planned(at)]
    );
    let rows = desk.outbox();
    assert_eq!(rows[0], (kept, OutboxState::Pending, at));
    assert!(rows[1].2 >= now() + 14_000, "time to take it back");
}

fn plan_reply(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("thread-1", cx);
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("card");
        card.update(cx, |card, cx| {
            card.restore(&mail("Re: Plan"), true, cx);
            card.send_later(cx);
        });
    });
    cx.run_until_parked();
    pick(shell, now() + DAY_MS, cx);
}

/// The thread stays in the list, because an answer may arrive before the
/// planned reply goes out. That answer must not be archived unseen.
#[gpui::test]
fn a_planned_reply_leaves_its_thread_alone_until_it_is_out(cx: &mut TestAppContext) {
    for news in [false, true] {
        let desk = desk();
        let (shell, cx) = desk.start(cx);
        plan_reply(&shell, cx);
        let id = desk.outbox()[0].0;
        shell.read_with(cx, |shell, cx| {
            assert!(!shell.is_about_to_leave("thread-1"));
            let rows = &shell.inbox_list.read(cx).rows;
            assert!(rows.iter().any(|row| row.thread_key == "thread-1"));
            assert!(shell.email_sheet.read(cx).reply_card().is_none());
        });
        if news {
            desk.db
                .write(|tx| {
                    Ok(tx.execute(
                        "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,date)
                         SELECT account_id, folder_id, 3, thread_key, subject, ?1
                         FROM messages LIMIT 1",
                        [now() + 1_000],
                    )?)
                })
                .expect("a new mail");
        }
        shell.update(cx, |shell, cx| {
            shell.mail_finished(id, MailOutcome::Sent, false, cx);
        });
        cx.run_until_parked();
        let left: i64 = desk
            .db
            .read(|c| Ok(c.query_row("SELECT count(*) FROM messages", [], |row| row.get(0))?))
            .expect("count");
        assert_eq!(left, if news { 3 } else { 0 });
    }
}

#[gpui::test]
fn removing_an_account_makes_drafts_of_its_waiting_mails(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    plan(&desk, &shell, now() + DAY_MS, cx);
    // Nobody wrote the mail that leaves a newsletter.
    let mut leaves = payload("Unsubscribe");
    leaves.unsubscribes = Some(ferripost_mail::outbox::Unsubscribes {
        sender: "news@example.invalid".to_owned(),
        archive: Vec::new(),
    });
    desk.queue(&leaves, now() + DAY_MS);
    shell.update(cx, |shell, cx| shell.disconnect_account(desk.account, cx));
    cx.run_until_parked();
    assert!(desk.outbox().is_empty());
    assert_eq!(desk.texts(), ["text of Plan"]);
    shell.read_with(cx, |shell, _| assert!(shell.outgoing.is_empty()));
}
