//! No text gets lost, and no mail goes out unseen: drafts, discarding,
//! restarts and mails of unknown fate, through the whole shell.

use std::sync::Arc;

use ferripost_db::{DbHandle, repos, repos::OutboxState};
use ferripost_mail::outbox::{DraftCopy, OutboxPayload};
use gpui::{Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

use super::draft_store;
use super::services::LiveAppServices;
use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::chrome::ToastCommand;
use crate::composer::{
    Composer as _, OutgoingAttachment, ReplyMode, RestoredDraft, RichDocument, SendBlocker,
};
use crate::shell::{Shell, ShellView};

pub(super) struct Desk {
    dir: TempDir,
    services: Arc<LiveAppServices>,
    pub(super) db: Arc<DbHandle>,
    pub(super) account: i64,
}

pub(super) fn desk() -> Desk {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, _, _) = seed_mail(&db).expect("seed");
    Desk {
        dir,
        services,
        db,
        account,
    }
}

impl Desk {
    pub(super) fn start<'a>(
        &self,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = test_shell(cx, self.services.clone());
        cx.run_until_parked();
        (shell, cx)
    }

    pub(super) fn texts(&self) -> Vec<String> {
        let drafts = self.db.read_err(repos::list_drafts).expect("drafts");
        let mut texts: Vec<_> = drafts.into_iter().map(|draft| draft.text).collect();
        texts.sort();
        texts
    }

    pub(super) fn outbox(&self) -> Vec<(i64, OutboxState, i64)> {
        let ids: Vec<i64> = self
            .db
            .read(|c| {
                let mut all = c.prepare("SELECT id FROM outbox ORDER BY id")?;
                let ids = all.query_map([], |row| row.get(0))?;
                Ok(ids.collect::<rusqlite::Result<_>>()?)
            })
            .expect("ids");
        let row = |id| self.db.read_err(|c| repos::get_outbox(c, id));
        let rows = ids
            .into_iter()
            .map(|id| row(id).expect("read").expect("row"));
        rows.map(|row| (row.id, row.state, row.send_at)).collect()
    }

    pub(super) fn queue(&self, payload: &OutboxPayload, send_at: i64) -> i64 {
        let json = serde_json::to_string(payload).expect("json");
        let id = format!("<{}@example.invalid>", payload.subject);
        self.db
            .write_err(|tx| repos::enqueue_outbox(tx, self.account, &json, send_at, &id))
            .expect("queued")
    }
}

pub(super) fn mail(subject: &str) -> RestoredDraft {
    RestoredDraft {
        to: vec!["friend@example.invalid".to_owned()],
        bcc: vec!["quiet@example.invalid".to_owned()],
        subject: subject.to_owned(),
        text_body: format!("text of {subject}"),
        attachments: vec![OutgoingAttachment::in_memory(
            format!("file-{subject}"),
            "plan.txt".to_owned(),
            "text/plain".to_owned(),
            b"plan".to_vec(),
        )],
        ..RestoredDraft::default()
    }
}

pub(super) fn payload(subject: &str) -> OutboxPayload {
    serde_json::from_value(serde_json::json!({
        "to": ["friend@example.invalid"],
        "subject": subject,
        "textBody": format!("text of {subject}"),
    }))
    .expect("payload")
}

/// What the compose view holds, without what the restore fills in by itself.
pub(super) fn in_sheet(shell: &Entity<Shell>, cx: &VisualTestContext) -> RestoredDraft {
    shell.read_with(cx, |shell, cx| {
        let mut draft = shell.compose_sheet.read(cx).snapshot(cx);
        draft.account_id = None;
        draft.from = None;
        draft.html_body.clear();
        draft
    })
}

fn now() -> i64 {
    chrono::Local::now().timestamp_millis()
}

#[gpui::test]
fn a_new_mail_survives_a_crash_with_its_files(cx: &mut TestAppContext) {
    let desk = desk();
    let long = RestoredDraft {
        text_body: ["a line of text"; 4_000].join("\n"),
        ..mail("Long")
    };
    let (shell, cx) = desk.start(cx);
    // Opening it is enough: nothing is saved on the way out.
    shell.update(cx, |shell, cx| shell.open_compose(&long, cx));
    drop(shell);

    let (again, cx) = test_shell(cx, desk.services.clone());
    cx.run_until_parked();
    again.update(cx, |shell, cx| shell.new_compose(cx));
    assert!(in_sheet(&again, cx) == long);
}

#[gpui::test]
fn a_reply_keeps_recipients_subject_and_files(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    let reply = |shell: &mut Shell, cx: &mut gpui::Context<Shell>| {
        shell.jump_to_thread("thread-1", cx);
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        shell.email_sheet.read(cx).reply_card().expect("card")
    };
    let wanted = mail("Another subject");
    shell.update(cx, |shell, cx| {
        let card = reply(shell, cx);
        card.update(cx, |card, cx| card.restore(&wanted, true, cx));
        shell.close_inline_reply(true, cx);
        let card = reply(shell, cx);
        let kept = card.read(cx).snapshot(cx);
        assert_eq!(kept.to, wanted.to);
        assert_eq!(kept.bcc, wanted.bcc);
        assert_eq!(kept.subject, wanted.subject);
        assert_eq!(kept.attachments, wanted.attachments);
    });
}

#[gpui::test]
fn many_new_mails_wait_side_by_side(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    let subjects = ["1", "2", "3", "4"];
    shell.update(cx, |shell, cx| {
        for subject in subjects {
            shell.open_compose(&mail(subject), cx);
        }
    });
    let all: Vec<String> = subjects.map(|s| format!("text of {s}")).to_vec();
    assert_eq!(desk.texts(), all);
    // Each opens again, and the one before it makes room.
    for subject in subjects {
        shell.update(cx, |shell, cx| {
            let drafts = desk.db.read_err(repos::list_drafts).expect("drafts");
            let text = format!("text of {subject}");
            let draft = drafts.into_iter().find(|d| d.text == text).expect("listed");
            shell.open_draft(&draft.thread_key, cx);
        });
        assert!(in_sheet(&shell, cx) == mail(subject), "{subject}");
        assert_eq!(desk.texts(), all);
    }
}

#[gpui::test]
fn a_discarded_mail_comes_back_whole(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Plan"), cx));
    // Typed a moment ago and not saved yet.
    shell.update(cx, |shell, cx| {
        let sheet = shell.compose_sheet.clone();
        sheet.update(cx, |sheet, cx| {
            let text = RichDocument::from_plain_text("changed");
            sheet.editor().update(cx, |e, cx| e.set_document(text, cx));
            sheet.discard(cx);
        });
    });
    cx.run_until_parked();
    assert!(desk.texts().is_empty());
    assert!(in_sheet(&shell, cx).is_empty());
    shell.update(cx, |shell, cx| {
        let toast = shell.toasts.current.clone().expect("a way back");
        let command = toast.action.expect("undo").command;
        assert_eq!(command, ToastCommand::UndoDiscard);
        // Another mail is begun before the user notices.
        shell.open_compose(&mail("Other"), cx);
        shell.run_toast_command(command, cx);
    });
    let back = in_sheet(&shell, cx);
    assert_eq!(
        (back.subject.as_str(), back.text_body.as_str()),
        ("Plan", "changed")
    );
    assert_eq!(back.attachments, mail("Plan").attachments);
    assert_eq!(desk.texts(), ["changed", "text of Other"]);
}

#[gpui::test]
fn an_empty_reply_never_deletes_a_draft_it_did_not_show(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| {
        shell.jump_to_thread("thread-1", cx);
        shell.open_inline_reply_for_thread("thread-1", ReplyMode::Reply, cx);
        desk.db
            .write_err(|tx| repos::upsert_draft(tx, "thread-1", "from elsewhere", "", 1))
            .expect("draft");
        shell.close_inline_reply(true, cx);
    });
    assert_eq!(desk.texts(), ["from elsewhere"]);
}

#[gpui::test]
fn mail_from_an_earlier_run_waits_for_a_visible_countdown(cx: &mut TestAppContext) {
    let desk = desk();
    let past = now() - 3_600_000;
    let first = desk.queue(&payload("First"), past);
    let second = desk.queue(&payload("Second"), past);
    let due = |db: &DbHandle| {
        db.write_err(|tx| repos::claim_due_outbox(tx, now(), 5))
            .expect("claim")
    };
    assert!(due(&desk.db).is_empty(), "nothing leaves unseen");

    let started = now();
    let (shell, cx) = desk.start(cx);
    let rows = desk.outbox();
    assert!(rows[0].2 >= started + 15_000);
    assert!(rows[1].2 >= rows[0].2 + 15_000, "one after the other");
    assert!(due(&desk.db).is_empty());
    shell.update(cx, |shell, cx| {
        let toast = shell.toasts.current.clone().expect("a countdown");
        assert!(toast.text.contains("First"), "{}", toast.text);
        // The undo key means the one on the screen.
        shell.undo_last(cx);
    });
    cx.run_until_parked();
    let states: Vec<_> = desk.outbox().iter().map(|row| (row.0, row.1)).collect();
    assert_eq!(
        states,
        [
            (first, OutboxState::Canceled),
            (second, OutboxState::Pending)
        ]
    );
    assert_eq!(in_sheet(&shell, cx).text_body, "text of First");
}

#[gpui::test]
fn a_mail_of_unknown_fate_stays_until_the_user_settles_it(cx: &mut TestAppContext) {
    let desk = desk();
    let ids = ["Lost", "Arrived"].map(|subject| desk.queue(&payload(subject), now()));
    desk.db
        .write_err(|tx| {
            repos::claim_due_outbox(tx, now(), 5)?;
            for id in ids {
                repos::mark_outbox_unknown(tx, id, "gone")?;
            }
            Ok::<_, ferripost_db::DbError>(())
        })
        .expect("unknown");
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| {
        shell
            .inbox_list
            .update(cx, |list, _| list.mbox = crate::lists::Mbox::Sent);
        shell.show_echoes(cx);
        assert_eq!(shell.inbox_list.read(cx).echoes.len(), 2);
        shell.settle_unknown(ids[1], true, cx);
        assert!(shell.view(cx) != ShellView::Compose);
        shell.settle_unknown(ids[0], false, cx);
        // A second click finds nothing to do.
        shell.settle_unknown(ids[0], false, cx);
        assert!(shell.outgoing.is_empty());
    });
    assert_eq!(in_sheet(&shell, cx).text_body, "text of Lost");
    assert_eq!(desk.texts(), ["text of Lost"]);
    let states: Vec<_> = desk.outbox().iter().map(|row| row.1).collect();
    assert_eq!(states, [OutboxState::Error, OutboxState::Sent]);
}

#[gpui::test]
fn a_reminder_that_is_taken_back_keeps_its_text(cx: &mut TestAppContext) {
    let desk = desk();
    let mut reminder = payload("Re: Offer");
    reminder.draft = Some(DraftCopy {
        thread_key: Some("thread-1".to_owned()),
        text: "any news?".to_owned(),
        html: String::new(),
        follow_up: true,
    });
    desk.db
        .write_err(|tx| repos::upsert_draft(tx, "thread-1", "my answer", "", 1))
        .expect("draft");
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| {
        shell
            .queue_mail(desk.account, reminder, None, |_| Ok(()), cx)
            .expect("queued");
        assert!(!shell.is_about_to_leave("thread-1"), "the thread stays");
    });
    assert_eq!(desk.texts(), ["my answer"], "another draft is not touched");
    shell.update(cx, |shell, cx| {
        assert!(shell.undo_last_send(cx));
    });
    assert_eq!(desk.texts(), ["any news?", "my answer"]);
}

/// Files of a forwarded mail are fetched before it is queued. Meanwhile the
/// user can change their mind.
#[gpui::test]
fn a_mail_that_is_discarded_while_it_is_prepared_never_goes_out(cx: &mut TestAppContext) {
    let desk = desk();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    desk.services.set_tokio(runtime.handle().clone());
    let path = desk.dir.path().join("report.pdf");
    let attachment = desk
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO attachments (message_id, part_id, filename, size, local_path)
                 VALUES (1, '2', 'report.pdf', 4, ?1)",
                [path.to_string_lossy()],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .expect("attachment");
    let forward = |name: &str| RestoredDraft {
        attachments: vec![OutgoingAttachment::forward(
            "f".to_owned(),
            name.to_owned(),
            "application/pdf".to_owned(),
            4,
            attachment,
        )],
        ..mail("Fwd")
    };
    let (shell, cx) = desk.start(cx);
    let send = |cx: &mut VisualTestContext, name: &str| {
        let _ = std::fs::remove_file(&path);
        shell.update(cx, |shell, cx| {
            shell.open_compose(&forward(name), cx);
            let sheet = shell.compose_sheet.clone();
            sheet.update(cx, |sheet, cx| sheet.send(cx));
        });
        cx.run_until_parked();
        // The file arrives while the mail is prepared.
        std::fs::write(&path, b"data").expect("file");
    };
    let finish = |cx: &mut VisualTestContext| {
        runtime.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });
        cx.run_until_parked();
    };

    send(cx, "report.pdf");
    assert_eq!(desk.texts(), ["text of Fwd"], "a draft until it is queued");
    shell.update(cx, |shell, cx| {
        // Another mail can't take its place now.
        shell.open_compose(&mail("Other"), cx);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "Fwd");
        shell.discard_draft("new", cx);
    });
    finish(cx);
    assert!(desk.outbox().is_empty(), "discarded means not sent");

    // The number belongs to another file by now.
    send(cx, "contract.pdf");
    finish(cx);
    assert!(desk.outbox().is_empty(), "never the wrong file");
    shell.read_with(cx, |shell, cx| {
        let blocked = shell.compose_sheet.read(cx).last_send_blocked();
        assert_eq!(blocked, Some(SendBlocker::SendFailed));
    });

    send(cx, "report.pdf");
    finish(cx);
    assert_eq!(desk.outbox().len(), 1);
}

#[gpui::test]
fn a_draft_that_cannot_be_stored_is_not_replaced(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, cx) = desk.start(cx);
    shell.update(cx, |shell, cx| shell.open_compose(&mail("Kept"), cx));
    let refuse = "CREATE TRIGGER full BEFORE INSERT ON drafts BEGIN SELECT RAISE(FAIL,'full'); END;
                  CREATE TRIGGER full2 BEFORE UPDATE ON drafts BEGIN SELECT RAISE(FAIL,'full'); END;";
    desk.db
        .write(|tx| Ok(tx.execute_batch(refuse)?))
        .expect("trigger");
    shell.update(cx, |shell, cx| {
        let sheet = shell.compose_sheet.clone();
        sheet.update(cx, |sheet, cx| sheet.set_subject("Kept, changed", cx));
        shell.open_compose(&mail("Other"), cx);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "Kept, changed");
        shell.discard_draft("new", cx);
        assert_eq!(shell.compose_sheet.read(cx).subject(), "Kept, changed");
        assert!(shell.drafts.unsaved, "the user is told");
    });
    desk.db
        .write(|tx| Ok(tx.execute_batch("DROP TRIGGER full; DROP TRIGGER full2;")?))
        .expect("space again");
    shell.update(cx, |shell, cx| {
        assert!(shell.save_compose_draft(cx));
        assert!(!shell.drafts.unsaved);
    });
    let stored = desk.db.read_err(|c| draft_store::load(c, "new"));
    let stored = stored.expect("read").expect("draft").draft;
    assert_eq!(stored.subject, "Kept, changed");
}

/// Mail enters the outbox in two places: the send button and an answer or
/// invitation from the calendar. A third one has to be added here on purpose.
#[test]
fn nothing_else_puts_mail_into_the_outbox() {
    fn sources(folder: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).expect("folder") {
            let path = entry.expect("entry").path();
            let name = path.file_name().expect("name").to_string_lossy();
            if path.is_dir() && name != "target" && name != "tests" {
                sources(&path, found);
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                let source = std::fs::read_to_string(&path).expect("source");
                let calls = ["enqueue_outbox(tx", ".enqueue(tx", "INTO outbox"]
                    .iter()
                    .map(|call| source.matches(call).count())
                    .sum();
                found.extend(std::iter::repeat_n(name.into_owned(), calls));
            }
        }
    }
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    sources(&crates, &mut found);
    found.sort();
    assert_eq!(
        found,
        [
            "calendar_organizer.rs",
            "outbox.rs", // the statement itself
            "outbox.rs", // the worker's function that both callers use
            "sending.rs",
        ]
    );
}
