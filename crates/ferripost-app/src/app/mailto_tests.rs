//! A click on a mail address opens a draft, wherever the app is right now. It
//! never sends anything, and no other draft gets lost.

use ferripost_db::repos;
use gpui::{Entity, Modifiers, TestAppContext, point, px};

use super::drafts_tests::{desk, in_sheet, mail};
use super::mailto;
use super::main_window_tests::{Running, close, run, window};
use crate::chrome::ToastCommand;
use crate::composer::{Composer as _, RestoredDraft};
use crate::keyboard::Overlay;
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{Shell, ShellView};

const LINK: &str = "mailto:ada@x.example?bcc=bob@x.example&subject=Hello&body=One%0D%0ATwo";

/// What the draft for [`LINK`] says.
fn linked() -> RestoredDraft {
    RestoredDraft {
        to: vec!["ada@x.example".to_owned()],
        bcc: vec!["bob@x.example".to_owned()],
        subject: "Hello".to_owned(),
        text_body: "One\nTwo".to_owned(),
        ..Default::default()
    }
}

fn click(link: &str, cx: &mut TestAppContext) {
    cx.update(|cx| mailto::open(vec![link.to_owned()], cx));
    cx.run_until_parked();
}

fn toast(shell: &Entity<Shell>, cx: &TestAppContext) -> String {
    shell.read_with(cx, |shell, _| {
        let toast = shell.toasts.current.as_ref();
        toast.map(|toast| toast.text.clone()).unwrap_or_default()
    })
}

/// The draft is open in the window, and nothing is on its way out.
fn assert_opened(app: &Running, cx: &TestAppContext) {
    let shell = app.shell(cx);
    let window = window(cx);
    assert!(in_sheet(&shell, &window) == linked());
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Compose);
        assert!(shell.outgoing.is_empty());
    });
    let waiting: i64 = app
        .services
        .db()
        .read(|conn| Ok(conn.query_row("SELECT count(*) FROM outbox", [], |row| row.get(0))?))
        .expect("outbox");
    assert_eq!(waiting, 0);
}

#[gpui::test]
fn a_click_opens_a_draft_with_and_without_a_window(cx: &mut TestAppContext) {
    let app = run(cx);
    click(LINK, cx);
    assert_opened(&app, cx);
    // The hidden recipient is in sight.
    let mut open = window(cx);
    assert!(open.debug_bounds("compose-sheet").is_some());
    let shell = app.shell(cx);
    assert!(shell.read_with(cx, |shell, cx| shell.compose_sheet.read(cx).shows_bcc()));

    shell.update(cx, |shell, cx| shell.set_view(ShellView::Inbox, cx));
    close(cx);
    click(LINK, cx);
    assert_opened(&app, cx);
}

#[gpui::test]
fn a_click_behind_the_lock_waits_for_the_user(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Mine"), cx));
    drop(shell);
    app.gate.update(cx, |gate, cx| gate.set_locked(true, cx));
    cx.run_until_parked();
    close_without_shell(cx);
    click(LINK, cx);
    // The window shows the lock and nothing of the mail.
    window(cx);
    app.gate
        .read_with(cx, |gate, _| assert!(gate.child().is_none()));

    app.gate.update(cx, |gate, cx| gate.set_locked(false, cx));
    cx.run_until_parked();
    assert_opened(&app, cx);
    assert_eq!(drafts(&app), ["One\nTwo", "text of Mine"]);
    // It opened once and not again with every unlocking.
    app.gate.update(cx, |gate, cx| gate.set_locked(true, cx));
    app.gate.update(cx, |gate, cx| gate.set_locked(false, cx));
    cx.run_until_parked();
    let view = app.shell(cx).read_with(cx, |shell, cx| shell.view(cx));
    assert_eq!(view, ShellView::Inbox);
}

/// The lock screen knows no shortcuts of the shell.
fn close_without_shell(cx: &mut TestAppContext) {
    window(cx).update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

fn drafts(app: &Running) -> Vec<String> {
    let drafts = app.services.db().read_err(repos::list_drafts);
    let drafts = drafts.expect("drafts").into_iter();
    let mut texts: Vec<String> = drafts.map(|draft| draft.text).collect();
    texts.sort();
    texts
}

#[gpui::test]
fn a_click_waits_until_there_is_an_account(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, _| shell.show_onboarding = true);
    click(LINK, cx);
    shell.read_with(cx, |shell, cx| assert_eq!(shell.view(cx), ShellView::Inbox));
    let wizard = shell.read_with(cx, |shell, _| shell.onboarding.clone());
    wizard.update(cx, |_, cx| cx.emit(crate::views::OnboardingEvent::Finish));
    cx.run_until_parked();
    assert_opened(&app, cx);
}

#[gpui::test]
fn the_mail_being_written_makes_room_and_comes_back(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Mine"), cx));
    // A time is being chosen for it. The answer must not hit the next mail.
    shell.update(cx, |shell, cx| {
        let sheet = shell.compose_sheet.clone();
        sheet.update(cx, |sheet, cx| sheet.send_later(cx));
    });
    cx.run_until_parked();
    let overlay = |shell: &Entity<Shell>, cx: &TestAppContext| {
        shell.read_with(cx, |shell, cx| shell.state.read(cx).overlay)
    };
    assert_eq!(overlay(&shell, cx), Some(Overlay::TimeMenu));

    click(LINK, cx);
    assert_opened(&app, cx);
    assert_eq!(overlay(&shell, cx), None);
    assert!(shell.read_with(cx, |shell, _| shell.time_question.is_none()));
    assert_eq!(drafts(&app), ["One\nTwo", "text of Mine"]);

    // The second click of a double click changes nothing.
    click(LINK, cx);
    assert_opened(&app, cx);
    assert_eq!(drafts(&app).len(), 2);

    shell.update(cx, |shell, cx| {
        shell.run_toast_command(ToastCommand::BringBackDraft, cx);
    });
    assert!(in_sheet(&shell, &window(cx)) == mail("Mine"));
    assert_eq!(drafts(&app).len(), 2);
}

#[gpui::test]
fn a_draft_from_a_link_that_was_changed_stays(cx: &mut TestAppContext) {
    let app = run(cx);
    click("mailto:ada@x.example", cx);
    let shell = app.shell(cx);
    shell.update(cx, |shell, cx| {
        shell
            .compose_sheet
            .update(cx, |sheet, cx| sheet.set_subject("Written by me", cx));
    });
    click("mailto:ada@x.example", cx);
    let count = app.services.db().read_err(repos::list_drafts);
    assert_eq!(count.expect("drafts").len(), 2);
}

#[gpui::test]
fn the_user_hears_of_links_that_are_not_right(cx: &mut TestAppContext) {
    let app = run(cx);
    let shell = app.shell(cx);
    click("https://x.example", cx);
    assert_eq!(toast(&shell, cx), "This email link can’t be read.");
    shell.read_with(cx, |shell, cx| assert_eq!(shell.view(cx), ShellView::Inbox));

    click("mailto:ada@x.example,bob", cx);
    assert!(toast(&shell, cx).contains("no email address"));
    let to = shell.read_with(cx, |shell, cx| {
        shell.compose_sheet.read(cx).to_addresses(cx)
    });
    assert_eq!(to, ["ada@x.example"]);
}

#[gpui::test]
fn an_address_in_a_mail_starts_a_mail_from_its_account(cx: &mut TestAppContext) {
    let desk = desk();
    let other = desk.db.write(|tx| {
        tx.execute(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,
                                  imap_port,smtp_host,smtp_port,created_at)
             VALUES(7,'other','other@example.invalid','imap','password','localhost',993,
                    'localhost',465,0)",
            [],
        )?;
        tx.execute("UPDATE messages SET account_id = 7", [])?;
        Ok(tx.execute(
            "INSERT INTO message_bodies(message_id, text_plain)
             SELECT id, 'ada@x.example' FROM messages",
            [],
        )?)
    });
    other.expect("mail of another account");
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_thread("thread-1".to_owned(), cx));
    cx.run_until_parked();
    let body = cx.debug_bounds("plain-text-body").expect("mail text");
    let at = point(body.left() + px(30.), body.center().y);
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Compose);
        let sheet = shell.compose_sheet.read(cx);
        assert_eq!(sheet.to_addresses(cx), ["ada@x.example"]);
        assert_eq!(sheet.snapshot(cx).account_id, Some(7));
    });
}

#[gpui::test]
fn the_setting_asks_macos_and_says_when_nothing_changed(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    let settings = shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Settings, cx);
        shell.settings.clone()
    });
    settings.update(cx, |settings, cx| {
        settings.page = SettingsPageId::General;
        // Tests run without a bundle, which can never be the default.
        assert_eq!(settings.state.is_default_mail_app, None);
        settings.state.is_default_mail_app = Some(false);
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(1440.), px(1600.)));
    cx.run_until_parked();
    let button = cx.debug_bounds("become-default").expect("button");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        toast(&shell, cx),
        "Another app still opens email addresses."
    );
    settings.update(cx, |settings, cx| {
        settings.state.is_default_mail_app = Some(true);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("setting-defaultMailApp").is_some());
}
