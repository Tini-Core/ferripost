//! Which address a mail goes out as, from the composer to the outbox: an
//! answer uses the one that was written to, and none ever takes the place of
//! another without a question.

use std::time::Duration;

use ferripost_db::repos;
use ferripost_mail::outbox::OutboxPayload;
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::accounts::reload_accounts;
use super::drafts_tests::{Desk, desk, mail};
use crate::composer::{Composer, ReplyMode, RestoredDraft, SendBlocker};
use crate::shell::Shell;

const MAIN: &str = "synthetic@example.invalid";
const SALES: &str = "sales@example.invalid";
const TOM: &str = "tom@orchard.example";

/// The account also writes as sales@, where Tom's question went to.
fn with_sales() -> (Desk, i64) {
    let desk = desk();
    let sales = desk
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,to_json,date,body_state)
                 SELECT account_id,id,8,'offer','Offer',?1,
                        json_array(json_object('address','Sales@example.invalid')),3000,'full'
                 FROM folders LIMIT 1",
                [TOM],
            )?;
            repos::add_sender_address(tx, desk.account, SALES, "Linden Sales")
        })
        .expect("sales");
    (desk, sales)
}

impl Desk {
    /// The sender of every queued mail, oldest first.
    fn senders(&self) -> Vec<String> {
        self.db
            .read(|conn| {
                let mut all = conn.prepare(
                    "SELECT payload_json FROM outbox WHERE state = 'pending' ORDER BY id",
                )?;
                let rows = all.query_map([], |row| row.get::<_, String>(0))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .expect("queued")
            .iter()
            .map(|json| OutboxPayload::read(json).expect("payload"))
            .map(|payload| payload.from.expect("a sender"))
            .collect()
    }

    fn remove(&self, sender: i64, shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        self.db
            .write(|tx| repos::remove_sender_address(tx, sender))
            .expect("removed");
        shell.update(cx, reload_accounts);
        cx.run_until_parked();
    }
}

fn written_as(from: &str) -> RestoredDraft {
    RestoredDraft {
        account_id: Some(1),
        from: Some(from.to_owned()),
        ..mail("Offer")
    }
}

fn press<C: Composer>(composer: &Entity<C>, cx: &mut VisualTestContext) -> Option<SendBlocker> {
    cx.executor().advance_clock(Duration::from_secs(1));
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    composer.read_with(cx, |composer, _| composer.last_send_blocked())
}

fn sender_of<C: Composer>(composer: &Entity<C>, cx: &mut VisualTestContext) -> String {
    composer.read_with(cx, |composer, cx| composer.envelope(cx).from_addr)
}

fn reply(
    shell: &Entity<Shell>,
    thread: &str,
    cx: &mut VisualTestContext,
) -> Entity<crate::composer::ReplyComposerCard> {
    shell.update(cx, |shell, cx| shell.jump_to_thread(thread, cx));
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.open_inline_reply_for_thread(thread, ReplyMode::Reply, cx);
    });
    cx.run_until_parked();
    let card = shell.read_with(cx, |shell, cx| shell.email_sheet.read(cx).reply_card());
    card.expect("open reply")
}

#[gpui::test]
fn a_reply_comes_from_the_address_that_was_written_to(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let (shell, cx) = desk.start(cx);
    let card = reply(&shell, "offer", cx);
    assert_eq!(sender_of(&card, cx), SALES);
    assert!(cx.debug_bounds("reply-from").is_some(), "it can be changed");
    card.update(cx, |card, cx| {
        let editor = card.editor();
        editor.update(cx, |editor, cx| editor.insert_text("Here it is", cx));
    });
    assert_eq!(press(&card, cx), None);
    assert_eq!(desk.senders(), [SALES]);
    let toast = shell.read_with(cx, |shell, _| shell.toasts.current.clone());
    let text = toast.expect("countdown").text;
    assert!(text.contains(SALES), "{text}");

    // Taken back, it is still a mail of sales@.
    shell.update(cx, |shell, cx| assert!(shell.undo_last_send(cx)));
    cx.run_until_parked();
    let card = shell.read_with(cx, |shell, cx| shell.email_sheet.read(cx).reply_card());
    assert_eq!(sender_of(&card.expect("card"), cx), SALES);

    let card = reply(&shell, "thread-1", cx);
    assert_eq!(sender_of(&card, cx), MAIN);
}

#[gpui::test]
fn a_reply_keeps_the_address_that_was_chosen(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let (shell, cx) = desk.start(cx);
    let card = reply(&shell, "offer", cx);
    card.update(cx, |card, cx| {
        let picker = card.sender_picker();
        picker.update(cx, |picker, cx| {
            picker.select_sender(desk.account, Some(MAIN), cx);
        });
        let editor = card.editor();
        editor.update(cx, |editor, cx| editor.insert_text("Privately", cx));
    });
    shell.update(cx, |shell, cx| shell.close_inline_reply(true, cx));
    let card = reply(&shell, "offer", cx);
    assert_eq!(sender_of(&card, cx), MAIN);
    assert_eq!(press(&card, cx), None);
    assert_eq!(desk.senders(), [MAIN]);
}

#[gpui::test]
fn a_draft_of_a_removed_address_asks_before_it_goes_out(cx: &mut TestAppContext) {
    let (desk, sales) = with_sales();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&written_as(SALES), cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    assert_eq!(sender_of(&sheet, cx), SALES);

    desk.remove(sales, &shell, cx);
    assert_eq!(sender_of(&sheet, cx), MAIN);
    let question = Some(SendBlocker::OtherSender(MAIN.to_owned()));
    assert_eq!(press(&sheet, cx), question);
    assert!(desk.senders().is_empty());

    // The question is not forgotten when the draft is opened again.
    let draft = sheet.read_with(cx, |sheet, cx| sheet.snapshot(cx));
    assert_eq!(draft.from.as_deref(), Some(SALES));
    shell.update(cx, |shell, cx| shell.open_compose(&draft, cx));
    assert_eq!(press(&sheet, cx), question);
    assert_eq!(press(&sheet, cx), None, "confirmed");
    assert_eq!(desk.senders(), [MAIN]);
}

#[gpui::test]
fn choosing_a_sender_answers_the_question(cx: &mut TestAppContext) {
    let (desk, sales) = with_sales();
    let (shell, cx) = desk.start(cx);
    desk.remove(sales, &shell, cx);
    shell.update(cx, |shell, cx| shell.open_compose(&written_as(SALES), cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    assert!(press(&sheet, cx).is_some());
    sheet.update(cx, |sheet, cx| {
        let picker = sheet.from_picker();
        picker.update(cx, |picker, cx| picker.select(desk.account, cx));
    });
    assert_eq!(press(&sheet, cx), None);
    assert_eq!(desk.senders(), [MAIN]);
}

#[gpui::test]
fn a_mail_of_a_removed_account_asks_too(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let (shell, cx) = desk.start(cx);
    for from in [None, Some("gone@example.invalid".to_owned())] {
        let draft = RestoredDraft {
            account_id: Some(99),
            from,
            ..mail("Offer")
        };
        shell.update(cx, |shell, cx| shell.open_compose(&draft, cx));
        let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
        let question = Some(SendBlocker::OtherSender(MAIN.to_owned()));
        assert_eq!(press(&sheet, cx), question);
    }
    assert!(desk.senders().is_empty());
}

#[gpui::test]
fn the_next_mail_starts_with_the_own_address(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&written_as(SALES), cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    assert_eq!(press(&sheet, cx), None);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Next"), cx));
    assert_eq!(press(&sheet, cx), None);
    assert_eq!(desk.senders(), [SALES, MAIN]);
}

#[gpui::test]
fn a_mail_is_not_queued_for_an_address_that_is_gone(cx: &mut TestAppContext) {
    let (desk, sales) = with_sales();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&written_as(SALES), cx));
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    // The window does not know it yet.
    desk.db
        .write(|tx| repos::remove_sender_address(tx, sales))
        .expect("removed");
    assert_eq!(press(&sheet, cx), Some(SendBlocker::SendFailed));
    assert!(desk.senders().is_empty());
}

#[gpui::test]
fn a_forwarded_mail_and_a_reminder_keep_their_address(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let sent: i64 = desk
        .db
        .write(|tx| {
            Ok(tx.query_row(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,to_json,date)
                 SELECT account_id,id,9,'offer','Offer',?1,
                        json_array(json_object('address',?2)),4000
                 FROM folders LIMIT 1 RETURNING id",
                [SALES, TOM],
                |row| row.get(0),
            )?)
        })
        .expect("sent");
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("offer", cx);
        shell.forward_thread(cx);
    });
    cx.run_until_parked();
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    assert_eq!(sender_of(&sheet, cx), SALES);

    let remind = |shell: &mut Shell, cx: &mut gpui::Context<Shell>| {
        shell.send_waiting_nudge(sent, "Any news?", "<p>Any news?</p>", cx);
    };
    shell.update(cx, remind);
    assert_eq!(desk.senders(), [SALES]);
    // Under another address it would not go out at all.
    desk.db
        .write(|tx| Ok(tx.execute("UPDATE messages SET from_addr = 'old@example.invalid'", [])?))
        .expect("old");
    shell.update(cx, remind);
    assert_eq!(desk.senders(), [SALES]);
}

#[gpui::test]
fn the_built_signature_names_the_sender(cx: &mut TestAppContext) {
    let (desk, _) = with_sales();
    let config = r#"{"blocks":["name","email"],"values":{"name":"Lena","email":"synthetic@example.invalid"}}"#;
    desk.db
        .write(|tx| repos::set_setting(tx, &format!("sig.{}", desk.account), config))
        .expect("signature");
    let (shell, cx) = desk.start(cx);
    let text = |from: &str, cx: &mut VisualTestContext| {
        let signature = shell.read_with(cx, |shell, _| {
            shell.load_signature_for_account(desk.account, from)
        });
        signature.expect("signature").text()
    };
    assert_eq!(text(MAIN, cx), format!("Lena\n{MAIN}"));
    assert_eq!(text(SALES, cx), format!("Lena\n{SALES}"));
}
