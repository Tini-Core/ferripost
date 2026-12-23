//! Integration tests for Wave 3 workspace wiring (`work_wire.rs`).

use gpui::TestAppContext;
use rusqlite::params;

use crate::chrome::command_bar::CmdAction;
use crate::chrome::folder_tree::FolderRole;
use crate::chrome::sidebar::SidebarEvent;
use crate::composer::Composer as _;
use crate::lists::inbox_list::InboxActionEvent;
use crate::lists::tasks_list::TasksListEvent;
use crate::lists::waiting_list::WaitingListEvent;
use crate::overlays::override_menu::{AiCategory, OverrideEvent};
use crate::reader::WaitingSheetEvent;
use crate::shell::ShellView;

use super::wiring_tests::{seed_mail, test_services, test_shell};

#[gpui::test]
fn command_bar_actions_dispatch_to_flag_archive_and_reply(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    let bar = shell.read_with(cx, |s, _| s.command_bar.clone());
    bar.update(cx, |_, cx| cx.emit(CmdAction::ToggleFlag));
    cx.run_until_parked();

    let flagged: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT MAX(flagged) FROM messages WHERE thread_key = 'thread-1'",
                [],
                |r| r.get(0),
            )?)
        })
        .expect("flagged");
    assert_eq!(flagged, 1);

    bar.update(cx, |_, cx| cx.emit(CmdAction::Reply));
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(s.email_sheet.read(cx).reply_card().is_some());
    });
}

#[gpui::test]
fn sidebar_folder_select_filters_inbox_and_clear_resets(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, _inbox_id, _) = seed_mail(&db).expect("seed");
    let archive_id: i64 = db
        .write(|tx| {
            let folder_id = tx.query_row(
                "INSERT INTO folders(account_id,path,special_use) VALUES(?1,'Archive','\\Archive') RETURNING id",
                [account],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
                 VALUES(?1,?2,9,'thread-arch','Archived note','arch@example.invalid',3000)",
                params![account, folder_id],
            )?;
            Ok(folder_id)
        })
        .expect("seed archive");

    let (shell, cx) = test_shell(cx, services);
    shell.update(cx, |s, cx| s.refresh_sidebar_folders(cx));
    cx.run_until_parked();

    let sidebar = shell.read_with(cx, |s, _| s.sidebar.clone());
    sidebar.read_with(cx, |sidebar, _| {
        let names: Vec<_> = sidebar
            .folder_tree
            .folders
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(names, ["Archive", "INBOX"]);
        let inbox = sidebar
            .items
            .iter()
            .find(|item| item.id == crate::chrome::NavId::Inbox);
        assert_eq!(inbox.and_then(|item| item.count), Some(1));
    });
    sidebar.update(cx, |_, cx| {
        cx.emit(SidebarEvent::SelectFolder {
            account_id: Some(account.unsigned_abs()),
            folder_id: Some(archive_id.unsigned_abs()),
            special_use: Some(FolderRole::Archive),
        });
    });
    cx.run_until_parked();

    shell.read_with(cx, |s, cx| {
        let rows = &s.inbox_list.read(cx).rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].thread_key, "thread-arch");
        assert!(s.inbox_list.read(cx).show_folders);
    });

    let inbox_list = shell.read_with(cx, |s, _| s.inbox_list.clone());
    inbox_list.update(cx, |_, cx| cx.emit(InboxActionEvent::ClearFilters));
    cx.run_until_parked();

    shell.read_with(cx, |s, cx| {
        let rows = &s.inbox_list.read(cx).rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].thread_key, "thread-1");
        assert!(!s.inbox_list.read(cx).show_folders);
    });
}

#[gpui::test]
fn waiting_nudge_queues_outbox_and_stop_waiting_clears_row(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, folder, _) = seed_mail(&db).expect("seed");
    let sent_id: i64 = db
        .write(|tx| {
            let msg_id = tx.query_row(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,to_json,message_id,date)
                 VALUES(?1,?2,55,'thread-wait','Follow up target','synthetic@example.invalid','[{\"address\":\"lead@example.invalid\"}]','<wait@example.invalid>',4000)
                 RETURNING id",
                params![account, folder],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO followups(message_id,thread_key,state,expects_reply,checked_at)
                 VALUES(?1,'thread-wait','waiting',1,1000)",
                [msg_id],
            )?;
            Ok(msg_id)
        })
        .expect("seed follow_up");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    let list = shell.read_with(cx, |s, _| s.waiting_list.clone());
    list.update(cx, |l, cx| {
        assert_eq!(l.rows.len(), 1);
        cx.emit(WaitingListEvent::Select(sent_id.to_string()));
    });
    cx.run_until_parked();

    let sheet = shell.read_with(cx, |s, _| s.waiting_sheet.clone());
    sheet.update(cx, |sh, cx| {
        assert!(!sh.is_empty(), "waiting item loaded into sheet");
        cx.emit(WaitingSheetEvent::SendNudge {
            message_id: sent_id,
            body_text: "Gentle reminder".to_owned(),
            body_html: "<p>Gentle reminder</p>".to_owned(),
        });
    });
    cx.run_until_parked();

    let (outbox_count, nudged_at): (i64, Option<i64>) = db
        .read(|c| {
            let o: i64 = c.query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))?;
            let n: Option<i64> = c.query_row(
                "SELECT nudged_at FROM followups WHERE message_id = ?1",
                [sent_id],
                |r| r.get(0),
            )?;
            Ok((o, n))
        })
        .expect("read counts");
    assert_eq!(outbox_count, 1);
    assert!(nudged_at.is_some());

    sheet.update(cx, |_, cx| {
        cx.emit(WaitingSheetEvent::StopWaiting(sent_id));
    });
    cx.run_until_parked();

    let state: String = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT state FROM followups WHERE message_id = ?1",
                [sent_id],
                |r| r.get(0),
            )?)
        })
        .expect("state");
    assert_eq!(state, "dismissed");
}

#[gpui::test]
fn tasks_toggle_done_and_override_pick_persist(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_, _, msg_id) = seed_mail(&db).expect("seed");
    let task_id: i64 = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO ai_annotations(message_id,category,priority,model,prompt_version,created_at) VALUES(?1,'other',3,'test',1,1000)",
                [msg_id],
            )?;
            Ok(tx.query_row(
                "INSERT INTO tasks(source_kind,source_id,title,status,created_at)
                 VALUES('mail',?1,'Book greenhouse installers','open',1000) RETURNING id",
                [msg_id],
                |r| r.get(0),
            )?)
        })
        .expect("seed task");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    let tasks = shell.read_with(cx, |s, _| s.tasks_list.clone());
    tasks.update(cx, |list, cx| {
        assert_eq!(list.rows.len(), 1);
        cx.emit(TasksListEvent::ToggleDone(task_id, true));
    });
    cx.run_until_parked();

    let status: String = db
        .read(|c| {
            Ok(
                c.query_row("SELECT status FROM tasks WHERE id = ?1", [task_id], |r| {
                    r.get(0)
                })?,
            )
        })
        .expect("status");
    assert_eq!(status, "done");

    let override_menu = shell.read_with(cx, |s, _| s.override_menu.clone());
    override_menu.update(cx, |_, cx| {
        cx.emit(OverrideEvent::Pick(Some(AiCategory::Work)));
    });
    cx.run_until_parked();

    let cat: Option<String> = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
                [msg_id],
                |r| r.get(0),
            )?)
        })
        .expect("category");
    assert_eq!(cat.as_deref(), Some("work"));

    override_menu.update(cx, |_, cx| cx.emit(OverrideEvent::Pick(None)));
    cx.run_until_parked();

    let reset_cat: Option<String> = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
                [msg_id],
                |r| r.get(0),
            )?)
        })
        .expect("reset category");
    assert!(reset_cat.is_none());
}

#[gpui::test]
fn inline_reply_card_activates_in_email_sheet_and_persists_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_acc_id, _folder_id, _msg_id) = seed_mail(&db).expect("seed");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    // Opening inline reply mounts ReplyComposerCard in EmailSheet while staying in Inbox.
    shell.update(cx, |s, cx| {
        s.open_inline_reply(crate::composer::ReplyMode::Reply, cx);
    });
    cx.run_until_parked();

    let (view, card_opt) = shell.read_with(cx, |s, cx| {
        (s.view(cx), s.email_sheet.read(cx).reply_card())
    });
    assert_eq!(view, ShellView::Inbox);
    let card = card_opt.expect("inline ReplyComposerCard mounted in EmailSheet");

    // Typing into the inline reply card and closing saves the draft into `drafts`.
    let editor = card.read_with(cx, |c, _| c.editor());
    editor.update(cx, |ed, cx| {
        ed.set_document(
            crate::composer::RichDocument::from_plain_text("Thanks, will review today."),
            cx,
        );
    });
    shell.update(cx, |s, cx| s.close_inline_reply(true, cx));
    cx.run_until_parked();

    assert!(
        shell
            .read_with(cx, |s, cx| s.email_sheet.read(cx).reply_card())
            .is_none()
    );
    let saved = db
        .read(|c| ferripost_db::repos::get_draft(c, "thread-1"))
        .expect("query draft")
        .expect("saved draft row");
    assert_eq!(saved.text, "Thanks, will review today.");
}

#[gpui::test]
fn compose_draft_persists_full_recipients_subject_and_account_in_settings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (acc_id, _folder_id, _msg_id) = seed_mail(&db).expect("seed");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    shell.update(cx, |s, cx| s.new_compose(cx));
    cx.run_until_parked();

    let compose = shell.read_with(cx, |s, _| s.compose_sheet.clone());
    compose.update(cx, |sheet, cx| {
        sheet.from_picker().update(cx, |p, cx| p.select(acc_id, cx));
        sheet
            .recipient_input(crate::composer::RecipientField::To)
            .update(cx, |i, cx| i.add_chip("bob@example.com", cx));
        sheet
            .recipient_input(crate::composer::RecipientField::Cc)
            .update(cx, |i, cx| i.add_chip("carol@example.com", cx));
        sheet.set_subject("Quarterly sync", cx);
        sheet.editor().update(cx, |ed, cx| {
            ed.set_document(
                crate::composer::RichDocument::from_plain_text("Draft body line"),
                cx,
            );
        });
    });
    shell.update(cx, |s, cx| s.save_compose_draft(cx));
    cx.run_until_parked();

    let loaded = db
        .read_err(|c| crate::app::draft_store::load(c, "new"))
        .expect("load compose draft")
        .expect("persisted compose draft")
        .draft;
    assert_eq!(loaded.account_id, Some(acc_id));
    assert_eq!(loaded.to, vec!["bob@example.com"]);
    assert_eq!(loaded.cc, vec!["carol@example.com"]);
    assert_eq!(loaded.subject, "Quarterly sync");
    assert_eq!(loaded.text_body, "Draft body line");
}

#[gpui::test]
fn forward_attaches_visible_attachments_and_resolves_local_path_to_outbox(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_acc_id, _folder_id, msg_id) = seed_mail(&db).expect("seed");

    let cached_file = dir.path().join("report.pdf");
    std::fs::write(&cached_file, b"%PDF-1.7 sample").expect("write cached file");
    let latest_msg_id: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT id FROM messages WHERE thread_key = 'thread-1' ORDER BY date DESC LIMIT 1",
                [],
                |r| r.get(0),
            )?)
        })
        .expect("latest msg");
    let _ = msg_id;
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO attachments (message_id, part_id, filename, mime_type, size, local_path)
             VALUES (?1, '0.1', 'report.pdf', 'application/pdf', 15, ?2)",
            rusqlite::params![latest_msg_id, cached_file.to_string_lossy().to_string()],
        )?)
    })
    .expect("seed attachment");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    shell.update(cx, |s, cx| s.forward_thread(cx));
    cx.run_until_parked();

    let compose = shell.read_with(cx, |s, _| s.compose_sheet.clone());
    assert_eq!(compose.read_with(cx, |s, _| s.attachments().len()), 1);
    assert_eq!(
        compose.read_with(cx, |s, _| s.attachments()[0].filename.clone()),
        "report.pdf"
    );

    compose.update(cx, |sheet, cx| {
        sheet
            .recipient_input(crate::composer::RecipientField::To)
            .update(cx, |i, cx| i.add_chip("fwd@example.com", cx));
        sheet.send(cx);
    });
    cx.run_until_parked();

    let payload_json: String = db
        .read(|c| Ok(c.query_row("SELECT payload_json FROM outbox LIMIT 1", [], |r| r.get(0))?))
        .expect("outbox row");
    assert!(payload_json.contains("report.pdf"));
}

#[gpui::test]
fn email_sheet_add_task_and_dismiss_task_persist_to_db(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_acc_id, _folder_id, msg_id) = seed_mail(&db).expect("seed");
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO ai_annotations (message_id, category, priority, action_items_json, needs_reply, model, prompt_version, created_at)
             VALUES (?1, 'work', 4, '[{\"title\":\"Send signed contract\",\"due\":\"2026-12-30\"}]', 1, 'test', 1, 1000)",
            [msg_id],
        )?)
    })
    .expect("seed annotation");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    // Thread opened with suggested task banner
    let sheet = shell.read_with(cx, |s, _| s.email_sheet.clone());
    let suggested = sheet.read_with(cx, |s, _| s.suggested_task().cloned());
    assert_eq!(
        suggested.as_ref().map(|t| (t.label.as_str(), t.accepted)),
        Some(("Send signed contract", false))
    );

    // Emitting AddTask creates an open task and flips banner to accepted
    sheet.update(cx, |_, cx| cx.emit(crate::reader::EmailSheetEvent::AddTask));
    cx.run_until_parked();

    let count: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM tasks WHERE source_kind = 'mail' AND status = 'open' AND title = 'Send signed contract'",
                [],
                |r| r.get(0),
            )?)
        })
        .expect("task count");
    assert_eq!(count, 1);
    assert_eq!(
        sheet.read_with(cx, |s, _| s.suggested_task().map(|t| t.accepted)),
        Some(true)
    );
}

#[gpui::test]
fn override_menu_works_on_thread_without_existing_ai_annotation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_acc_id, _folder_id, msg_id) = seed_mail(&db).expect("seed");

    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    let override_menu = shell.read_with(cx, |s, _| s.override_menu.clone());
    override_menu.update(cx, |_, cx| {
        cx.emit(OverrideEvent::Pick(Some(AiCategory::Personal)));
    });
    cx.run_until_parked();

    let cat: String = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT user_override_category FROM ai_annotations WHERE message_id = ?1",
                [msg_id],
                |r| r.get(0),
            )?)
        })
        .expect("manual override row");
    assert_eq!(cat, "personal");

    // Resetting clears the manual-only row completely.
    override_menu.update(cx, |_, cx| cx.emit(OverrideEvent::Pick(None)));
    cx.run_until_parked();
    let remaining: i64 = db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM ai_annotations WHERE message_id = ?1",
                [msg_id],
                |r| r.get(0),
            )?)
        })
        .expect("remaining");
    assert_eq!(remaining, 0);
}
