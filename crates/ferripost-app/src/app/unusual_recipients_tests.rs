//! The question about recipients that a mail is probably not meant for, from
//! the address field to the outbox.

use std::time::Duration;

use ferripost_core::UnusualRecipient;
use ferripost_db::{DbHandle, repos};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::composer::{Composer as _, ReplyMode, RestoredDraft, SendBlocker};
use crate::shell::Shell;

const TOM: &str = "tom@orchard.example";
const TEAM: [&str; 2] = ["ben@linden.example", "ida@linden.example"];

/// The account works at linden.example and has a conversation with Ben.
fn seed_work(db: &DbHandle) {
    let (account, folder, _) = seed_mail(db).expect("seed");
    db.write(|tx| {
        tx.execute(
            "UPDATE accounts SET email = 'Clara@linden.example' WHERE id = ?1",
            [account],
        )?;
        tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,to_json,date,body_state)
             VALUES(?1,?2,7,'team','Margins','ben@linden.example',
                    '[{\"address\":\"clara@linden.example\"}]',3000,'full')",
            [account, folder],
        )?;
        tx.execute(
            "INSERT INTO contact_stats(account_id,addr,sent_count) VALUES(?1,'tom@orchard.example',2)",
            [account],
        )?;
        Ok(())
    })
    .expect("work mail");
}

fn queued(db: &DbHandle) -> i64 {
    let count = "SELECT count(*) FROM outbox WHERE state = 'pending'";
    db.read(|conn| Ok(conn.query_row(count, [], |row| row.get(0))?))
        .expect("count")
}

fn write(shell: &Entity<Shell>, to: &[&str], cx: &mut VisualTestContext) {
    let draft = RestoredDraft {
        to: to.iter().map(|address| (*address).to_owned()).collect(),
        subject: "Margins".to_owned(),
        text_body: "Our numbers".to_owned(),
        ..RestoredDraft::default()
    };
    shell.update(cx, |shell, cx| shell.open_compose(&draft, cx));
    cx.run_until_parked();
}

/// Presses Send in the new mail and returns what it asks.
fn press(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<SendBlocker> {
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    sheet.update(cx, |sheet, cx| sheet.send(cx));
    cx.run_until_parked();
    sheet.read_with(cx, |sheet, _| sheet.last_send_blocked())
}

fn new_together(address: &str) -> Option<SendBlocker> {
    Some(SendBlocker::UnusualRecipient(
        UnusualRecipient::NewTogether {
            addresses: vec![address.to_owned()],
            company: "linden.example".to_owned(),
        },
    ))
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn somebody_new_among_colleagues_is_asked_about_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    write(&shell, &[TEAM[0], TEAM[1], TOM], cx);
    assert_eq!(press(&shell, cx), new_together(TOM));
    assert_eq!(press(&shell, cx), new_together(TOM), "a held key");
    assert_eq!(queued(&db), 0);
    cx.executor().advance_clock(Duration::from_secs(1));
    assert_eq!(press(&shell, cx), None);
    assert_eq!(queued(&db), 1);

    write(&shell, &[TEAM[0], TEAM[1], TOM], cx);
    assert_eq!(press(&shell, cx), None, "they were on a mail together");
    assert_eq!(queued(&db), 2);
}

#[gpui::test]
fn a_mail_taken_back_asks_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    write(&shell, &[TEAM[0], TEAM[1], TOM], cx);
    press(&shell, cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    assert_eq!(press(&shell, cx), None);
    shell.update(cx, |shell, cx| assert!(shell.undo_last_send(cx)));
    cx.run_until_parked();
    assert_eq!(queued(&db), 0);
    assert_eq!(press(&shell, cx), new_together(TOM));
}

#[gpui::test]
fn one_click_takes_them_out_and_sends_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    write(&shell, &[TEAM[0], TEAM[1], TOM], cx);
    press(&shell, cx);
    cx.run_until_parked();
    click("fix-recipients", cx);
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    sheet.read_with(cx, |sheet, cx| {
        assert_eq!(sheet.recipient_addresses(cx), TEAM);
        assert_eq!(sheet.last_send_blocked(), None);
    });
    assert_eq!(queued(&db), 0);
    assert_eq!(press(&shell, cx), None);
    assert_eq!(queued(&db), 1);
}

#[gpui::test]
fn a_mistyped_address_is_corrected_with_one_click(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    write(&shell, &[], cx);
    // Still in the text field, and not yet an address of its own.
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let to = sheet.read_with(cx, |sheet, _| sheet.address_fields().remove(0));
    to.update(cx, |to, cx| to.set_text("Tom@orchrad.example", cx));
    let Some(SendBlocker::UnusualRecipient(found)) = press(&shell, cx) else {
        panic!("the slip is found");
    };
    assert_eq!(found.addresses(), ["tom@orchrad.example"]);
    click("fix-recipients", cx);
    to.read_with(cx, |to, _| assert_eq!(to.all_addresses(), [TOM]));
    assert_eq!(queued(&db), 0);
    assert_eq!(press(&shell, cx), None);
    assert_eq!(queued(&db), 1);
}

#[gpui::test]
fn a_reply_and_a_forward_ask_before_a_conversation_leaves_the_company(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let leaves = Some(SendBlocker::UnusualRecipient(
        UnusualRecipient::LeavesCompany {
            addresses: vec![TOM.to_owned()],
            company: "linden.example".to_owned(),
        },
    ));

    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("team", cx);
        shell.open_inline_reply_for_thread("team", ReplyMode::Reply, cx);
    });
    cx.run_until_parked();
    let card = shell.read_with(cx, |shell, cx| {
        shell.email_sheet.read(cx).reply_card().expect("card")
    });
    card.update(cx, |card, cx| {
        card.editor()
            .update(cx, |editor, cx| editor.insert_text("Look", cx));
        card.recipient_fields()[2].update(cx, |extra, cx| extra.add_chip(TOM, cx));
        card.send(cx);
        assert_eq!(card.last_send_blocked(), leaves);
        let Some(SendBlocker::UnusualRecipient(found)) = &leaves else {
            return;
        };
        card.fix_recipients(found, cx);
        assert_eq!(card.recipient_addresses(cx), [TEAM[0]]);
    });
    shell.update(cx, |shell, cx| shell.close_inline_reply(false, cx));
    cx.run_until_parked();

    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("team", cx);
        shell.forward_thread(cx);
    });
    cx.run_until_parked();
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let to = sheet.read_with(cx, |sheet, _| sheet.address_fields().remove(0));
    to.update(cx, |to, cx| to.set_chips(&[TOM.to_owned()], cx));
    assert_eq!(press(&shell, cx), leaves);
    to.update(cx, |to, cx| to.set_chips(&[TEAM[1].to_owned()], cx));
    assert_eq!(press(&shell, cx), None, "a colleague may read it");
    assert_eq!(queued(&db), 1);
}

#[gpui::test]
fn whoever_was_on_a_mail_with_the_team_is_no_surprise(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    db.write(|tx| {
        let id = tx.query_row(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,to_json,cc_json,date)
             SELECT account_id,folder_id,8,'old','Tom@orchard.example',
                    '[{\"address\":\"clara@linden.example\"}]','[{\"address\":\"ben@linden.example\"}]',5
             FROM messages WHERE thread_key = 'team' RETURNING id",
            [],
            |row| row.get(0),
        )?;
        repos::refresh_message_search_index(tx, id)
    })
    .expect("old mail");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    // His colleague is new, but the mail goes to his company anyway.
    let more = ["max@linden.example", "eva@linden.example"];
    let ada = "ada@orchard.example";
    write(&shell, &[TEAM[0], TEAM[1], more[0], more[1], TOM, ada], cx);
    assert_eq!(press(&shell, cx), None);
    assert_eq!(queued(&db), 1);
}

/// The second press would answer a question that nobody could read.
#[gpui::test]
fn the_question_moves_into_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_work(&db);
    let (shell, cx) = test_shell(cx, services);
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(600.)));
    cx.run_until_parked();
    let visible = |cx: &mut VisualTestContext| {
        let warning = cx.debug_bounds("send-warning").expect("a question");
        warning.top() >= gpui::px(0.) && warning.bottom() <= gpui::px(600.)
    };

    write(&shell, &[TEAM[0], TEAM[1], TOM], cx);
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    let long = "One more line\n".repeat(80);
    let editor = sheet.read_with(cx, |sheet, _| sheet.editor());
    editor.update(cx, |editor, cx| editor.insert_text(&long, cx));
    cx.run_until_parked();
    assert_eq!(press(&shell, cx), new_together(TOM));
    cx.run_until_parked();
    assert!(visible(cx));

    shell.update(cx, |shell, cx| {
        shell.set_view(crate::shell::ShellView::Inbox, cx);
        shell.jump_to_thread("team", cx);
        shell.open_inline_reply_for_thread("team", ReplyMode::Reply, cx);
    });
    cx.run_until_parked();
    let card = shell.read_with(cx, |shell, cx| {
        shell.email_sheet.read(cx).reply_card().expect("card")
    });
    card.update(cx, |card, cx| {
        card.editor()
            .update(cx, |editor, cx| editor.insert_text(&long, cx));
        card.recipient_fields()[2].update(cx, |extra, cx| extra.add_chip(TOM, cx));
        card.send(cx);
        assert!(card.last_send_blocked().is_some());
    });
    cx.run_until_parked();
    assert!(visible(cx));
}
