//! End-to-end integration tests for the live background stages,
//! desktop hooks and event-bus refresh wiring. Everything runs against real
//! migrated databases and synthetic fixtures only — never a user profile or
//! a real vault: a file-backed `DbHandle` in a `tempfile` directory with a
//! `MemoryVault`. Platform edges use the injectable doubles
//! (`RecordingNotificationSink`, `StubFilePicker`), so no test touches the
//! Keychain, Touch ID or a real notification center.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferripost_core::{AppError, AppEvent, EventBus, MessageId};
use ferripost_db::DbHandle;
use ferripost_db::vault::{MemoryVault, SecretVault};
use ferripost_macos::file_picker::StubFilePicker;
use ferripost_macos::notifications::RecordingNotificationSink;
use ferripost_security::{AppLockManager, LockChanges};
use gpui::{TestAppContext, VisualTestContext};
use rusqlite::params;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::app::background;
use crate::app::runtime::{AppDataDirs, AppRuntime, DB_KEY_LABEL, app_lock_manager};
use crate::app::services::{LiveAppServices, NotificationKind, load_or_create_db_key};
use crate::app::startup::{BackgroundStageId, StartupBackgroundScheduler};
use crate::composer::{Composer as _, ComposerEvent};
use crate::reader::{
    HtmlMailHost, LinkClickDecision, MailFrameConfig, NativeMailHost, NavigationPolicy,
    prepare_mail_frame,
};
use crate::shell::Shell;

// Fixtures

fn event_bus() -> Arc<EventBus> {
    Arc::new(EventBus::new(NonZeroUsize::new(64).expect("nonzero")))
}

type TestServices = (Arc<LiveAppServices>, Arc<AppLockManager>, Arc<DbHandle>);

/// Live services with injectable platform doubles on a fresh database in `dir`.
pub(super) fn test_services_with_platform(
    dir: &TempDir,
    sink: Arc<dyn ferripost_macos::notifications::NotificationSink>,
    picker: Arc<StubFilePicker>,
) -> Result<TestServices, AppError> {
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let key = load_or_create_db_key(
        vault.as_ref(),
        DB_KEY_LABEL,
        &dir.path().join("background.db"),
    )?;
    let db = Arc::new(
        DbHandle::open(&dir.path().join("background.db"), key)
            .map_err(|_| AppError::Unavailable)?,
    );
    let dirs = AppDataDirs::at(dir.path().to_path_buf());
    let lock = app_lock_manager(&dirs, vault.clone(), true)?;
    let services = Arc::new(LiveAppServices::with_platform(
        db.clone(),
        event_bus(),
        vault,
        lock.clone(),
        dirs.root(),
        sink,
        picker,
    )?);
    Ok((services, lock, db))
}

fn test_services(dir: &TempDir) -> Result<TestServices, AppError> {
    test_services_with_platform(
        dir,
        Arc::new(RecordingNotificationSink::new()),
        Arc::new(StubFilePicker::default()),
    )
}

/// Seeds one account, an INBOX folder and two messages in one thread.
fn seed_mail(db: &DbHandle) -> Result<(i64, i64, i64), AppError> {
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
        Ok((account, folder, first))
    })
    .map_err(|_| AppError::Unavailable)
}

/// Enables the app lock with a synthetic password and locks it.
fn enable_lock(lock: &AppLockManager) -> Result<(), AppError> {
    lock.configure(
        LockChanges {
            enabled: Some(true),
            idle_minutes: Some(5),
            new_password: Some(Zeroizing::new("synthetic-password".to_owned())),
        },
        None,
    )?;
    lock.lock_now()
}

/// The shell entity + visual context pair returned by [`test_shell`].
type ShellCtx<'a> = (gpui::Entity<Shell>, &'a mut VisualTestContext);

fn test_shell(cx: &mut TestAppContext, services: Arc<LiveAppServices>) -> ShellCtx<'_> {
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services, scheduler);
        window.focus(&shell.focus_handle(), cx);
        shell
    })
}

// 1. boot_live runs all four stages in order and disposes cleanly

#[test]
fn boot_live_runs_all_four_stages_in_order_and_disposes_cleanly() -> Result<(), AppError> {
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let dirs = AppDataDirs::at(dir.path().to_path_buf());
    let runtime = AppRuntime::boot_live(dirs, vault, true)?;
    assert!(runtime.tokio.is_some(), "boot_live owns the tokio runtime");

    runtime.scheduler.arm();
    runtime.scheduler.inbox_usable();

    // The stage closures run on the scheduler's background thread; each
    // spawns its async loop onto the tokio runtime and returns immediately.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if runtime.scheduler.snapshot().ran.len() == 4 {
            break;
        }
        if std::time::Instant::now() > deadline {
            panic!("not all stages ran: {:?}", runtime.scheduler.snapshot().ran);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let snapshot = runtime.scheduler.snapshot();
    assert_eq!(
        snapshot.ran,
        vec![
            BackgroundStageId::Network,
            BackgroundStageId::Ai,
            BackgroundStageId::Calendar,
            BackgroundStageId::Updates,
        ],
        "canonical stage order"
    );

    // Dispose cancels the stage token; every tokio loop selects on it, so
    // the runtime drops without hanging.
    runtime.scheduler.dispose();
    let snapshot = runtime.scheduler.snapshot();
    assert!(snapshot.disposed);
    assert!(runtime.scheduler.cancellation().is_cancelled());
    Ok(())
}

fn note(id: &str, title: &str, body: &str) -> ferripost_macos::notifications::NativeNotification {
    ferripost_macos::notifications::NativeNotification {
        id: id.to_owned(),
        title: title.to_owned(),
        body: body.to_owned(),
        subtitle: Some("Secret second line".to_owned()),
        sound: false,
        button: None,
    }
}

// 2. Gated delivery: masked while locked, revealed when unlocked

#[test]
fn deliver_notification_and_calendar_reminder_mask_when_locked_and_reveal_when_unlocked()
-> Result<(), AppError> {
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let sink = Arc::new(RecordingNotificationSink::new());
    let (services, lock, _db) =
        test_services_with_platform(&dir, sink.clone(), Arc::new(StubFilePicker::default()))?;

    // Unlocked: real content reaches the sink for BOTH kinds.
    let mail = services.deliver_notification(
        NotificationKind::Mail,
        false,
        note("m1", "Project X", "Anna: hi"),
    )?;
    assert!(!mail.masked);
    let calendar = services.deliver_notification(
        NotificationKind::Calendar,
        false,
        note("c1", "Dentist", "Tomorrow 10:00"),
    )?;
    assert!(!calendar.masked);
    let delivered = sink.delivered();
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[0].title, "Project X");
    assert_eq!(delivered[1].title, "Dentist");

    // Locked: both degrade to the generic placeholder at the sink — no
    // subject, sender or event title may EVER reach the OS while locked.
    enable_lock(&lock)?;
    assert!(lock.is_locked());
    services.deliver_notification(
        NotificationKind::Mail,
        false,
        note("m2", "Secret subject", "Secret sender"),
    )?;
    services.deliver_notification(
        NotificationKind::Calendar,
        false,
        note("c2", "Dentist", "Tomorrow 10:00"),
    )?;
    let delivered = sink.delivered();
    assert_eq!(delivered.len(), 4);
    assert_eq!(delivered[2].title, "Ferripost");
    assert_eq!(delivered[2].body, "Neue E-Mail");
    assert_eq!(delivered[3].title, "Ferripost");
    assert_eq!(delivered[3].body, "Anstehende Erinnerung");
    assert!(
        !delivered[2..].iter().any(|n| n.title.contains("Secret")
            || n.body.contains("Secret")
            || n.title == "Dentist"
            || n.subtitle.is_some()),
        "no unmasked content while locked: {delivered:?}"
    );

    // Unlocked again: content flows once more.
    lock.unlock_with_password(Zeroizing::new("synthetic-password".to_owned()))?;
    let mail = services.deliver_notification(
        NotificationKind::Mail,
        false,
        note("m3", "Project X", "hi"),
    )?;
    assert!(!mail.masked);
    Ok(())
}

#[test]
fn notification_authorization_cannot_bypass_an_intervening_lock() -> Result<(), AppError> {
    use ferripost_macos::notifications::{NativeNotification, NotificationSink};
    #[derive(Default)]
    struct LockOnAuthorization(std::sync::OnceLock<Arc<AppLockManager>>);
    impl NotificationSink for LockOnAuthorization {
        fn is_available(&self) -> bool {
            true
        }
        fn authorize(&self) -> Result<(), AppError> {
            self.0.get().expect("lock").lock_now()
        }
        fn deliver(&self, item: &NativeNotification) -> Result<(), AppError> {
            assert_eq!(item.title, "Ferripost");
            assert_eq!(item.body, "Neue E-Mail");
            Ok(())
        }
    }
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let sink = Arc::new(LockOnAuthorization::default());
    let (services, lock, _) =
        test_services_with_platform(&dir, sink.clone(), Arc::new(StubFilePicker::default()))?;
    enable_lock(&lock)?;
    lock.unlock_with_password(Zeroizing::new("synthetic-password".into()))?;
    assert!(sink.0.set(lock).is_ok());
    assert!(
        services
            .deliver_notification(NotificationKind::Mail, false, note("id", "Subject", "Body"))?
            .masked
    );
    Ok(())
}

// 3. System lock monitor locks the manager on sleep/screen-lock

#[test]
fn system_lock_monitor_trigger_locks_manager() -> Result<(), AppError> {
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let (_services, lock, _db) = test_services(&dir)?;
    // Enable the lock but stay unlocked: the monitor must do the locking.
    lock.configure(
        LockChanges {
            enabled: Some(true),
            idle_minutes: Some(5),
            new_password: Some(Zeroizing::new("synthetic-password".to_owned())),
        },
        None,
    )?;
    assert!(!lock.is_locked(), "configure alone does not lock");

    let callback_lock = lock.clone();
    let monitor =
        match ferripost_macos::lock_monitor::SystemLockMonitor::start(Arc::new(move || {
            let _ = callback_lock.lock_now();
        })) {
            Ok(monitor) => monitor,
            // Off macOS the monitor fails closed; there is nothing to prove.
            Err(AppError::Unavailable) => return Ok(()),
            Err(error) => return Err(error),
        };

    monitor.trigger_for_test();
    assert!(lock.is_locked(), "sleep/screen-lock locks the manager");

    // Dropping the monitor deactivates the callback: late events are no-ops.
    drop(monitor);
    lock.unlock_with_password(Zeroizing::new("synthetic-password".to_owned()))?;
    assert!(!lock.is_locked());
    Ok(())
}

// 4. NativeMailHost fails closed and always cancels navigation

#[test]
fn native_mail_host_fails_closed_before_rules_and_always_cancels_navigation() -> Result<(), AppError>
{
    let mut host = NativeMailHost::new(false, true);
    let frame = prepare_mail_frame("<p>hi</p>", &HashMap::new(), &MailFrameConfig::default())?;

    // Before the rules are installed, loading is refused (fail closed).
    assert!(!host.content_rules_active());
    assert!(matches!(
        host.load_frame(&frame),
        Err(AppError::PolicyDenied)
    ));

    // Off the main thread the WKContentRuleList compile fails closed; the
    // host unmounts and stays inactive either way.
    if host.install_content_rules().is_err() {
        assert!(!host.content_rules_active());
        assert!(matches!(
            host.load_frame(&frame),
            Err(AppError::PolicyDenied)
        ));
    }

    // Navigation is ALWAYS cancelled; dangerous schemes are refused outright.
    let decision = host.handle_navigation_request("click", "javascript:alert(1)");
    assert_eq!(decision.policy, NavigationPolicy::Cancel);
    assert_eq!(decision.link, LinkClickDecision::Refuse);
    let decision =
        host.handle_navigation_request("Example", "https://example.com/p?utm_source=x&id=42");
    assert_eq!(decision.policy, NavigationPolicy::Cancel);
    assert_eq!(
        decision.link,
        LinkClickDecision::OpenExternal("https://example.com/p?id=42".to_owned())
    );
    assert_eq!(host.navigation_log.len(), 2);
    Ok(())
}

// 5. Update check: zero network when blocked, semver comparison when live

#[test]
fn update_check_blocks_when_local_only_or_disabled_and_detects_newer_release()
-> Result<(), AppError> {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|_| AppError::Unavailable)?;
    let port = listener
        .local_addr()
        .map_err(|_| AppError::Unavailable)?
        .port();
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let body = Arc::new(Mutex::new("{\"tag_name\":\"v9.9.9\"}".to_owned()));
    let server = {
        let hits = hits.clone();
        let stop = stop.clone();
        let body = body.clone();
        std::thread::spawn(move || {
            listener.set_nonblocking(true).expect("nonblocking");
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // On macOS an accepted socket stays non-blocking.
                        stream.set_nonblocking(false).expect("blocking");
                        hits.fetch_add(1, Ordering::SeqCst);
                        let mut buf = [0_u8; 2048];
                        let _ = stream.read(&mut buf);
                        let payload = body.lock().map(|b| b.clone()).unwrap_or_default();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
    };
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let runtime = background::build_tokio_runtime()?;
    let cancel = tokio_util::sync::CancellationToken::new();

    // local_only: ZERO network calls.
    let result = runtime.block_on(background::run_update_check_url(
        &url, true, true, "0.0.1", &cancel,
    ))?;
    assert_eq!(result, None);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "local_only must not hit the network"
    );

    // auto_update off: ZERO network calls.
    let result = runtime.block_on(background::run_update_check_url(
        &url, false, false, "0.0.1", &cancel,
    ))?;
    assert_eq!(result, None);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "auto_update=false must not hit the network"
    );

    // Plain http to a non-loopback host is refused before any request.
    let refused = runtime.block_on(background::run_update_check_url(
        "http://example.com/x",
        false,
        true,
        "0.0.1",
        &cancel,
    ));
    assert!(matches!(refused, Err(AppError::PolicyDenied)));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Enabled: a strictly newer tag is reported (leading 'v' stripped).
    let result = runtime.block_on(background::run_update_check_url(
        &url, false, true, "0.0.1", &cancel,
    ))?;
    assert_eq!(result, Some("9.9.9".to_owned()));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // An older tag is not reported.
    *body.lock().map_err(|_| AppError::Unavailable)? = "{\"tag_name\":\"v0.0.1\"}".to_owned();
    let result = runtime.block_on(background::run_update_check_url(
        &url, false, true, "9.9.9", &cancel,
    ))?;
    assert_eq!(result, None);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    stop.store(true, Ordering::SeqCst);
    server.join().map_err(|_| AppError::Unavailable)?;
    Ok(())
}

// 6. Event bus: mailbox and calendar events refresh the shell

#[gpui::test]
fn event_bus_mailbox_and_calendar_events_refresh_shell(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, folder, _msg) = seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    shell.read_with(cx, |shell, cx| {
        let rows = shell.inbox_list.read(cx).rows.clone();
        assert!(
            rows.iter().any(|r| r.subject.contains("Wintergarten")),
            "seeded thread listed"
        );
    });

    // A new thread arrives; the mailbox-level event must reload the list.
    let new_id = db
        .write(|tx| {
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
                 VALUES(?1,?2,3,'thread-2','Budget 2026','ferris@example.invalid',3000)",
                params![account, folder],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .expect("insert");
    services.events().publish(AppEvent::MessageChanged(
        MessageId::try_from(new_id).expect("message id"),
    ));
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let rows = shell.inbox_list.read(cx).rows.clone();
        assert!(
            rows.iter().any(|r| r.subject == "Budget 2026"),
            "mailbox event refreshed the list: {:?}",
            rows.iter().map(|r| r.subject.clone()).collect::<Vec<_>>()
        );
    });

    // A calendar event reloads the calendar pane.
    let now = chrono::Local::now().timestamp_millis();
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
        tx.execute(
            "INSERT INTO cal_objects(id,calendar_id,href,uid,ics) VALUES(9,7,'test.ics','test','')",
            [],
        )?;
        tx.execute(
            "INSERT INTO cal_instances(object_id,calendar_id,start_utc,end_utc,summary) VALUES(9,7,?1,?2,'Standup')",
            params![now, now + 60_000],
        )?;
        Ok(())
    })
    .expect("seed calendar");
    services.events().publish(AppEvent::CalendarChanged(
        ferripost_core::CalendarId::try_from(7).expect("calendar id"),
    ));
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert!(
            !shell.calendar_sheet.read(cx).events.is_empty(),
            "calendar event refreshed the pane"
        );
    });
}

#[gpui::test]
fn discovered_calendar_accepts_editor_clicks_after_theme_change(cx: &mut TestAppContext) {
    use gpui::{Modifiers, px, size};
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.simulate_resize(size(px(1500.), px(1400.)));
    db.write(|tx| {
        tx.execute("INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
             VALUES(42,'Test','https://dav.example.invalid/','/home/','test',0)", [])?;
        Ok(tx.execute("INSERT INTO calendars(id,account_id,url,display_name) VALUES(7,42,'https://dav.example.invalid/home/work/','Work')", [])?)
    }).expect("discovery");
    let syncing = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| shell.calendar_sidebar.read(cx).syncing)
    };
    services.events().publish(AppEvent::CalendarsSyncing);
    assert!(syncing(cx), "the sidebar says that a sync runs");
    services.events().publish(AppEvent::CalendarsRefreshed);
    assert!(!syncing(cx));
    cx.dispatch_action(crate::keyboard::GoCalendar);
    cx.run_until_parked();
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    };
    click(cx, "cal-new");
    click(cx, "event-text-0");
    cx.simulate_keystrokes("m e e t");
    cx.dispatch_action(crate::shell::ToggleMode);
    cx.run_until_parked();
    click(cx, "event-show-as");
    click(cx, "event-show-as-1");
    click(cx, "editor-save");
    let ics: String = db
        .read(|conn| Ok(conn.query_row("SELECT ics FROM cal_objects", [], |r| r.get(0))?))
        .expect("saved event");
    assert!(ics.contains("SUMMARY:meet"));
    assert!(ics.contains("TRANSP:TRANSPARENT"));
    assert!(shell.read_with(cx, |s, _| s.calendar.view.editor_state.is_none()));
}

// 7. Stub file picker enforces the bounds through live services

#[gpui::test]
fn stub_file_picker_enforces_bounds_through_live_services(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let small = dir.path().join("note.txt");
    std::fs::write(&small, b"hello").expect("write small");

    let sink = Arc::new(RecordingNotificationSink::new());
    let (services, _lock, _db) =
        test_services_with_platform(&dir, sink, Arc::new(StubFilePicker::new(vec![small])))
            .expect("services");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    // A valid pick flows through the shell into the compose sheet.
    let sheet = shell.read_with(cx, |shell, _| shell.compose_sheet.clone());
    sheet.update(cx, |_, cx| cx.emit(ComposerEvent::PickAttachments));
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        let attachments = shell.compose_sheet.read(cx).attachments();
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].filename, "note.txt");
    });

    // Over 18 MiB: the bounded loader rejects before reading a single byte.
    let big_dir = tempfile::tempdir().expect("temp dir");
    let big = big_dir.path().join("big.bin");
    std::fs::write(&big, vec![0_u8; 18 * 1024 * 1024 + 1]).expect("write big");
    let (big_services, _lock2, _db2) = test_services_with_platform(
        &big_dir,
        Arc::new(RecordingNotificationSink::new()),
        Arc::new(StubFilePicker::new(vec![big])),
    )
    .expect("big services");
    assert!(matches!(
        big_services.file_picker().pick_attachments(0, 0),
        Err(AppError::InvalidInput)
    ));
    // The caps apply to the sum: a full budget rejects any further file.
    assert!(matches!(
        services.file_picker().pick_attachments(0, 18 * 1024 * 1024),
        Err(AppError::InvalidInput)
    ));
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn system_lock_hooks_unmount_live_shell_even_when_lock_event_lags(cx: &mut TestAppContext) {
    use crate::{
        composer::ComposerEnv,
        theme::{Mode, Theme},
        views::AppLockGate,
    };
    use gpui::AppContext;
    let dir = tempfile::tempdir().expect("dir");
    let runtime = AppRuntime::boot(
        AppDataDirs::at(dir.path().into()),
        Arc::new(MemoryVault::default()),
        vec![],
        true,
    )
    .expect("boot");
    let services = runtime.services;
    seed_mail(services.db()).expect("seed");
    let lock = services.lock_manager().clone();
    lock.configure(
        LockChanges {
            enabled: Some(true),
            new_password: Some(Zeroizing::new("synthetic-password".into())),
            ..Default::default()
        },
        None,
    )
    .expect("enable");
    let callback = lock.clone();
    let monitor = ferripost_macos::lock_monitor::SystemLockMonitor::start(Arc::new(move || {
        callback.lock_now().expect("lock");
    }))
    .expect("monitor");
    let hooks = monitor.hooks();
    cx.update(|cx| {
        cx.set_global(crate::ProcessLifetime {
            _full_speed: ferripost_macos::power::FullSpeed::keep(),
            _lock_monitor: Some(monitor),
            _tokio: None,
        })
    });
    let factory = services.clone();
    let (gate, cx) = cx.add_window_view(|_, cx| {
        let mut gate = AppLockGate::new(
            ComposerEnv::new(Theme::Ferripost, Mode::Dark, ferripost_core::Language::En),
            false,
            move |app| {
                app.new(|cx| Shell::with_services(cx, factory.clone(), runtime.scheduler.clone()))
            },
            cx,
        );
        gate.bind_manager(lock.clone(), cx);
        gate
    });
    cx.update(|_, cx| crate::connect_lock_events(&gate, &services, cx));
    let mut observer = services.events().subscribe();
    for lag in [false, true] {
        assert!(gate.read_with(cx, |g, _| g.child().is_some()));
        hooks.trigger();
        assert_eq!(observer.try_recv(), Ok(AppEvent::LockChanged(true)));
        if lag {
            for _ in 0..100 {
                services.events().publish(AppEvent::AnnotationsChanged);
            }
        }
        cx.run_until_parked();
        assert!(lock.is_locked());
        assert!(gate.read_with(cx, |g, _| g.is_locked() && g.child().is_none()));
        if !lag {
            lock.unlock_with_password(Zeroizing::new("synthetic-password".into()))
                .expect("unlock");
            assert_eq!(observer.try_recv(), Ok(AppEvent::LockChanged(false)));
            cx.run_until_parked();
        }
    }
}

#[gpui::test]
fn lagged_shell_reloads_mailbox_without_another_mail_event(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    let (_, _, id) = seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    db.write(|tx| {
        Ok(tx.execute(
            "UPDATE messages SET subject='Recovered' WHERE thread_key='thread-1'",
            [],
        )?)
    })
    .expect("update");
    services.events().publish(AppEvent::MessageChanged(
        MessageId::try_from(id).expect("id"),
    ));
    for _ in 0..100 {
        services.events().publish(AppEvent::AnnotationsChanged);
    }
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, cx| {
        s.inbox_list
            .read(cx)
            .rows
            .iter()
            .any(|r| r.subject == "Recovered")
    }));
}

#[gpui::test]
fn persisted_auto_check_reaches_visible_update_banner(cx: &mut TestAppContext) {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    let settings = shell.read_with(cx, |s, _| s.settings.clone());
    for enabled in [true, false, true] {
        settings.update(cx, |s, cx| {
            s.state.auto_update = enabled;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            db.read_err(|c| ferripost_db::repos::get_setting(c, "updates.autoCheck"))
                .expect("setting")
                .as_deref(),
            Some(if enabled { "1" } else { "0" })
        );
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/latest", listener.local_addr().expect("address"));
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.read(&mut [0; 2048]).expect("read");
        write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{{\"tag_name\":\"v9.9.9\"}}").expect("reply");
    });
    background::build_tokio_runtime()
        .expect("runtime")
        .block_on(background::updates::updates_pass(
            &url,
            &services,
            &tokio_util::sync::CancellationToken::new(),
        ))
        .expect("check");
    server.join().expect("server");
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-notice").is_some());
    shell.read_with(cx, |s, cx| assert!(matches!(s.update_banner.read(cx).notices().current(), Some(crate::views::UpdateNotice::Available {version, release_url}) if version == "9.9.9" && release_url.starts_with("https://"))));
}

#[gpui::test]
fn ferris_tokio_stream_preserves_history_and_local_protected_context(cx: &mut TestAppContext) {
    use crate::views::{FerrisMessage, FerrisRole};
    use ferripost_ai::providers::{ApiStyle, registry::ProfileInput};
    use std::io::{BufRead, BufReader, Read, Write};
    // The answer comes from a thread that GPUI does not know.
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    db.write(|tx| Ok(tx.execute("INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
        VALUES('first','first@example.invalid','imap','password','localhost',993,'localhost',465,0)", [])?)).expect("inactive account");
    let (_, _, id) = seed_mail(&db).expect("seed");
    db.write(|tx| {
        tx.execute("DELETE FROM messages WHERE id <> ?1", [id])?;
        for (key, value) in [("privacy.localOnly", "1"), ("pgp.aiPolicy", "local")] {
            ferripost_db::repos::set_setting(tx, key, value)?;
        }
        tx.execute("INSERT INTO message_security(message_id,format,encrypted,signature,checked_at) VALUES(?1,'pgp',1,'none',1000)", [id])?;
        Ok(())
    }).expect("policy");
    let runtime = background::build_tokio_runtime().expect("runtime");
    services.set_tokio(runtime.handle().clone());
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base_url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    let ferris = shell.read_with(cx, |s, cx| {
        let profile = s
            .settings
            .read(cx)
            .registry
            .as_ref()
            .expect("registry")
            .create_profile(&ProfileInput {
                name: "test-model".into(),
                base_url,
                api_style: ApiStyle::Chat,
                is_local: true,
            })
            .expect("profile");
        db.write(|tx| {
            ferripost_db::repos::set_setting(tx, "ai.draftProfile", &profile.id)
                .and_then(|()| ferripost_db::repos::set_setting(tx, "ai.draftModel", "test-model"))
        })
        .expect("assign draft profile");
        s.ferris_view.clone()
    });
    let (finish, release) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        // First the app asks what the model can do. This server doesn't know.
        let (mut socket, _) = listener.accept().expect("accept");
        let mut first = String::new();
        BufReader::new(&socket)
            .read_line(&mut first)
            .expect("request");
        assert!(first.contains("/api/show"), "{first}");
        write!(
            socket,
            "HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n"
        )
        .expect("answer");
        drop(socket);
        let (mut socket, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(&socket);
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).expect("header") > 0);
            if line == "\r\n" {
                break;
            }
            if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                len = size.trim().parse().expect("length");
            }
        }
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).expect("body");
        let req: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        let turns = req["messages"].as_array().expect("turns");
        assert_eq!(turns[1]["role"], "assistant");
        assert_eq!(turns[1]["content"], "Prior answer");
        assert!(
            turns.last().expect("question")["content"]
                .as_str()
                .expect("text")
                .contains("ferris@example.invalid")
        );
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
        )
        .expect("headers");
        let delta = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n";
        socket.write_all(delta.as_bytes()).expect("first");
        release
            .recv_timeout(Duration::from_secs(8))
            .expect("consumer");
        socket
            .write_all(delta.repeat(100).as_bytes())
            .expect("burst");
        socket.write_all(b"data: [DONE]\n\n").expect("finish");
    });
    ferris.update(cx, |v, cx| {
        v.open_conversation(
            1,
            vec![FerrisMessage {
                role: FerrisRole::Assistant,
                content: "Prior answer".into(),
                at_ms: 0,
                pending: false,
                sources: vec![],
            }],
            cx,
        );
        v.set_query("What happened yesterday in Wintergarten?", cx);
        v.ask(cx);
    });
    for pending in [true, false] {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if ferris.read_with(cx, |v, _| {
                assert!(v.store().ask_error().is_none(), "request failed");
                v.store().messages().last().is_some_and(|m| {
                    m.pending == pending && m.content == "x".repeat(if pending { 1 } else { 101 })
                })
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing stream progress"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        if pending {
            finish.send(()).expect("release");
        }
    }
    server.join().expect("server");
}

#[test]
fn stage_unwind_restarts_after_backoff_and_honors_cancel() -> Result<(), AppError> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let (services, _, _) = test_services(&dir)?;
    let runtime = background::build_tokio_runtime()?;
    let attempts = AtomicUsize::new(0);
    let cancel = tokio_util::sync::CancellationToken::new();
    runtime.block_on(async {
        let start = tokio::time::Instant::now();
        let stage = background::supervise_stage("fixture", services, cancel.clone(), |_, token| {
            let count = attempts.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_ne!(count, 0, "synthetic stage panic");
                token.cancel();
            }
        });
        tokio::time::timeout(Duration::from_secs(12), stage)
            .await
            .expect("restart");
        assert!(start.elapsed() >= background::SUPERVISE_MIN_BACKOFF);
    });
    assert!(cancel.is_cancelled());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    Ok(())
}
