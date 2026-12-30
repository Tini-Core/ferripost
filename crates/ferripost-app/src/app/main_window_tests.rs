//! The app goes on without its window, and the next window shows what the last
//! one did.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AppEvent, Language};
use gpui::{AppContext as _, Entity, TaskExt as _, TestAppContext, VisualTestContext};
use tempfile::TempDir;

use super::drafts_tests::mail;
use super::main_window;
use super::menus::{app_menus, key_bindings};
use super::services::LiveAppServices;
use super::startup::StartupBackgroundScheduler;
use super::wiring_tests::{seed_mail, test_services};
use crate::composer::{Composer as _, ComposerEnv, RecipientField};
use crate::keyboard::{NewCompose, OpenSettings};
use crate::shell::{Shell, ShellView};
use crate::theme::{Mode, Theme};
use crate::views::{AppLockEvent, AppLockGate};

pub(super) struct Running {
    _dir: TempDir,
    pub(super) services: Arc<LiveAppServices>,
    pub(super) gate: Entity<AppLockGate<Shell>>,
}

pub(super) fn run(cx: &mut TestAppContext) -> Running {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let gate = cx.update(|cx| {
        cx.bind_keys(key_bindings());
        let services = services.clone();
        let shell = move |cx: &mut gpui::App| {
            let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
            cx.new(|cx| Shell::with_services(cx, services.clone(), scheduler))
        };
        let gate = cx.new(|cx| AppLockGate::new(env, false, shell, cx));
        main_window::start(gate.clone(), cx).detach_and_log_err(cx);
        gate
    });
    cx.run_until_parked();
    Running {
        _dir: dir,
        services,
        gate,
    }
}

impl Running {
    pub(super) fn shell(&self, cx: &TestAppContext) -> Entity<Shell> {
        self.gate
            .read_with(cx, |gate, _| gate.child().cloned())
            .expect("unlocked")
    }
}

/// The open window. There is never more than one.
pub(super) fn window(cx: &TestAppContext) -> VisualTestContext {
    let windows = cx.windows();
    assert_eq!(windows.len(), 1);
    VisualTestContext::from_window(windows[0], cx)
}

pub(super) fn close(cx: &mut TestAppContext) {
    window(cx).simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "⌘W closes the window");
}

fn show(cx: &mut TestAppContext) {
    cx.update(main_window::reopen);
    cx.run_until_parked();
}

#[gpui::test]
fn a_mail_being_written_is_saved_and_still_open_in_the_next_window(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, cx| shell.new_compose(cx));
    cx.run_until_parked();
    // No time passes, so nothing but the closing can save it.
    shell.update(cx, |shell, cx| {
        shell.compose_sheet.update(cx, |sheet, cx| {
            sheet.start_draft(&mail("Plan"), cx);
        });
    });
    close(cx);

    let drafts = app.services.db().read_err(ferripost_db::repos::list_drafts);
    assert_eq!(drafts.expect("drafts").len(), 1);

    show(cx);
    window(cx);
    assert_eq!(app.shell(cx), shell);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Compose);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "Plan");
    });
    // A second click on the Dock opens no second window.
    show(cx);
    window(cx);
}

#[gpui::test]
fn the_next_window_takes_the_keyboard(cx: &mut TestAppContext) {
    let app = run(cx);
    close(cx);
    show(cx);
    window(cx).simulate_keystrokes("cmd-3");
    let shell = app.shell(cx);
    assert_eq!(shell.read_with(cx, |s, cx| s.view(cx)), ShellView::Tasks);
    // It can be closed and opened again as often as one likes.
    close(cx);
    show(cx);
    window(cx).simulate_keystrokes("cmd-1");
    assert_eq!(shell.read_with(cx, |s, cx| s.view(cx)), ShellView::Inbox);
}

#[gpui::test]
fn an_address_is_still_taken_over_when_the_field_is_left(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, cx| shell.new_compose(cx));
    cx.run_until_parked();
    close(cx);
    show(cx);
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let to = sheet.read_with(cx, |sheet, _| sheet.recipient_input(RecipientField::To));
    let mut window = window(cx);
    window.update(|window, cx| {
        window.activate_window();
        window.focus(&to.read(cx).focus_handle(), cx);
    });
    window.run_until_parked();
    window.simulate_input("stranger@example.invalid");
    window.update(|window, cx| window.focus(&shell.read(cx).focus_handle(), cx));
    window.run_until_parked();
    // As a chip, no longer as typed text.
    let taken = to.read_with(&window, |to, _| to.chips().len());
    assert_eq!(taken, 1);
}

#[gpui::test]
fn mail_arrives_without_a_window(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    close(cx);
    let added = app.services.db().write(|tx| {
        Ok(tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
             SELECT account_id, id, 9, 'thread-9', 'New', 'friend@example.invalid', 3000
             FROM folders",
            [],
        )?)
    });
    assert_eq!(added.expect("mail"), 1);
    app.services.events().publish(AppEvent::AnnotationsChanged);
    cx.run_until_parked();
    let rows = shell.read_with(cx, |shell, cx| shell.inbox_list.read(cx).rows.len());
    assert_eq!(rows, 2);
}

#[gpui::test]
fn a_click_on_a_notification_opens_the_window_with_the_mail(cx: &mut TestAppContext) {
    let app = run(cx);
    close(cx);
    app.services
        .events()
        .publish(AppEvent::OpenThread("thread-1".to_owned()));
    cx.run_until_parked();
    window(cx);
    let selected = app
        .shell(cx)
        .read_with(cx, |s, cx| s.inbox_list.read(cx).selected_key.clone());
    assert_eq!(selected.as_deref(), Some("thread-1"));
}

#[gpui::test]
fn the_menu_opens_the_window_where_it_leads(cx: &mut TestAppContext) {
    let app = run(cx);
    let view = |cx: &TestAppContext| app.shell(cx).read_with(cx, |s, cx| s.view(cx));
    close(cx);
    cx.update(|cx| cx.dispatch_action(&NewCompose));
    cx.run_until_parked();
    window(cx);
    assert_eq!(view(cx), ShellView::Compose);
    close(cx);
    cx.update(|cx| cx.dispatch_action(&OpenSettings));
    cx.run_until_parked();
    window(cx);
    assert_eq!(view(cx), ShellView::Settings);
    let file = app_menus().into_iter().nth(1).expect("File menu");
    assert!(
        file.items.iter().any(
            |item| matches!(item, gpui::MenuItem::Action { name, .. } if name == "Close Window")
        )
    );
}

#[gpui::test]
fn a_lock_without_a_window_asks_for_the_finger_only_in_the_next_one(cx: &mut TestAppContext) {
    let app = run(cx);
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let _events = cx.update(|cx| {
        cx.subscribe(&app.gate, move |_, event, _| {
            if *event == AppLockEvent::UnlockTouchId {
                count.set(count.get() + 1);
            }
        })
    });
    close(cx);
    app.gate.update(cx, |gate, cx| {
        gate.set_touch_id_available(true, cx);
        gate.set_locked(true, cx);
    });
    cx.run_until_parked();
    assert_eq!(asked.get(), 0);
    show(cx);
    assert_eq!(asked.get(), 1);
    app.gate
        .read_with(cx, |gate, _| assert!(gate.child().is_none()));
}

#[gpui::test]
fn requests_while_the_window_opens_share_it(cx: &mut TestAppContext) {
    let app = run(cx);
    close(cx);
    // Nothing is parked in between, so all of them come before the window.
    cx.update(|cx| cx.dispatch_action(&NewCompose));
    cx.update(main_window::reopen);
    cx.update(|cx| cx.dispatch_action(&OpenSettings));
    cx.run_until_parked();
    window(cx);
    let view = app.shell(cx).read_with(cx, |s, cx| s.view(cx));
    assert_eq!(view, ShellView::Settings, "the last request wins");
}
