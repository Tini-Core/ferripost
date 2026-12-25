//! Snoozing a mail in the window, and its way back into the inbox.

use std::sync::Arc;

use ferripost_db::{DbHandle, repos};
use ferripost_macos::notifications::RecordingNotificationSink;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

use crate::app::background::notify;
use crate::app::background_tests::test_services_with_platform;
use crate::app::mail_actions::REMOVAL_UNDO;
use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
use crate::keyboard::Overlay;
use crate::lists::Mbox;
use crate::shell::Shell;

const HOUR: i64 = 3_600_000;

fn now() -> i64 {
    chrono::Local::now().timestamp_millis()
}

/// The conversation "thread-1" and a single older mail "thread-2".
fn seed(db: &DbHandle) {
    let (account, folder, _) = seed_mail(db).expect("seed");
    db.write(|tx| {
        tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_name,date,seen)
             VALUES(?1,?2,9,'thread-2','Invoice','Shop',500,1)",
            [account, folder],
        )?;
        Ok(())
    })
    .expect("second mail");
}

fn rows(shell: &Entity<Shell>, cx: &VisualTestContext) -> Vec<String> {
    shell.read_with(cx, |shell, cx| {
        let rows = &shell.inbox_list.read(cx).rows;
        rows.iter().map(|row| row.thread_key.clone()).collect()
    })
}

fn selected(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, cx| {
        shell.inbox_list.read(cx).selected_key.clone()
    })
}

fn count(db: &DbHandle, sql: &str) -> i64 {
    db.read(|conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
        .expect("count")
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let place = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
    cx.simulate_click(place.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn the_key_asks_for_a_time_and_the_mail_leaves_the_inbox(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-1", "thread-2"]);

    cx.simulate_keystrokes("b");
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).overlay, Some(Overlay::TimeMenu));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(count(&db, "SELECT count(*) FROM snoozed_messages"), 0);

    cx.simulate_keystrokes("b");
    cx.run_until_parked();
    cx.simulate_keystrokes("1");
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-2"]);
    assert_eq!(selected(&shell, cx).as_deref(), Some("thread-2"));
    assert_eq!(count(&db, "SELECT count(*) FROM snoozed_messages"), 2);
    let soonest = count(&db, "SELECT min(wake_at) FROM snoozed_messages");
    assert!(soonest > now());
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM op_queue WHERE kind <> 'setFlags'"
        ),
        0,
        "the mail stays in the inbox on the server"
    );
    assert_eq!(count(&db, "SELECT count(*) FROM messages"), 3);

    cx.simulate_keystrokes("z");
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-1", "thread-2"]);
    assert_eq!(selected(&shell, cx).as_deref(), Some("thread-1"));
}

#[gpui::test]
fn undo_takes_back_only_what_was_done_last(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    // An archive that waits is carried out when a snooze follows.
    shell.update(cx, |shell, cx| {
        shell.archive_threads(&["thread-2".to_owned()], cx);
        shell.snooze_threads(&["thread-1".to_owned()], now() + HOUR, cx);
        shell.undo_last(cx);
    });
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-1"]);
    // After its time the undo key leaves the snooze alone.
    shell.update(cx, |shell, cx| {
        shell.snooze_threads(&["thread-1".to_owned()], now() + HOUR, cx)
    });
    cx.executor().advance_clock(REMOVAL_UNDO * 2);
    shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    assert!(rows(&shell, cx).is_empty());
    // A time that has passed is refused.
    shell.update(cx, |shell, cx| {
        shell.snooze_threads(&["thread-1".to_owned()], now(), cx)
    });
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM snoozed_messages WHERE announced = 0"
        ),
        2
    );
}

#[gpui::test]
fn the_snoozed_mails_have_a_place_and_a_way_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("inbox-snoozed").is_none(),
        "nothing to show"
    );
    shell.update(cx, |shell, cx| {
        shell.snooze_threads(&["thread-2".to_owned()], now() + HOUR, cx)
    });
    cx.run_until_parked();

    click("inbox-snoozed", cx);
    assert_eq!(rows(&shell, cx), ["thread-2"]);
    shell.read_with(cx, |shell, cx| {
        let list = shell.inbox_list.read(cx);
        assert_eq!((list.mbox, list.counts.snoozed), (Mbox::Snoozed, 1));
        assert!(list.rows[0].wake_chip.is_some());
    });
    // Another time replaces the first one.
    let first = count(&db, "SELECT wake_at FROM snoozed_messages");
    click("cmd-click-snooze", cx);
    cx.simulate_keystrokes("2");
    cx.run_until_parked();
    assert_eq!(count(&db, "SELECT count(*) FROM snoozed_messages"), 1);
    assert_ne!(count(&db, "SELECT wake_at FROM snoozed_messages"), first);

    click("email-sheet-wake-now", cx);
    assert!(rows(&shell, cx).is_empty());
    click("inbox-snoozed", cx);
    // Back at the top, although it is the older mail.
    assert_eq!(rows(&shell, cx), ["thread-2", "thread-1"]);
    shell.read_with(cx, |shell, cx| {
        assert!(shell.inbox_list.read(cx).rows[0].wake_chip.is_some());
    });
}

#[gpui::test]
fn a_reply_to_a_snoozed_mail_opens_with_its_mail(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.snooze_threads(&["thread-1".to_owned()], now() + HOUR, cx)
    });
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.show_reply("thread-1", cx));
    cx.run_until_parked();
    assert_eq!(selected(&shell, cx).as_deref(), Some("thread-1"));
    shell.read_with(cx, |shell, cx| {
        assert!(shell.email_sheet.read(cx).reply_card().is_some());
    });
}

/// The time passes while Ferripost is closed.
#[gpui::test]
fn a_mail_returns_after_a_restart_and_is_announced_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let sink = Arc::new(RecordingNotificationSink::default());
    let (services, _lock, db) =
        test_services_with_platform(&dir, sink.clone(), Default::default()).expect("services");
    seed(&db);
    db.write(|tx| {
        repos::set_setting(tx, "notifications.hideContent", "0")?;
        repos::set_setting(tx, "ui.language", "en")?;
        repos::snooze_messages(tx, &[3], now() + HOUR)
    })
    .expect("snooze");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-1"]);
    notify::return_snoozed(&services, now()).expect("too early");
    assert!(sink.delivered().is_empty());

    db.write(|tx| {
        tx.execute("UPDATE snoozed_messages SET wake_at = ?1", [now() - 1])?;
        Ok(())
    })
    .expect("time passes");
    notify::return_snoozed(&services, now()).expect("return");
    notify::return_snoozed(&services, now()).expect("again");
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-2", "thread-1"]);
    let notices = sink.delivered();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].id, "mail:thread-2");
    assert_eq!(notices[0].title, "Shop");
    assert_eq!(notices[0].body, "Back in your inbox");
}

#[gpui::test]
fn a_group_is_snoozed_undone_and_woken_together(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    cx.update(|cx| cx.bind_keys(crate::app::menus::key_bindings()));
    let (shell, cx) = test_shell(cx, services);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.run_until_parked();
    let picked = |cx: &VisualTestContext| {
        shell.read_with(cx, |shell, cx| shell.inbox_list.read(cx).group.len())
    };
    let hidden = "SELECT count(*) FROM snoozed_messages WHERE announced = 0";

    cx.simulate_keystrokes("cmd-a");
    cx.run_until_parked();
    assert_eq!(picked(cx), 2);
    cx.simulate_keystrokes("b 1");
    cx.run_until_parked();
    assert!(rows(&shell, cx).is_empty());
    assert_eq!(picked(cx), 0);
    assert_eq!(count(&db, hidden), 3);

    cx.simulate_keystrokes("z");
    cx.run_until_parked();
    assert_eq!(rows(&shell, cx), ["thread-1", "thread-2"]);
    assert_eq!(picked(cx), 2, "picked again for another try");
    assert_eq!(count(&db, hidden), 0);

    click("group-Snooze", cx);
    cx.simulate_keystrokes("1");
    cx.run_until_parked();
    click("inbox-snoozed", cx);
    assert_eq!(rows(&shell, cx).len(), 2);
    cx.simulate_keystrokes("cmd-a");
    cx.run_until_parked();
    assert_eq!(picked(cx), 2, "a group can be picked among snoozed mail");
    click("group-Wake", cx);
    assert!(rows(&shell, cx).is_empty());
    assert_eq!(count(&db, hidden), 0);
    // The older snooze can't be taken back after that.
    cx.simulate_keystrokes("z");
    cx.run_until_parked();
    assert!(rows(&shell, cx).is_empty());
}
