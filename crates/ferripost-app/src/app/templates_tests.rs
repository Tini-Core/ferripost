//! Templates from the shortcut to the outbox, and from the settings to the
//! database.

use std::time::Duration;

use ferripost_db::DbHandle;
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::super::wiring_tests::{seed_mail, test_services, test_shell};
use super::*;
use crate::composer::{Composer as _, ReplyMode, RestoredDraft, SendBlocker};

fn seed(db: &DbHandle) {
    let (account, folder, _) = seed_mail(db).expect("seed");
    db.write(|tx| {
        tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,from_name,
                                  to_json,date,body_state)
             VALUES(?1,?2,7,'clara','Offer','clara@kunde.example','Weber, Clara',
                    '[{\"address\":\"me@example.invalid\"}]',3000,'full')",
            [account, folder],
        )?;
        let template = MailTemplate {
            name: "Offer".to_owned(),
            subject: "Your offer".to_owned(),
            body_text: "Dear {first name}, it costs {amount}.".to_owned(),
            ..MailTemplate::default()
        };
        repos::save_template(tx, &template, 1)
    })
    .expect("mail and template");
}

fn templates(db: &DbHandle) -> Vec<MailTemplate> {
    db.read(repos::list_templates).expect("templates")
}

fn queued(db: &DbHandle) -> i64 {
    let count = "SELECT count(*) FROM outbox";
    db.read(|conn| Ok(conn.query_row(count, [], |row| row.get(0))?))
        .expect("count")
}

fn overlay(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<Overlay> {
    shell.read_with(cx, |shell, cx| shell.state.read(cx).overlay)
}

/// ⌘⇧T, a few letters and Enter.
fn insert(shell: &Entity<Shell>, name: &str, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| shell.pick_template(cx));
    cx.run_until_parked();
    assert_eq!(overlay(shell, cx), Some(Overlay::TemplateMenu));
    cx.simulate_input(name);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(overlay(shell, cx), None);
}

fn new_mail(shell: &Entity<Shell>, text: &str, cx: &mut VisualTestContext) {
    let draft = RestoredDraft {
        to: vec!["Clara@kunde.example".to_owned()],
        text_body: text.to_owned(),
        ..RestoredDraft::default()
    };
    shell.update(cx, |shell, cx| shell.open_compose(&draft, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_new_mail_gets_name_and_subject_and_waits_for_the_gap(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    new_mail(&shell, "", cx);
    insert(&shell, "off", cx);
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let text =
        |cx: &mut VisualTestContext| sheet.read_with(cx, |sheet, cx| sheet.snapshot(cx).text_body);
    assert_eq!(text(cx), "Dear Clara, it costs {amount}.");
    sheet.read_with(cx, |sheet, _| assert_eq!(sheet.subject(), "Your offer"));

    let press = |cx: &mut VisualTestContext| {
        sheet.update(cx, |sheet, cx| sheet.send(cx));
        cx.run_until_parked();
        sheet.read_with(cx, |sheet, _| sheet.last_send_blocked())
    };
    let open = Some(SendBlocker::OpenPlaceholders(vec!["{amount}".to_owned()]));
    assert_eq!(press(cx), open);
    assert_eq!(press(cx), open, "a held key");
    assert_eq!(queued(&db), 0);
    // The gap is still selected.
    cx.simulate_input("5 €");
    assert_eq!(text(cx), "Dear Clara, it costs 5 €.");
    assert_eq!(press(cx), None);
    assert_eq!(queued(&db), 1);
    let used = db
        .read(|conn| repos::recent_templates(conn, 3))
        .expect("used");
    assert_eq!(used, [templates(&db)[0].id]);
}

#[gpui::test]
fn a_mail_that_is_meant_with_its_gap_goes_out_after_a_second_press(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    new_mail(&shell, "", cx);
    insert(&shell, "off", cx);
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.run_until_parked();
    assert_eq!(queued(&db), 1);
}

#[gpui::test]
fn the_shortcut_opens_a_reply_and_keeps_its_subject(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.jump_to_thread("clara", cx));
    cx.run_until_parked();
    insert(&shell, "off", cx);
    let card = shell.read_with(cx, |shell, cx| shell.email_sheet.read(cx).reply_card());
    let card = card.expect("a reply was opened");
    card.read_with(cx, |card, cx| {
        let draft = card.snapshot(cx);
        assert_eq!(draft.text_body, "Dear Clara, it costs {amount}.");
        assert_eq!(draft.subject, "Re: Offer");
    });
    // Esc closes the menu and leaves the text alone.
    cx.update(|_, cx| cx.bind_keys(crate::app::menus::key_bindings()));
    shell.update(cx, |shell, cx| shell.pick_template(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(overlay(&shell, cx), None);
    cx.simulate_input("7");
    card.read_with(cx, |card, cx| {
        assert_eq!(card.snapshot(cx).text_body, "Dear Clara, it costs 7.");
    });
}

#[gpui::test]
fn without_a_mail_there_is_nothing_to_insert_into(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Tasks, cx);
        shell.pick_template(cx);
    });
    cx.run_until_parked();
    assert_eq!(overlay(&shell, cx), None);
}

#[gpui::test]
fn the_text_of_a_mail_becomes_a_template_and_the_mail_stays(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("clara", cx);
        shell.open_inline_reply_for_thread("clara", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("card");
        card.update(cx, |card, cx| {
            card.editor()
                .update(cx, |editor, cx| editor.insert_text("See you soon", cx));
        });
        shell.pick_template(cx);
    });
    cx.run_until_parked();
    let row = cx.debug_bounds("template-from-mail").expect("row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let stored = templates(&db);
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[1].body_text, "See you soon");
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Settings);
        let card = shell.email_sheet.read(cx).reply_card().expect("card");
        assert_eq!(card.read(cx).snapshot(cx).text_body, "See you soon");
    });
    // The editor of the new template is open. Quitting keeps what was typed.
    let name = cx.debug_bounds("template-name").expect("editor");
    cx.simulate_click(name.center(), gpui::Modifiers::default());
    cx.simulate_input("Goodbye");
    assert_eq!(templates(&db)[1].name, "");
    shell.update(cx, |shell, cx| shell.save_open_template(cx));
    assert!(templates(&db).iter().any(|t| t.name == "Goodbye"));
    assert_eq!(templates(&db).len(), 2);
}
