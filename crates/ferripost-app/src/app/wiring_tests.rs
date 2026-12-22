//! Headless integration tests for the Wave 5C interactive wiring.
//!
//! Everything runs against real migrated databases (all 56 migrations) and
//! synthetic fixtures only — never a user profile or a real vault: a
//! file-backed `DbHandle` in a `tempfile` directory with a `MemoryVault`,
//! matching the `integration_tests` pattern.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AppError, EventBus};
use ferripost_db::DbHandle;
use ferripost_db::vault::{MemoryVault, SecretVault};
use ferripost_security::AppLockManager;
use gpui::{Entity, TestAppContext, VisualTestContext};
use rusqlite::params;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::app::accounts::AddedFrom;
use crate::app::mail_actions::REMOVAL_UNDO;
use crate::app::runtime::{AppDataDirs, DB_KEY_LABEL, app_lock_manager};
use crate::app::services::{LiveAppServices, load_or_create_db_key};
use crate::app::startup::StartupBackgroundScheduler;
use crate::calendar_ui::{DeleteEventRequest, EventForm, SaveEventRequest};
use crate::composer::{RecipientField, SendBlocker};
use crate::shell::{Shell, ShellView};

// ---------------------------------------------------------------------------
// Fixtures (same pattern as integration_tests.rs)
// ---------------------------------------------------------------------------

fn event_bus() -> Arc<EventBus> {
    Arc::new(EventBus::new(NonZeroUsize::new(64).expect("nonzero")))
}

const DELETE: DeleteEventRequest = DeleteEventRequest {
    scope: None,
    notify_attendees: Some(false),
    message: None,
};

type TestServices = (Arc<LiveAppServices>, Arc<AppLockManager>, Arc<DbHandle>);

/// The shell entity + visual context pair returned by [`test_shell`].
type ShellCtx<'a> = (gpui::Entity<Shell>, &'a mut VisualTestContext);

pub(super) fn test_services(dir: &TempDir) -> Result<TestServices, AppError> {
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let key = load_or_create_db_key(vault.as_ref(), DB_KEY_LABEL, &dir.path().join("wiring.db"))?;
    let db = Arc::new(
        DbHandle::open(&dir.path().join("wiring.db"), key).map_err(|_| AppError::Unavailable)?,
    );
    let dirs = AppDataDirs::at(dir.path().to_path_buf());
    let lock = app_lock_manager(&dirs, vault.clone(), true)?;
    let services = Arc::new(LiveAppServices::new(
        db.clone(),
        event_bus(),
        vault,
        lock.clone(),
        dirs.root(),
    )?);
    Ok((services, lock, db))
}

/// Seeds one account, an INBOX folder and two messages in one thread.
pub(super) fn seed_mail(db: &DbHandle) -> Result<(i64, i64, i64), AppError> {
    db.write(|tx| {
        let account = tx.query_row(
            "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES('synthetic','synthetic@example.invalid','imap','password','localhost',993,'localhost',465,0)
             RETURNING id",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        let folder = tx.query_row(
            "INSERT INTO folders(account_id,path,special_use) VALUES(?1,'INBOX','\\Inbox') RETURNING id",
            [account],
            |row| row.get::<_, i64>(0),
        )?;
        let first = tx.query_row(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
             VALUES(?1,?2,1,'thread-1','Wintergarten planning','ferris@example.invalid',1000) RETURNING id",
            params![account, folder],
            |row| row.get::<_, i64>(0),
        )?;
        tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
             VALUES(?1,?2,2,'thread-1','Re: Wintergarten planning','friend@example.invalid',2000)",
            params![account, folder],
        )?;
        tx.execute(
            "INSERT INTO messages_fts(rowid,subject) VALUES(?1,'Wintergarten planning')",
            [first],
        )?;
        Ok((account, folder, first))
    })
    .map_err(|_| AppError::Unavailable)
}

/// Seeds a calendar account + calendar for the calendar CRUD tests.
pub(super) fn seed_calendar(db: &DbHandle) -> Result<i64, AppError> {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
             VALUES(42,'Test','https://dav.example.invalid/','/home/','test',0)",
            [],
        )?;
        tx.execute(
            "INSERT INTO calendars(id,account_id,url,display_name) VALUES(7,42,'https://dav.example.invalid/home/work/','Work')",
            [],
        )?;
        Ok(7)
    })
    .map_err(|_| AppError::Unavailable)
}

pub(super) fn test_shell<'a>(
    cx: &'a mut TestAppContext,
    services: Arc<LiveAppServices>,
) -> ShellCtx<'a> {
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services, scheduler);
        window.focus(&shell.focus_handle());
        shell
    })
}

// ---------------------------------------------------------------------------
// 1. Onboarding IMAP submit persists account + vault password; disconnect removes both
// ---------------------------------------------------------------------------

/// What the shell does after the mail server accepted the password.
fn accept_login(
    shell: &Entity<Shell>,
    name: &str,
    user: &str,
    from: AddedFrom,
    cx: &mut VisualTestContext,
) {
    let form = crate::views::ImapConnectForm {
        account_name: name.to_owned(),
        email: format!("{user}@example.invalid"),
        password: zeroize::Zeroizing::new("secret-password".to_owned()),
        imap_host: "imap.example.invalid".to_owned(),
        imap_port: 993,
        smtp_host: "smtp.example.invalid".to_owned(),
        smtp_port: 587,
        sync_days: None,
    };
    shell.update(cx, |shell, cx| shell.save_imap_account(&form, from, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn onboarding_imap_submit_persists_account_and_vault_password(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // No accounts yet: onboarding is shown.
    shell.read_with(cx, |shell, _| {
        assert!(shell.shows_onboarding());
    });

    // Submit an IMAP form through the onboarding wizard.
    let onboarding = shell.read_with(cx, |shell, _| shell.onboarding.clone());
    onboarding.update(cx, |wizard, cx| {
        wizard.open_form(crate::views::FormKind::Imap, cx);
        wizard.set_account_name("Arbeit", cx);
        wizard.set_addr("user@example.invalid", cx);
        wizard.set_host("imap.example.invalid", cx);
        wizard.set_port("993", cx);
        wizard.set_pass("secret-password", cx);
        wizard.submit_form(cx);
    });
    cx.run_until_parked();
    // Without an answer from the server there is no account.
    assert!(services.account_records().expect("accounts").is_empty());
    assert_eq!(onboarding.read_with(cx, |wizard, _| wizard.busy()), None);
    accept_login(&shell, "Arbeit", "user", AddedFrom::Onboarding, cx);

    // The account row exists.
    let accounts = services.account_records().expect("accounts");
    assert_eq!(accounts.len(), 1, "one account created");
    assert_eq!(accounts[0].email, "user@example.invalid");
    assert_eq!(accounts[0].account_name, "Arbeit");
    let account_id = accounts[0].id;

    // The password is in the vault under account:<id>:password.
    let label = format!("account:{account_id}:password");
    let secret = services.vault().get(&label).expect("vault get");
    assert!(
        secret.is_some(),
        "password stored in vault under account:<id>:password"
    );

    // The shell's account list reloaded.
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.accounts.len(), 1);
    });

    // Disconnect removes the account row AND the vault secret.
    shell.update(cx, |shell, cx| shell.disconnect_account(account_id, cx));
    cx.run_until_parked();

    let accounts = services.account_records().expect("accounts");
    assert!(accounts.is_empty(), "account row deleted");
    let secret = services.vault().get(&label).expect("vault get");
    assert!(secret.is_none(), "vault secret removed");
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.shows_onboarding(),
            "back to onboarding with 0 accounts"
        );
    });
}

#[gpui::test]
fn add_account_dialog_submit_imap_creates_account(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let dialog = shell.read_with(cx, |shell, _| shell.add_account.clone());
    dialog.update(cx, |dialog, cx| {
        dialog.open(cx);
        dialog.set_provider(crate::views::AccountKind::Imap, cx);
        dialog.set_account_name("Zweit", cx);
        dialog.set_email("zweit@example.invalid", cx);
        dialog.set_password("secret2", cx);
        dialog.set_imap_host("imap2.example.invalid", cx);
        dialog.set_smtp_host("smtp2.example.invalid", cx);
        dialog.submit(cx);
    });
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_open() && dialog.error().is_some(), "no server");
    });
    accept_login(&shell, "Zweit", "zweit", AddedFrom::Dialog, cx);

    let accounts = services.account_records().expect("accounts");
    assert_eq!(accounts.len(), 2, "second account created");
    let new_account = accounts
        .iter()
        .find(|a| a.email == "zweit@example.invalid")
        .expect("new account");
    let label = format!("account:{}:password", new_account.id);
    assert!(
        services.vault().get(&label).expect("vault").is_some(),
        "password in vault"
    );
    // The dialog closed after success.
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.is_open(), "dialog closed after connect");
    });
}

// ---------------------------------------------------------------------------
// 2. ComposeSheet send enqueues a real outbox row; undo cancels it
// ---------------------------------------------------------------------------

#[gpui::test]
fn compose_send_wakes_shared_outbox_after_commit_and_undo_cancels(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, _folder, _msg) = seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // Switch to compose and fill the sheet.
    shell.update(cx, |shell, cx| shell.set_view(ShellView::Compose, cx));
    cx.run_until_parked();

    let compose = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    compose.update(cx, |sheet, cx| {
        sheet.set_subject("Hallo Welt", cx);
        sheet
            .recipient_input(RecipientField::To)
            .update(cx, |field, cx| {
                field.add_chip("recipient@example.invalid", cx)
            });
        // Select the seeded account in the from-picker.
        sheet
            .from_picker()
            .update(cx, |picker, cx| picker.select(account_id, cx));
        sheet.send(cx);
    });
    cx.run_until_parked();

    let runtime = crate::app::background::build_tokio_runtime().expect("runtime");
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(1),
            services.outbox.notifier().notified(),
        )
        .await
        .expect("committed enqueue must leave a wake permit");
    });
    // A real outbox row exists (NOT DeliveryUnavailable).
    compose.read_with(cx, |sheet, _| {
        assert_eq!(sheet.last_send_blocked(), None, "send was not blocked");
    });
    let outbox_count: i64 = db
        .read(|conn| conn.query_row("SELECT count(*) FROM outbox", [], |row| row.get(0)))
        .expect("count");
    assert_eq!(outbox_count, 1, "one outbox row enqueued");

    let (outbox_id, state, account_id_out): (i64, String, i64) = db
        .read(|conn| {
            conn.query_row(
                "SELECT id, state, account_id FROM outbox LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
        })
        .expect("outbox row");
    assert_eq!(state, "pending");
    assert_eq!(account_id_out, account_id);

    // The payload is valid OutboxPayload JSON.
    let payload_json: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT payload_json FROM outbox WHERE id = ?1",
                [outbox_id],
                |row| row.get(0),
            )
        })
        .expect("payload");
    let payload: ferripost_mail::outbox::OutboxPayload =
        serde_json::from_str(&payload_json).expect("valid payload");
    assert_eq!(payload.to, vec!["recipient@example.invalid".to_owned()]);
    assert_eq!(payload.subject, "Hallo Welt");

    let button = cx.debug_bounds("toast-primary").expect("visible undo");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    let state: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT state FROM outbox WHERE id = ?1",
                [outbox_id],
                |row| row.get(0),
            )
        })
        .expect("state");
    assert_eq!(state, "canceled", "outbox row canceled by undo");
    compose.read_with(cx, |sheet, cx| {
        let back = sheet.snapshot(cx);
        assert_eq!(back.to, ["recipient@example.invalid"]);
        assert_eq!(back.subject, "Hallo Welt");
    });
}

#[gpui::test]
fn reply_menu_saves_real_body_and_queues_parent_headers(cx: &mut TestAppContext) {
    use crate::composer::RichDocument;
    use crate::keyboard::{GoInbox, GoWaiting, ReplyMail};
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    db.write(|tx| tx.execute("UPDATE messages SET message_id='<parent@example.invalid>', refs='<root@example.invalid>' WHERE uid=2", [])).expect("headers");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    cx.dispatch_action(ReplyMail);
    cx.run_until_parked();
    let card = shell.read_with(cx, |s, cx| {
        s.email_sheet.read(cx).reply_card().expect("inline reply")
    });
    card.update(cx, |card, cx| {
        card.editor().update(cx, |editor, cx| {
            editor.set_document(RichDocument::from_plain_text("A synthetic reply"), cx);
        });
    });
    cx.dispatch_action(GoWaiting);
    cx.run_until_parked();
    let saved = db
        .read_err(|c| ferripost_db::repos::get_draft(c, "thread-1"))
        .expect("read")
        .expect("draft");
    assert_eq!(saved.text, "A synthetic reply");
    cx.dispatch_action(GoInbox);
    cx.dispatch_action(ReplyMail);
    cx.run_until_parked();
    card.update(cx, |card, cx| card.send(cx));
    cx.run_until_parked();
    let json: String = db
        .read(|c| c.query_row("SELECT payload_json FROM outbox", [], |row| row.get(0)))
        .expect("queued");
    let payload: ferripost_mail::outbox::OutboxPayload =
        serde_json::from_str(&json).expect("payload");
    assert_eq!(payload.to, ["friend@example.invalid"]);
    assert_eq!(payload.text_body, "A synthetic reply");
    assert_eq!(
        payload.in_reply_to.as_deref(),
        Some("<parent@example.invalid>")
    );
    assert_eq!(
        payload.references,
        ["<root@example.invalid>", "<parent@example.invalid>"]
    );
    assert!(
        db.read_err(|c| ferripost_db::repos::get_draft(c, "thread-1"))
            .expect("read")
            .is_none()
    );
}

#[gpui::test]
fn compose_send_without_account_blocks_delivery(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    // No account seeded: the from-picker has no account to select.
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.update(cx, |shell, cx| shell.set_view(ShellView::Compose, cx));
    cx.run_until_parked();

    let compose = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    compose.update(cx, |sheet, cx| {
        sheet.set_subject("No account", cx);
        sheet
            .recipient_input(RecipientField::To)
            .update(cx, |field, cx| {
                field.add_chip("recipient@example.invalid", cx)
            });
        sheet.send(cx);
    });
    cx.run_until_parked();

    compose.read_with(cx, |sheet, _| {
        assert_eq!(
            sheet.last_send_blocked(),
            Some(SendBlocker::DeliveryUnavailable),
            "no account => DeliveryUnavailable"
        );
    });
}

// ---------------------------------------------------------------------------
// 3. Draft persistence: save, load, delete
// ---------------------------------------------------------------------------

#[gpui::test]
fn draft_save_load_delete_roundtrip(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // Save a draft.
    shell.update(cx, |shell, cx| {
        shell.save_active_draft("thread-1", "Entwurfstext", "<p>Entwurf</p>", cx);
    });
    cx.run_until_parked();

    // Load it back.
    let draft = shell
        .read_with(cx, |shell, _| shell.load_saved_draft("thread-1"))
        .expect("load ok");
    assert!(draft.is_some(), "draft persisted");
    let draft = draft.expect("draft");
    assert_eq!(draft.text, "Entwurfstext");
    assert_eq!(draft.html, "<p>Entwurf</p>");

    // Delete it.
    shell.update(cx, |shell, cx| shell.delete_saved_draft("thread-1", cx));
    cx.run_until_parked();
    let draft = shell
        .read_with(cx, |shell, _| shell.load_saved_draft("thread-1"))
        .expect("load ok");
    assert!(draft.is_none(), "draft deleted");
}

// ---------------------------------------------------------------------------
// 4. Mailbox actions: toggle read/flag atomically update messages + op_queue
// ---------------------------------------------------------------------------

#[gpui::test]
fn toggle_read_updates_messages_and_enqueues_op_atomically(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // Initially unread (seen=0).
    let seen: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT seen FROM messages WHERE thread_key = 'thread-1' LIMIT 1",
                [],
                |row| row.get(0),
            )
        })
        .expect("seen");
    assert_eq!(seen, 0);

    // Toggle read.
    shell.update(cx, |shell, cx| shell.toggle_read("thread-1", cx));
    cx.run_until_parked();

    // Messages updated.
    let seen: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT seen FROM messages WHERE thread_key = 'thread-1' LIMIT 1",
                [],
                |row| row.get(0),
            )
        })
        .expect("seen");
    assert_eq!(seen, 1, "messages marked seen");

    // Op enqueued.
    let op_count: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT count(*) FROM op_queue WHERE kind = 'setFlags'",
                [],
                |row| row.get(0),
            )
        })
        .expect("op count");
    assert_eq!(op_count, 1, "setFlags op enqueued");

    let payload: String = db
        .read(|conn| {
            conn.query_row("SELECT payload_json FROM op_queue LIMIT 1", [], |row| {
                row.get(0)
            })
        })
        .expect("payload");
    assert!(
        payload.contains("\\Seen"),
        "op payload adds \\Seen: {payload}"
    );
    assert!(payload.contains("\"add\""), "op uses add: {payload}");

    // Toggle back to unread.
    shell.update(cx, |shell, cx| shell.toggle_read("thread-1", cx));
    cx.run_until_parked();
    let seen: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT seen FROM messages WHERE thread_key = 'thread-1' LIMIT 1",
                [],
                |row| row.get(0),
            )
        })
        .expect("seen");
    assert_eq!(seen, 0, "messages marked unseen again");
}

#[gpui::test]
fn toggle_flagged_updates_messages_and_enqueues_op(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.update(cx, |shell, cx| shell.toggle_flagged("thread-1", cx));
    cx.run_until_parked();

    let flagged: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT flagged FROM messages WHERE thread_key = 'thread-1' LIMIT 1",
                [],
                |row| row.get(0),
            )
        })
        .expect("flagged");
    assert_eq!(flagged, 1, "messages flagged");

    let payload: String = db
        .read(|conn| {
            conn.query_row("SELECT payload_json FROM op_queue LIMIT 1", [], |row| {
                row.get(0)
            })
        })
        .expect("payload");
    assert!(
        payload.contains("\\Flagged"),
        "op payload adds \\Flagged: {payload}"
    );
}

/// Adds a folder with a special use to the seeded account.
fn add_folder(db: &DbHandle, account_id: i64, path: &str, special_use: &str) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO folders(account_id,path,special_use) VALUES(?1,?2,?3)",
            params![account_id, path, special_use],
        )
    })
    .expect("folder");
}

/// `(messages of thread-1, queued operations)`.
fn thread_and_ops(db: &DbHandle) -> (i64, i64) {
    db.read(|conn| {
        conn.query_row(
            "SELECT (SELECT count(*) FROM messages WHERE thread_key = 'thread-1'),
                    (SELECT count(*) FROM op_queue)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    })
    .expect("counts")
}

#[gpui::test]
fn archive_hides_the_thread_and_takes_effect_after_the_undo_time(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, _folder, _msg) = seed_mail(services.db()).expect("seed");
    add_folder(&db, account_id, "Archive", "\\Archive");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.update(cx, |shell, cx| shell.archive_thread("thread-1", cx));
    cx.run_until_parked();
    // Gone from the list, but nothing is final yet.
    assert!(shell.read_with(cx, |shell, cx| shell.inbox_list.read(cx).rows.is_empty()));
    assert_eq!(thread_and_ops(&db), (2, 0));

    // Undo brings the thread back and selects it.
    shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let list = shell.inbox_list.read(cx);
        assert_eq!(list.rows.len(), 1);
        assert_eq!(list.selected_key.as_deref(), Some("thread-1"));
    });
    cx.executor().advance_clock(REMOVAL_UNDO * 2);
    cx.run_until_parked();
    assert_eq!(thread_and_ops(&db).0, 2);

    shell.update(cx, |shell, cx| shell.archive_thread("thread-1", cx));
    cx.executor().advance_clock(REMOVAL_UNDO);
    cx.run_until_parked();
    assert_eq!(thread_and_ops(&db).0, 0);
    let payload: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT payload_json FROM op_queue WHERE kind = 'move'",
                [],
                |row| row.get(0),
            )
        })
        .expect("move op");
    assert!(payload.contains("\\Archive"), "{payload}");
}

#[gpui::test]
fn a_second_delete_makes_the_first_one_final(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, folder, _msg) = seed_mail(services.db()).expect("seed");
    add_folder(&db, account_id, "Trash", "\\Trash");
    db.write(|tx| {
        tx.execute(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
             VALUES(?1,?2,3,'thread-2','Second','b@example.invalid',500)",
            params![account_id, folder],
        )
    })
    .expect("second thread");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.update(cx, |shell, cx| shell.delete_thread("thread-1", cx));
    cx.run_until_parked();
    // The row below takes the selection.
    shell.read_with(cx, |shell, cx| {
        let selected = shell.inbox_list.read(cx).selected_key.clone();
        assert_eq!(selected.as_deref(), Some("thread-2"));
    });
    shell.update(cx, |shell, cx| shell.delete_thread("thread-2", cx));
    cx.run_until_parked();
    assert_eq!(thread_and_ops(&db).0, 0, "the first delete is final");
    let payload: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT payload_json FROM op_queue WHERE kind = 'move'",
                [],
                |row| row.get(0),
            )
        })
        .expect("one move");
    assert!(payload.contains("\\Trash"), "{payload}");
    shell.update(cx, |shell, cx| shell.undo_last(cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.inbox_list.read(cx).rows.len(), 1);
    });
}

#[gpui::test]
fn a_chosen_thread_is_read_but_the_first_one_stays_unread(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let unread = || -> i64 {
        db.read(|conn| {
            conn.query_row("SELECT count(*) FROM messages WHERE seen = 0", [], |row| {
                row.get(0)
            })
        })
        .expect("unread")
    };
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    assert_eq!(unread(), 2, "the app shows the newest thread by itself");

    let list = shell.read_with(cx, |shell, _| shell.inbox_list.clone());
    list.update(cx, |list, cx| list.select("thread-1".to_owned(), cx));
    cx.run_until_parked();
    assert_eq!(unread(), 0);

    // Marked as unread, the open thread stays that way until it is chosen again.
    shell.update(cx, |shell, cx| shell.toggle_read("thread-1", cx));
    cx.run_until_parked();
    assert_eq!(unread(), 2);
    shell.update(cx, |shell, cx| shell.load_mailbox(cx));
    cx.run_until_parked();
    assert_eq!(unread(), 2);
}

#[gpui::test]
fn load_more_threads_expands_page_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.mailbox_limit, 500, "initial page size");
    });
    shell.update(cx, |shell, cx| shell.load_more_threads(cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.mailbox_limit, 1000, "page window expanded by +500");
    });
    shell.update(cx, |shell, cx| shell.load_more_threads(cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.mailbox_limit, 1500, "page window expanded again");
    });
}

#[gpui::test]
fn files_and_pictures_are_attached_to_a_new_mail(cx: &mut TestAppContext) {
    use crate::composer::{ComposeSheetEvent, OfferedFiles};
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.new_compose(cx));
    cx.run_until_parked();
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());

    let plan = dir.path().join("plan.pdf");
    std::fs::write(&plan, b"plan").expect("file");
    let missing = dir.path().join("missing.pdf");
    sheet.update(cx, |_, cx| {
        let files = OfferedFiles::Paths(vec![plan, missing]);
        cx.emit(ComposeSheetEvent::AttachFiles(files));
    });
    cx.run_until_parked();
    let picture = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1, 2, 3]);
    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&picture));
    cx.simulate_keystrokes("cmd-v");
    cx.run_until_parked();

    let names = sheet.read_with(cx, |sheet, _| {
        let names = sheet.attachments().iter();
        names.map(|file| file.filename.clone()).collect::<Vec<_>>()
    });
    assert_eq!(names, ["plan.pdf", "image.png"]);
}

// ---------------------------------------------------------------------------
// 5. Search: run_search returns FTS5 hits
// ---------------------------------------------------------------------------

#[gpui::test]
fn palette_typing_opens_fts_hit(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    cx.dispatch_action(crate::keyboard::OpenPalette);
    cx.run_until_parked();
    cx.simulate_keystrokes("w i n t e r g a r t e n");
    cx.run_until_parked();

    // The palette received the hits.
    let palette = shell.read_with(cx, |shell, _| shell.palette.clone());
    palette.read_with(cx, |palette, _| {
        assert!(!palette.hits.is_empty(), "palette hits populated");
        assert!(
            palette
                .hits
                .iter()
                .any(|h| h.subject.contains("Wintergarten")),
            "hit subjects match the query"
        );
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(!s.overlay_active(cx));
        assert_eq!(
            s.inbox_list.read(cx).selected_key.as_deref(),
            Some("thread-1")
        );
    });
}

#[gpui::test]
fn run_search_empty_query_clears_hits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.update(cx, |shell, cx| {
        shell.run_search("Wintergarten".to_owned(), cx)
    });
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.run_search(String::new(), cx));
    cx.run_until_parked();

    let palette = shell.read_with(cx, |shell, _| shell.palette.clone());
    palette.read_with(cx, |palette, _| {
        assert!(palette.hits.is_empty(), "empty query clears palette hits");
    });
}

// ---------------------------------------------------------------------------
// 6. Calendar event CRUD: save creates cal_objects + cal_instances, delete removes
// ---------------------------------------------------------------------------

pub(super) fn sample_event(calendar_id: i64) -> EventForm {
    let today = chrono::Local::now().date_naive();
    EventForm {
        summary: "Dentist".to_owned(),
        location: "Berlin".to_owned(),
        description: "Consultation".into(),
        conference: "https://meet.example.invalid/room".into(),
        all_day: false,
        start_date: today,
        end_date: today,
        start_time: "10:00".into(),
        end_time: "11:00".into(),
        tzid: None,
        calendar_id: Some(calendar_id),
        rec: crate::calendar_ui::NO_RECURRENCE,
        rec_custom: None,
        alarm: crate::calendar_ui::AlarmChoice::Minutes(15),
        transparency: crate::calendar_ui::Transparency::Opaque,
    }
}

#[gpui::test]
fn editing_and_deleting_one_occurrence_preserves_siblings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let calendar_id = seed_calendar(services.db()).expect("calendar");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let mut form = sample_event(calendar_id);
    let today = form.start_date;
    form.rec_custom = Some("FREQ=DAILY;COUNT=3".into());
    shell.update(cx, |shell, cx| {
        shell.save_calendar_event_request(&SaveEventRequest::new(form.clone()), None, cx)
    });
    cx.run_until_parked();

    let (id,rid):(i64,String)=db.read(|conn|conn.query_row("SELECT object_id,recurrence_id FROM cal_instances ORDER BY start_utc LIMIT 1 OFFSET 1",[],|row|Ok((row.get(0)?,row.get(1)?)))).expect("second occurrence");
    let titles = || {
        db.read(|conn| {
            let mut stmt = conn.prepare("SELECT summary FROM cal_instances ORDER BY start_utc")?;
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .expect("titles")
    };
    form.start_date = today.succ_opt().expect("next day");
    form.end_date = form.start_date;
    form.summary = "Changed".into();
    form.rec_custom = None;
    shell.update(cx, |shell, cx| {
        shell.calendar_state.open_existing(id, Some(rid.clone()));
        shell.save_calendar_event_request(&SaveEventRequest::new(form.clone()), Some(id), cx);
    });
    cx.run_until_parked();
    assert_eq!(titles(), ["Dentist", "Changed", "Dentist"]);
    shell.update(cx, |shell, cx| {
        shell.calendar_state.open_existing(id, Some(rid));
        shell.delete_calendar_event_request(id, DELETE, cx);
    });
    cx.run_until_parked();
    assert_eq!(titles(), ["Dentist", "Dentist"]);
}

#[gpui::test]
fn moving_a_whole_series_from_a_later_occurrence_keeps_its_first_day(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let calendar_id = seed_calendar(services.db()).expect("calendar");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let mut form = sample_event(calendar_id);
    form.rec_custom = Some("FREQ=DAILY;COUNT=3".into());
    shell.update(cx, |shell, cx| {
        shell.save_calendar_event_request(&SaveEventRequest::new(form.clone()), None, cx);
    });
    cx.run_until_parked();
    let starts = || {
        db.read(|conn| {
            let sql = "SELECT object_id, recurrence_id, start_utc FROM cal_instances \
                       ORDER BY start_utc";
            let mut stmt = conn.prepare(sql)?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<Vec<(i64, String, i64)>>>()
        })
        .expect("instances")
    };
    let before = starts();
    let (id, rid, _) = before[1].clone();

    // The second day opens and moves by a quarter of an hour, for all events.
    let day = form.start_date.succ_opt().expect("next day");
    let later = |time: &str| format!("{}:15", &time[..2]);
    (form.start_date, form.end_date) = (day, day);
    form.start_time = later(&form.start_time);
    form.end_time = later(&form.end_time);
    let request = SaveEventRequest {
        scope: Some(crate::calendar_ui::CalendarEditScope::All),
        ..SaveEventRequest::new(form)
    };
    shell.update(cx, |shell, cx| {
        shell.calendar_state.open_existing(id, Some(rid));
        shell.save_calendar_event_request(&request, Some(id), cx);
    });
    cx.run_until_parked();
    let moved: Vec<i64> = starts().iter().map(|row| row.2).collect();
    let expected: Vec<i64> = before.iter().map(|row| row.2 + 15 * 60_000).collect();
    assert_eq!(moved, expected);
}

#[gpui::test]
fn calendar_event_save_creates_object_and_instances(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let calendar_id = seed_calendar(services.db()).expect("calendar");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let form = sample_event(calendar_id);
    shell.update(cx, |shell, cx| {
        shell.save_calendar_event_request(&SaveEventRequest::new(form.clone()), None, cx)
    });
    cx.run_until_parked();

    // cal_objects row exists.
    let object_count: i64 = db
        .read(|conn| conn.query_row("SELECT count(*) FROM cal_objects", [], |row| row.get(0)))
        .expect("count");
    assert_eq!(object_count, 1, "cal_objects row created");

    let ics: String = db
        .read(|conn| conn.query_row("SELECT ics FROM cal_objects", [], |row| row.get(0)))
        .expect("ics");
    let parsed = ferripost_dav::calendar::parse_calendar(&ics).expect("calendar");
    let event = parsed.children_named("VEVENT").next().expect("event");
    // Programs that do not know CONFERENCE find the address in place and notes.
    let call = "https://meet.example.invalid/room";
    assert_eq!(event.prop_text("LOCATION"), Some(format!("Berlin, {call}")));
    let notes = event.prop_text("DESCRIPTION").expect("notes");
    assert!(notes.starts_with("Consultation") && notes.contains(call));
    assert_eq!(
        event.prop_value("CONFERENCE"),
        Some("https://meet.example.invalid/room")
    );
    assert_eq!(event.prop_value("TRANSP"), Some("OPAQUE"));
    assert_eq!(
        ferripost_dav::calendar::read_alarms(event)[0].offset_seconds,
        -900
    );
    let start = ferripost_dav::calendar::read_time(event.prop("DTSTART"), None).expect("start");
    assert_eq!(start.tzid, form.tzid);
    // cal_instances row exists (materialized).
    let instance_count: i64 = db
        .read(|conn| conn.query_row("SELECT count(*) FROM cal_instances", [], |row| row.get(0)))
        .expect("count");
    assert_eq!(instance_count, 1, "cal_instances row materialized");

    // A create op is queued.
    let op_count: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT count(*) FROM cal_pending_ops WHERE kind = 'create'",
                [],
                |row| row.get(0),
            )
        })
        .expect("count");
    assert_eq!(op_count, 1, "create op queued");

    // Delete removes the object and its instances (create+delete=vanish).
    let object_id: i64 = db
        .read(|conn| conn.query_row("SELECT id FROM cal_objects LIMIT 1", [], |row| row.get(0)))
        .expect("object id");
    shell.update(cx, |shell, cx| {
        shell.delete_calendar_event_request(object_id, DELETE, cx)
    });
    cx.run_until_parked();

    let object_count: i64 = db
        .read(|conn| conn.query_row("SELECT count(*) FROM cal_objects", [], |row| row.get(0)))
        .expect("count");
    assert_eq!(
        object_count, 0,
        "cal_objects row deleted (create+delete=vanish)"
    );
}

// ---------------------------------------------------------------------------
// 7. App-Lock: configure_app_lock persists state, rejects invalid changes
// ---------------------------------------------------------------------------

#[gpui::test]
fn configure_app_lock_enables_and_persists(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    assert!(!lock.is_enabled(), "lock initially disabled");

    // Enable the lock with a password (first-time setup: no reauth needed).
    let result = shell.update(cx, |shell, cx| {
        shell.configure_app_lock(
            true,
            Some(Zeroizing::new("synthetic-password".to_owned())),
            None,
            5,
            cx,
        )
    });
    assert!(result.is_ok(), "first-time enable succeeds");
    assert!(lock.is_enabled(), "lock enabled in manager");
    assert_eq!(lock.idle_minutes(), 5, "idle minutes persisted");

    // The Settings UI state synced from the manager.
    let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
    settings.read_with(cx, |settings, _| {
        assert!(settings.state.app_lock, "UI state synced");
        assert_eq!(settings.state.app_lock_minutes, 5);
    });
}

#[gpui::test]
fn configure_app_lock_rejects_invalid_idle_minutes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // 7 minutes is not in ALLOWED_IDLE_MINUTES [0, 1, 5, 15, 60].
    let result = shell.update(cx, |shell, cx| {
        shell.configure_app_lock(
            true,
            Some(Zeroizing::new("synthetic-password".to_owned())),
            None,
            7,
            cx,
        )
    });
    assert!(result.is_err(), "invalid idle minutes rejected");
    assert!(!lock.is_enabled(), "state unchanged after rejection");
}

#[gpui::test]
fn configure_app_lock_rejects_short_password(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // MIN_PASSWORD_LEN is 6.
    let result = shell.update(cx, |shell, cx| {
        shell.configure_app_lock(true, Some(Zeroizing::new("short".to_owned())), None, 5, cx)
    });
    assert!(result.is_err(), "short password rejected");
    assert!(!lock.is_enabled(), "state unchanged after rejection");
}

#[gpui::test]
fn configure_app_lock_disable_requires_reauth(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // Enable first.
    shell
        .update(cx, |shell, cx| {
            shell.configure_app_lock(
                true,
                Some(Zeroizing::new("synthetic-password".to_owned())),
                None,
                5,
                cx,
            )
        })
        .expect("enable");
    assert!(lock.is_enabled());

    // Disable WITHOUT reauth: denied.
    let result = shell.update(cx, |shell, cx| {
        shell.configure_app_lock(false, None, None, 5, cx)
    });
    assert!(result.is_err(), "disable without reauth denied");
    assert!(lock.is_enabled(), "lock still enabled");

    // Disable WITH the correct password: succeeds.
    let result = shell.update(cx, |shell, cx| {
        shell.configure_app_lock(
            false,
            None,
            Some(Zeroizing::new("synthetic-password".to_owned())),
            5,
            cx,
        )
    });
    assert!(result.is_ok(), "disable with reauth succeeds");
    assert!(!lock.is_enabled(), "lock disabled");
}

// ---------------------------------------------------------------------------
// 8. Ferris Ask: local_only with no endpoint fails cleanly; CancelAsk cancels
// ---------------------------------------------------------------------------

#[gpui::test]
fn ferris_ask_local_only_without_endpoint_fails_cleanly(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // Set local_only = true.
    let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
    settings.update(cx, |settings, cx| {
        settings.state.local_only = true;
        cx.notify();
    });
    cx.run_until_parked();

    // Ask a question — no local endpoint is configured, so it must fail
    // honestly (zero remote calls, no faked answer).
    let ferris = shell.read_with(cx, |shell, _| shell.ferris_view.clone());
    ferris.update(cx, |view, cx| {
        view.set_query("Was ist wichtig?", cx);
        view.ask(cx);
    });
    cx.run_until_parked();

    ferris.read_with(cx, |view, _| {
        let messages = view.store().messages();
        let has_answer = messages
            .iter()
            .any(|m| m.role == crate::views::FerrisRole::Assistant && !m.content.is_empty());
        assert!(
            !has_answer,
            "no faked answer when no provider is configured"
        );
    });
}

#[gpui::test]
fn ferris_cancel_ask_drops_task(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let ferris = shell.read_with(cx, |shell, _| shell.ferris_view.clone());
    // CancelAsk drops Ferris_task (which is None initially — must not panic).
    ferris.update(cx, |view, cx| view.cancel_ask(cx));
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.ferris_task.is_none(), "ferris_task dropped");
    });
}

/// Every sync reloads the open thread. A reply that is being written must
/// survive that, whether or not the thread itself changed.
#[gpui::test]
fn a_background_refresh_keeps_the_open_reply(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| {
        shell.open_inline_reply_for_thread("thread-1", crate::composer::ReplyMode::Reply, cx);
    });
    let (sheet, card) = shell.read_with(cx, |shell, cx| {
        let sheet = shell.email_sheet.clone();
        let card = sheet.read(cx).reply_card().expect("open reply");
        (sheet, card)
    });
    let refresh = |cx: &mut gpui::VisualTestContext| {
        shell.update(cx, |shell, cx| shell.load_mailbox(cx));
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| {
            let reply = shell.email_sheet.read(cx).reply_card();
            assert_eq!(reply, Some(card.clone()));
            assert_eq!(shell.inline_reply_thread.as_deref(), Some("thread-1"));
            shell.email_sheet.clone()
        })
    };
    assert_eq!(refresh(cx), sheet, "nothing changed, nothing is rebuilt");
    db.write(|tx| tx.execute("UPDATE messages SET subject = 'New subject'", []))
        .expect("change");
    assert_ne!(refresh(cx), sheet);
}
