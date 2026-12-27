use std::sync::Arc;
use std::time::Duration;

use ferripost_core::AppError;
use ferripost_db::DbHandle;
use ferripost_mail::imap::sign_in_rejected;
use ferripost_mail::outbox::{DraftCopy, OutboxPayload};
use gpui::{Entity, TestAppContext};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::background::network::run_network_loop;
use crate::app::drafts_tests::payload;
use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
use crate::views::report_problem::ReportProblemDialog;

struct App {
    dir: TempDir,
    services: Arc<LiveAppServices>,
    db: Arc<DbHandle>,
    account: i64,
}

fn app() -> App {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, _, _) = seed_mail(&db).expect("seed");
    App {
        dir,
        services,
        db,
        account,
    }
}

impl App {
    fn last_error(&self) -> String {
        let log = self.services.error_log.lock().expect("log");
        log.list().first().expect("recorded").message.clone()
    }

    /// The size limit of the database acts like a disk without space.
    fn limit_pages(&self, pages: u32) {
        let set = |tx: &rusqlite::Transaction<'_>| {
            let sql = format!("PRAGMA max_page_count={pages}");
            Ok(tx.query_row(&sql, [], |_| Ok(()))?)
        };
        self.db.write(set).expect("limit");
    }

    fn write_much(&self) -> Result<(), ferripost_db::DbError> {
        let much = "x".repeat(300_000);
        self.db
            .write(|tx| ferripost_db::repos::set_setting(tx, "fixture", &much))
    }
}

fn shown(shell: &Entity<Shell>, cx: &gpui::VisualTestContext) -> Option<(u64, String)> {
    shell.read_with(cx, |shell, _| {
        let toast = shell.toasts.current.as_ref()?;
        Some((toast.id, toast.text.clone()))
    })
}

fn press(shell: &Entity<Shell>, cx: &mut gpui::VisualTestContext) {
    shell.update(cx, |shell, cx| {
        let toast = shell.toasts.current.as_ref().expect("toast");
        let command = toast.action.as_ref().expect("button").command;
        shell.run_toast_command(command, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_full_disk_is_named_until_there_is_room(cx: &mut TestAppContext) {
    let app = app();
    let (shell, cx) = test_shell(cx, app.services.clone());
    cx.run_until_parked();
    app.limit_pages(1);

    // In the background: one notice, however often it fails.
    for _ in 0..3 {
        let error = app.write_much().expect_err("full");
        app.services.report("fixture", &error);
    }
    cx.run_until_parked();
    let (id, text) = shown(&shell, cx).expect("notice");
    assert_eq!(id, DISK_FULL_TOAST);
    assert!(text.contains("disk is full"), "{text}");
    assert!(
        app.last_error().contains("SQLite 13"),
        "{}",
        app.last_error()
    );
    let now = chrono::Local::now().timestamp_millis();
    shell.update(cx, |shell, _| shell.toasts.dismiss(id, now));
    app.services
        .report("fixture", &app.write_much().expect_err("full"));
    cx.run_until_parked();
    assert_eq!(shown(&shell, cx), None, "said already");

    // The user hears it for each change that is not stored.
    app.write_much().expect_err("full");
    shell.update(cx, |shell, cx| shell.save_failed(cx));
    assert_eq!(shown(&shell, cx).expect("notice").0, DISK_FULL_TOAST);
    shell.update(cx, |shell, _| shell.toasts.dismiss(id, now));

    app.limit_pages(1_000_000);
    app.write_much().expect("room");
    shell.update(cx, |shell, cx| shell.save_failed(cx));
    assert_ne!(shown(&shell, cx).expect("notice").0, DISK_FULL_TOAST);
}

#[test]
fn only_a_crash_counts_as_one() {
    let app = app();
    let root = app.dir.path();
    let services = &app.services;
    assert!(!services.begin_run(root), "first start");
    LiveAppServices::end_run(root);
    assert!(!services.begin_run(root), "quit before");
    // Switched off or killed, but not by a fault of the app.
    assert!(!services.begin_run(root));
    services.record_error(ErrorRecordInput {
        source: ErrorSource::Process,
        r#where: "fixture.rs:1",
        name: "Panic",
        message: "synthetic",
        stack: None,
        component_stack: None,
    });
    assert!(services.begin_run(root));
    // The next start hears nothing of it once the app quit.
    LiveAppServices::end_run(root);
    assert!(!services.begin_run(root));
}

#[gpui::test]
fn after_a_crash_no_mail_opens_by_itself(cx: &mut TestAppContext) {
    let app = app();
    app.services.crashed.store(true, Ordering::Relaxed);
    let (shell, cx) = test_shell(cx, app.services.clone());
    cx.run_until_parked();
    let (id, text) = shown(&shell, cx).expect("notice");
    assert_eq!(id, CRASH_TOAST);
    assert!(text.contains("closed unexpectedly"), "{text}");
    let list = shell.read_with(cx, |shell, _| shell.inbox_list.clone());
    list.read_with(cx, |list, _| {
        assert_eq!(list.rows.len(), 1);
        assert_eq!(list.selected_key, None);
    });
    // GPUI can break a text after each letter when the width is unclear.
    let text = cx.debug_bounds("toast-text").expect("text").size;
    assert!(text.width > gpui::px(300.), "{text:?}");
    assert!(text.height < gpui::px(80.), "{text:?}");
    press(&shell, cx);
    shell.read_with(cx, |shell, cx| {
        let dialog: &ReportProblemDialog = shell.report_problem.read(cx);
        assert!(dialog.is_open());
    });

    shell.update(cx, |shell, cx| {
        shell.open_from_list("thread-1".to_owned(), cx);
        shell.load_mailbox(cx);
    });
    cx.run_until_parked();
    list.read_with(cx, |list, _| {
        assert_eq!(list.selected_key.as_deref(), Some("thread-1"));
    });
    shell.read_with(cx, |shell, _| assert!(!shell.reading.after_crash));
}

#[gpui::test]
fn a_rejected_sign_in_is_said_once_and_leads_to_the_accounts(cx: &mut TestAppContext) {
    let app = app();
    let (shell, cx) = test_shell(cx, app.services.clone());
    cx.run_until_parked();
    let ended = |result| {
        let services = &app.services;
        services
            .mail_sync
            .ended(app.account, &result, services.events());
    };
    ended(Err(sign_in_rejected()));
    cx.run_until_parked();
    let (id, text) = shown(&shell, cx).expect("notice");
    assert_eq!(id, SIGN_IN_TOAST);
    assert!(text.starts_with("synthetic: "), "{text}");
    press(&shell, cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).view, crate::shell::ShellView::Settings);
    });

    let now = chrono::Local::now().timestamp_millis();
    shell.update(cx, |shell, cx| {
        shell.toasts.dismiss(id, now);
        shell.report_rejected_sign_ins(cx);
    });
    assert_eq!(shown(&shell, cx), None);

    // It goes by itself when the account works again.
    ended(Ok(()));
    cx.run_until_parked();
    ended(Err(sign_in_rejected()));
    cx.run_until_parked();
    assert_eq!(shown(&shell, cx).map(|(id, _)| id), Some(SIGN_IN_TOAST));
    ended(Ok(()));
    cx.run_until_parked();
    assert_eq!(shown(&shell, cx), None);
}

/// The account of the test has no password, so nothing goes to a network.
#[test]
fn asking_for_mail_gets_an_answer_when_no_server_is_there() {
    let app = app();
    let mut events = app.services.events().subscribe();
    app.services.mail_sync.ask();
    let cancel = CancellationToken::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let failed = runtime.block_on(async {
        let answer = async {
            loop {
                if let Ok(AppEvent::SyncRequestFailed(ids)) = events.recv().await {
                    return ids;
                }
            }
        };
        tokio::select! {
            () = run_network_loop(app.services.clone(), cancel.clone()) => panic!("ended"),
            ids = tokio::time::timeout(Duration::from_secs(10), answer) => ids.expect("answer"),
        }
    });
    assert_eq!(failed, [app.account]);
    assert!(!app.services.mail_sync.take_asked(), "only once");
}

#[gpui::test]
fn an_unreadable_database_does_not_empty_the_screen(cx: &mut TestAppContext) {
    let app = app();
    let (shell, cx) = test_shell(cx, app.services.clone());
    cx.run_until_parked();
    let names = |cx: &gpui::VisualTestContext| {
        shell.read_with(cx, |shell, cx| {
            let settings = &shell.settings.read(cx).state;
            (shell.accounts.len(), settings.accounts.len())
        })
    };
    assert_eq!(names(cx), (1, 1));
    let breaks = |tx: &rusqlite::Transaction<'_>| {
        Ok(tx.execute_batch("ALTER TABLE accounts RENAME TO unreadable")?)
    };
    app.db.write(breaks).expect("break");
    shell.update(cx, |shell, cx| {
        crate::app::accounts::reload_accounts(shell, cx);
    });
    assert_eq!(names(cx), (1, 1));
    assert!(shown(&shell, cx).is_some());
    let error = app.last_error();
    assert!(error.contains("no such table"), "{error}");
}

#[test]
fn an_error_without_a_cause_in_the_database_says_only_itself() {
    let app = app();
    app.services.report("fixture", &AppError::Unavailable);
    assert_eq!(app.last_error(), "service unavailable");
}

/// The answered mail was moved elsewhere while the reply was written.
#[gpui::test]
fn a_reply_goes_out_although_the_answered_mail_is_gone(cx: &mut TestAppContext) {
    let app = app();
    let (shell, cx) = test_shell(cx, app.services.clone());
    cx.run_until_parked();
    let reply = |parent: i64, subject: &str| {
        let mut payload = payload(subject);
        payload.reply_to_message_id = Some(parent);
        payload.draft = Some(DraftCopy {
            thread_key: Some("thread-1".to_owned()),
            text: "Yes".to_owned(),
            html: String::new(),
            follow_up: false,
        });
        payload
    };
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "UPDATE messages SET message_id = '<newest@example.invalid>' WHERE uid = 2",
            )?)
        })
        .expect("ids");
    let queue = |subject: &str, cx: &mut gpui::VisualTestContext| {
        shell.update(cx, |shell, cx| {
            shell
                .queue_mail(app.account, reply(9_999, subject), None, |_| Ok(()), cx)
                .expect("queued");
        });
        let json: String = app
            .db
            .read(|conn| {
                let sql = "SELECT payload_json FROM outbox ORDER BY id DESC LIMIT 1";
                Ok(conn.query_row(sql, [], |row| row.get(0))?)
            })
            .expect("row");
        OutboxPayload::read(&json).expect("payload")
    };
    let sent = queue("one left", cx);
    assert_eq!(
        sent.in_reply_to.as_deref(),
        Some("<newest@example.invalid>")
    );

    let empty = |tx: &rusqlite::Transaction<'_>| Ok(tx.execute("DELETE FROM messages", [])?);
    app.db.write(empty).expect("deleted");
    assert_eq!(queue("none left", cx).in_reply_to, None);
}
