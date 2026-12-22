use std::sync::Arc;

use ferripost_core::MailOutcome;
use ferripost_db::{DbHandle, repos, repos::OutboxState};
use ferripost_mail::outbox::{OutboxPayload, SendOutcome};
use ferripost_mail::smtp::{RejectedRecipient, SendResult};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::bare_subject;
use crate::app::background::outbox::book_outcome;
use crate::app::draft_store;
use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
use crate::composer::{OutgoingAttachment, ReplyMode, RestoredDraft, RichDocument};
use crate::lists::{EchoState, Mbox};
use crate::shell::{Shell, ShellView};

fn queued(db: &DbHandle) -> repos::OutboxRecord {
    let id = db
        .read(|c| c.query_row("SELECT max(id) FROM outbox", [], |row| row.get(0)))
        .expect("a queued mail");
    db.read_err(|c| repos::get_outbox(c, id))
        .expect("read")
        .expect("row")
}

fn draft_text(db: &DbHandle) -> Option<String> {
    db.read_err(|c| repos::get_draft(c, "thread-1"))
        .expect("read")
        .map(|draft| draft.text)
}

fn lists_thread(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| {
        let list = shell.inbox_list.read(cx);
        list.rows.iter().any(|row| row.thread_key == "thread-1")
    })
}

/// Answers the seeded thread with a file and an extra recipient.
fn send_reply(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("thread-1", cx);
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        let card = shell.email_sheet.read(cx).reply_card().expect("card");
        card.update(cx, |card, cx| {
            card.editor().update(cx, |editor, cx| {
                editor.set_document(RichDocument::from_plain_text("A synthetic reply"), cx);
            });
            card.restore(
                &RestoredDraft {
                    to: vec!["friend@example.invalid".to_owned()],
                    bcc: vec!["quiet@example.invalid".to_owned()],
                    subject: "Another subject".to_owned(),
                    attachments: vec![OutgoingAttachment::in_memory(
                        "k".to_owned(),
                        "plan.txt".to_owned(),
                        "text/plain".to_owned(),
                        b"plan".to_vec(),
                    )],
                    ..RestoredDraft::default()
                },
                cx,
            );
            card.send(cx);
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_reply_hides_its_thread_and_undo_brings_all_of_it_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    assert!(lists_thread(&shell, cx));

    send_reply(&shell, cx);
    assert!(!lists_thread(&shell, cx), "hidden while the reply waits");
    assert_eq!(draft_text(&db), None);

    shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    assert_eq!(queued(&db).state, OutboxState::Canceled);
    assert!(lists_thread(&shell, cx));
    shell.read_with(cx, |shell, cx| {
        let card = shell.email_sheet.read(cx).reply_card().expect("open reply");
        let card = card.read(cx);
        let editor = card.editor();
        assert_eq!(
            editor.read(cx).document().to_plain_text(),
            "A synthetic reply"
        );
        assert_eq!(card.subject(), "Another subject");
        assert_eq!(card.attachments().len(), 1);
    });
}

#[gpui::test]
fn the_thread_is_archived_once_the_reply_is_out(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    send_reply(&shell, cx);
    let id = queued(&db).id;
    let archived = || -> i64 {
        db.read(|c| c.query_row("SELECT count(*) FROM op_queue", [], |row| row.get(0)))
            .expect("count")
    };
    assert_eq!(archived(), 0, "nothing is archived before the mail is out");

    shell.update(cx, |shell, cx| {
        shell
            .inbox_list
            .update(cx, |list, _| list.mbox = Mbox::Sent);
        shell.show_echoes(cx);
        let echoes = shell.inbox_list.read(cx).echoes.clone();
        assert_eq!(echoes.len(), 1);
        assert_eq!(echoes[0].state, EchoState::Sending);
        shell.mail_finished(id, MailOutcome::Sent, false, cx);
    });
    cx.run_until_parked();
    assert!(archived() > 0);
}

#[gpui::test]
fn a_failed_reply_shows_its_thread_and_opens_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    send_reply(&shell, cx);
    let row = queued(&db);
    let payload: OutboxPayload = serde_json::from_str(&row.payload_json).expect("payload");
    let failed = SendOutcome::Failed("550 no".to_owned());
    db.write_err(|tx| book_outcome(tx, &row, &payload, &failed, 1))
        .expect("booked");
    shell.update(cx, |shell, cx| {
        shell.mail_finished(row.id, MailOutcome::Failed, false, cx);
    });
    cx.run_until_parked();
    assert_eq!(draft_text(&db).as_deref(), Some("A synthetic reply"));
    assert!(lists_thread(&shell, cx));
    shell.update(cx, |shell, cx| {
        let toast = shell.toasts.current.clone().expect("the failure is shown");
        let action = toast.action.expect("a way to the draft");
        shell.run_toast_command(action.command, cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert!(shell.email_sheet.read(cx).reply_card().is_some());
    });
}

#[gpui::test]
fn a_damaged_mail_can_be_taken_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    send_reply(&shell, cx);
    let id = queued(&db).id;
    db.write(|tx| {
        tx.execute(
            "UPDATE outbox SET payload_json = '{\"to\":7,\"textBody\":\"what is left\"}'",
            [],
        )
    })
    .expect("damage");
    shell.update(cx, |shell, cx| shell.undo_send(id, cx));
    cx.run_until_parked();
    assert_eq!(queued(&db).state, repos::OutboxState::Canceled);
    let kept: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT count(*) FROM drafts WHERE text = 'what is left'",
                [],
                |row| row.get(0),
            )
        })
        .expect("drafts");
    assert_eq!(kept, 1);
}

#[gpui::test]
fn an_unsent_mail_makes_room_and_comes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let named = |subject: &str| RestoredDraft {
        subject: subject.to_owned(),
        text_body: "text".to_owned(),
        ..RestoredDraft::default()
    };
    shell.update(cx, |shell, cx| {
        shell.open_compose(&named("First"), cx);
        shell.open_compose(&named("Second"), cx);
        assert_eq!(shell.view(cx), ShellView::Compose);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "Second");
        shell.bring_back_draft(cx);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "First");
    });
}

fn payload() -> OutboxPayload {
    serde_json::from_value(serde_json::json!({
        "to": ["guest@example.invalid", "gone@example.invalid"],
        "subject": "Plan",
        "textBody": "text",
        "draft": {"thread_key": null, "text": "typed", "html": ""},
        "icalEvent": {"method": "REQUEST", "content": "BEGIN:VCALENDAR"},
    }))
    .expect("payload")
}

#[test]
fn the_books_know_the_copy_the_guests_and_the_draft() {
    let db = Arc::new(DbHandle::open_in_memory().expect("db"));
    let (account, _, _) = seed_mail(&db).expect("seed");
    let payload = payload();
    let row = db
        .write_err(|tx| {
            tx.execute("UPDATE accounts SET provider = 'imap'", [])?;
            let json = serde_json::to_string(&payload)?;
            let id = repos::enqueue_outbox(tx, account, &json, 0, "<a@example.invalid>")?;
            ferripost_dav::itip::record_queued_mail(tx, "uid", &payload.to, "REQUEST", id, 1)?;
            Ok::<_, ferripost_db::DbError>(repos::get_outbox(tx, id)?.expect("row"))
        })
        .expect("queued");
    let sent = SendOutcome::Sent(SendResult {
        rejected: vec![RejectedRecipient {
            address: "Gone@example.invalid".to_owned(),
            code: Some(550),
            response: "unknown user".to_owned(),
        }],
        sent_copy: Some(b"raw".to_vec()),
    });
    db.write_err(|tx| book_outcome(tx, &row, &payload, &sent, 2))
        .expect("booked");
    let ops: Vec<String> = db
        .read_err(|c| repos::list_ready_ops(c, account, i64::MAX))
        .expect("ops")
        .into_iter()
        .map(|op| op.payload_json)
        .collect();
    assert_eq!(ops.len(), 1);
    assert!(ops[0].contains("\\\\Sent"), "{}", ops[0]);
    let states: Vec<_> = db
        .read(|c| ferripost_dav::itip::list_delivery(c, "uid"))
        .expect("delivery")
        .into_iter()
        .map(|d| (d.recipient, d.state.as_str(), d.code))
        .collect();
    assert_eq!(
        states,
        [
            (
                "gone@example.invalid".to_owned(),
                "rejected",
                Some("550".to_owned())
            ),
            ("guest@example.invalid".to_owned(), "sent", None),
        ]
    );
    assert!(db.read_err(repos::list_drafts).expect("read").is_empty());

    let failed = SendOutcome::Failed("no".to_owned());
    db.write_err(|tx| book_outcome(tx, &row, &payload, &failed, 3))
        .expect("booked");
    let draft = db
        .read_err(|c| draft_store::load(c, &draft_store::unsent_key(&row)))
        .expect("read")
        .expect("the draft is back")
        .draft;
    assert_eq!(
        (draft.subject.as_str(), draft.text_body.as_str()),
        ("Plan", "typed")
    );
}

#[test]
fn subjects_match_without_their_prefixes() {
    assert_eq!(bare_subject(" Re: AW: Fwd: Plan "), "plan");
    assert_eq!(bare_subject("Reise"), "reise");
}

/// A new meeting waits for the upload; then its invitation goes to the outbox
/// with the calendar part.
#[gpui::test]
fn invitation_mail_follows_the_upload(cx: &mut TestAppContext) {
    use crate::app::calendar_organizer::InvitationOutbox;
    use crate::calendar_ui::{CalendarAttendee, SaveEventRequest};

    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (mail_account, _, _) = seed_mail(&db).expect("seed");
    let calendar_id = crate::app::wiring_tests::seed_calendar(&db).expect("calendar");
    db.write(|tx| {
        tx.execute(
            "UPDATE cal_accounts SET mail_account_id = ?1",
            [mail_account],
        )
    })
    .expect("link");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let mut request = SaveEventRequest::new(crate::app::wiring_tests::sample_event(calendar_id));
    request.attendees = vec![CalendarAttendee {
        email: "guest@example.invalid".into(),
        name: None,
        role: "REQ-PARTICIPANT".into(),
        partstat: "NEEDS-ACTION".into(),
        rsvp: true,
    }];
    request.notify_attendees = Some(true);
    shell.update(cx, |shell, cx| {
        shell.save_calendar_event_request(&request, None, cx);
    });
    cx.run_until_parked();

    let flush = || {
        let outbox = InvitationOutbox(&services.outbox);
        db.write_err(|tx| ferripost_dav::itip::flush_itip_queue(tx, 42, &outbox, 1_000))
            .expect("flush")
    };
    assert_eq!(flush(), 0, "nothing leaves before the upload");
    db.write(|tx| tx.execute("DELETE FROM cal_pending_ops", []))
        .expect("uploaded");
    assert_eq!(flush(), 1);
    assert_eq!(flush(), 0, "only once");

    let payload: String = db
        .read(|conn| conn.query_row("SELECT payload_json FROM outbox", [], |row| row.get(0)))
        .expect("one mail");
    let payload: OutboxPayload = serde_json::from_str(&payload).expect("payload");
    assert_eq!(payload.to, ["guest@example.invalid"]);
    let calendar = payload.calendar.expect("calendar part");
    assert_eq!(calendar.method, "REQUEST");
    assert!(calendar.content.contains("guest@example.invalid"));
}
