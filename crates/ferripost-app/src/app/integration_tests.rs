//! End-to-end integration tests for the Wave 4D composition root.
//!
//! Everything runs against real migrated databases (all 56 migrations) and
//! synthetic fixtures only — never a user profile or a real vault:
//! `ferripost_test_harness::TestDb::open_in_memory()` proves the migrated schema
//! and the harness seeding; the live `LiveAppServices` proofs use a
//! file-backed `DbHandle` in a `tempfile` directory (a `DbHandle` is
//! file-backed by design — `crates/ARCHITECTURE.md` mandates one shared
//! handle per file) with a `MemoryVault`, so no test ever touches the
//! Keychain.

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferripost_core::{
    AccountId, AppError, AppServices, EventBus, FolderId, Language, MessageId, SecurityService,
    SettingsKey, SettingsValue,
};
use ferripost_db::DbHandle;
use ferripost_db::repos;
use ferripost_db::vault::{MemoryVault, SecretVault};
use ferripost_security::AppLockManager;
use ferripost_test_harness::TestDb;
use gpui::{AppContext, TestAppContext};
use rusqlite::params;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::app::menus::key_bindings;
use crate::app::runtime::{AppDataDirs, DB_KEY_LABEL, app_lock_manager};
use crate::app::services::{
    LiveAppServices, NotificationKind, gate_notification, load_or_create_db_key,
};
use crate::app::startup::{
    BackgroundStage, BackgroundStageId, SchedulerSnapshot, StartupBackgroundScheduler,
    StartupTrigger,
};
use crate::composer::ComposerEnv;
use crate::keyboard::{
    EscapeCascade, GoCalendar, GoFerris, GoInbox, GoTasks, GoWaiting, NewCompose, OpenPalette,
    OpenSettings,
};
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{Shell, ShellView};
use crate::theme::{Mode, Theme};
use crate::views::{AppLockGate, UnlockFailure};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Polls a service future to completion on a current-thread runtime. The
/// composition root's service futures do their short WAL reads inline (the
/// `ferripost_dav::DbCalendarService` pattern), so no I/O driver is needed.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime");
    runtime.block_on(future)
}

fn event_bus() -> Arc<EventBus> {
    Arc::new(EventBus::new(NonZeroUsize::new(64).expect("nonzero")))
}

/// Maps a repository error into the `rusqlite::Error` channel the
/// `DbHandle::read` closures use (same mapping as the composition root).
fn sq(error: ferripost_db::DbError) -> rusqlite::Error {
    match error {
        ferripost_db::DbError::Sql(inner) => inner,
        _ => rusqlite::Error::InvalidQuery,
    }
}

/// A live `LiveAppServices` on a fresh file-backed database in `dir`, with a
/// `MemoryVault` and an ephemeral app-lock store. Returns the services, the
/// lock manager and the shared handle for seeding.
type TestServices = (Arc<LiveAppServices>, Arc<AppLockManager>, Arc<DbHandle>);

fn test_services(dir: &TempDir) -> Result<TestServices, AppError> {
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let key = load_or_create_db_key(
        vault.as_ref(),
        DB_KEY_LABEL,
        &dir.path().join("integration.db"),
    )?;
    let db = Arc::new(
        DbHandle::open(&dir.path().join("integration.db"), key)
            .map_err(|_| AppError::Unavailable)?,
    );
    let dirs = AppDataDirs::at(dir.path().to_path_buf());
    let lock = app_lock_manager(&dirs, vault.clone(), true)?;
    let services = Arc::new(LiveAppServices::new(
        db.clone(),
        event_bus(),
        vault,
        lock.clone(),
    )?);
    Ok((services, lock, db))
}

/// Seeds one account, an INBOX folder and two messages in one thread — the
/// same synthetic shape as the harness, through the shared handle.
fn seed_mail(db: &DbHandle) -> Result<(AccountId, FolderId, MessageId), AppError> {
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
    .map_err(|_| AppError::Unavailable)?;
    let (account, folder, first) = db
        .read(|conn| {
            let account =
                conn.query_row("SELECT id FROM accounts", [], |row| row.get::<_, i64>(0))?;
            let folder =
                conn.query_row("SELECT id FROM folders", [], |row| row.get::<_, i64>(0))?;
            let first =
                conn.query_row("SELECT id FROM messages ORDER BY id LIMIT 1", [], |row| {
                    row.get::<_, i64>(0)
                })?;
            Ok((account, folder, first))
        })
        .map_err(|_| AppError::Unavailable)?;
    Ok((
        AccountId::try_from(account)?,
        FolderId::try_from(folder)?,
        MessageId::try_from(first)?,
    ))
}

fn wait_for(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    predicate()
}

fn recording_stages(ran: Arc<Mutex<Vec<BackgroundStageId>>>) -> Vec<BackgroundStage> {
    BackgroundStageId::ALL
        .into_iter()
        .map(|id| {
            let ran = ran.clone();
            BackgroundStage::new(id, move |_cancel| {
                ran.lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(id);
            })
        })
        .collect()
}

fn recorded(ran: &Arc<Mutex<Vec<BackgroundStageId>>>) -> Vec<BackgroundStageId> {
    ran.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

// ---------------------------------------------------------------------------
// 1. Hybrid post-quantum TLS provider
// ---------------------------------------------------------------------------

#[test]
fn hybrid_tls_provider_installs_idempotently_with_pq_group_first() {
    ferripost_mail::loopback_tls::install_hybrid_tls_provider();
    // Idempotent: a second install is a no-op, not an error.
    ferripost_mail::loopback_tls::install_hybrid_tls_provider();
    let groups = ferripost_mail::loopback_tls::default_provider_kx_groups();
    assert!(!groups.is_empty(), "a default provider is installed");
    assert_eq!(
        groups[0].name(),
        rustls::NamedGroup::X25519MLKEM768,
        "the hybrid post-quantum group comes first"
    );
}

// ---------------------------------------------------------------------------
// 2. LiveAppServices against the real migrated database
// ---------------------------------------------------------------------------

#[test]
fn harness_db_applies_all_57_migrations_and_seeds() -> Result<(), AppError> {
    let mut db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
    let version: u32 = db
        .conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|_| AppError::Unavailable)?;
    assert_eq!(version, 57, "all 57 migrations applied");
    let account = db
        .seed_account("synthetic")
        .map_err(|_| AppError::Unavailable)?;
    let folder = db
        .seed_folder(account, "INBOX")
        .map_err(|_| AppError::Unavailable)?;
    let message = db
        .seed_message(folder, 1, "Wintergarten")
        .map_err(|_| AppError::Unavailable)?;
    let hit: i64 = db
        .conn
        .query_row(
            "SELECT rowid FROM messages_fts WHERE messages_fts MATCH 'garten'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| AppError::Unavailable)?;
    assert_eq!(hit, message.0.get(), "FTS finds the seeded message");
    Ok(())
}

#[test]
fn live_services_read_seeded_accounts_folders_messages_threads() -> Result<(), AppError> {
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let (services, _lock, db) = test_services(&dir)?;
    let (account, folder, message) = seed_mail(&db)?;

    // Accounts through the AppServices contract.
    let accounts = block_on(services.accounts().accounts())?;
    assert_eq!(accounts, vec![account]);

    // Folders and messages through the shared handle and the mail service.
    let folders = db
        .read(|conn| repos::list_folders(conn, account.0.get()).map_err(sq))
        .map_err(|_| AppError::Unavailable)?;
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].path, "INBOX");
    let messages = block_on(services.mail().messages(folder))?;
    assert_eq!(messages.len(), 2, "both seeded messages listed");
    assert!(messages.contains(&message));

    // Threads through the typed repo on the migrated schema.
    let threads = db
        .read(|conn| repos::list_threads(conn, &repos::ThreadListQuery::default()).map_err(sq))
        .map_err(|_| AppError::Unavailable)?;
    assert_eq!(threads.len(), 1, "both messages share one thread");
    assert_eq!(threads[0].message_count, 2);

    // The AI service summarizes from the real row (extractive, fully local).
    let summary = block_on(services.ai().summarize(message))?;
    assert!(!summary.is_empty(), "extractive summary of the seeded mail");

    // The hybrid search engine finds the seeded subject via FTS.
    let hits = services.search_engine().search_blocking(
        &ferripost_core::HybridSearchQuery {
            text: "Wintergarten".to_owned(),
            account: None,
            limit: NonZeroUsize::new(10).ok_or(AppError::InvalidInput)?,
        },
        None,
    )?;
    assert!(
        hits.iter().any(|hit| hit.message == message),
        "hybrid search finds the seeded message"
    );

    // Settings round-trip through the system service (allowlist-checked).
    block_on(services.system().set(SettingsValue::SidebarOpen(false)))?;
    assert_eq!(
        block_on(services.system().setting(SettingsKey::SidebarOpen))?,
        Some(SettingsValue::SidebarOpen(false))
    );
    Ok(())
}

#[test]
fn db_key_is_fail_closed_without_a_vault() {
    let vault = MemoryVault::default();
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("synthetic.db");
    let existing = dir.path().join("existing.db");
    std::fs::write(&existing, []).expect("empty db");
    assert!(matches!(
        load_or_create_db_key(&vault, DB_KEY_LABEL, &existing),
        Err(AppError::PolicyDenied)
    ));
    assert!(vault.get(DB_KEY_LABEL).expect("vault").is_none());
    // First run: a fresh random 32-byte key is generated and persisted.
    let key = load_or_create_db_key(&vault, DB_KEY_LABEL, &path).expect("first key");
    assert_eq!(key.len(), 32);
    // Second run: the same key comes back from the vault.
    let again = load_or_create_db_key(&vault, DB_KEY_LABEL, &path).expect("stored key");
    assert_eq!(&*key, &*again);
    // A malformed stored key fails closed instead of falling back.
    vault
        .put("bad", Zeroizing::new(vec![1, 2, 3]))
        .expect("put");
    assert!(load_or_create_db_key(&vault, "bad", &path).is_err());
}

// ---------------------------------------------------------------------------
// 3. AppLockGate unmounts the shell; notifications masked for mail AND calendar
// ---------------------------------------------------------------------------

fn enable_lock(lock: &AppLockManager) -> Result<(), AppError> {
    lock.configure(
        ferripost_security::LockChanges {
            enabled: Some(true),
            idle_minutes: Some(5),
            new_password: Some(Zeroizing::new("synthetic-password".to_owned())),
        },
        None,
    )?;
    lock.lock_now()
}

#[test]
fn notification_gate_masks_mail_and_calendar_while_locked() -> Result<(), AppError> {
    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let (_services, lock, _db) = test_services(&dir)?;

    // Unlocked: content passes through for both kinds.
    let mail = gate_notification(
        &lock,
        Language::En,
        false,
        NotificationKind::Mail,
        "Subject",
        "Body",
    );
    assert!(!mail.masked);
    assert_eq!(mail.title, "Subject");
    let calendar = gate_notification(
        &lock,
        Language::En,
        false,
        NotificationKind::Calendar,
        "Dentist",
        "Tomorrow 10:00",
    );
    assert!(!calendar.masked);
    assert_eq!(calendar.title, "Dentist");

    // Locked mail and calendar reminders both use the placeholder.
    enable_lock(&lock)?;
    assert!(lock.is_locked());
    let mail = gate_notification(
        &lock,
        Language::En,
        false,
        NotificationKind::Mail,
        "Subject",
        "Body",
    );
    assert!(mail.masked);
    assert_eq!(mail.title, "Ferripost");
    let calendar = gate_notification(
        &lock,
        Language::En,
        false,
        NotificationKind::Calendar,
        "Dentist",
        "Tomorrow 10:00",
    );
    assert!(calendar.masked, "calendar reminders are masked too");
    assert_eq!(calendar.title, "Ferripost");

    // The hide-content setting masks even while unlocked.
    lock.unlock_with_password(Zeroizing::new("synthetic-password".to_owned()))?;
    assert!(!lock.is_locked());
    let hidden = gate_notification(
        &lock,
        Language::En,
        true,
        NotificationKind::Mail,
        "Subject",
        "Body",
    );
    assert!(hidden.masked);
    Ok(())
}

#[gpui::test]
fn app_lock_gate_unmounts_shell_while_locked_and_remounts_after_unlock(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    enable_lock(&lock).expect("lock enabled");
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));

    let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, ferripost_core::Language::En);
    let factory_services = services.clone();
    let factory_scheduler = scheduler.clone();
    let (gate, cx) = cx.add_window_view(|_, cx| {
        AppLockGate::new(
            env,
            true,
            move |app: &mut gpui::App| {
                app.new(|cx| {
                    Shell::with_services(cx, factory_services.clone(), factory_scheduler.clone())
                })
            },
            cx,
        )
    });
    cx.run_until_parked();

    // Locked: the gate holds NO workspace entity — the shell is truly
    // unmounted, not just covered.
    gate.read_with(cx, |gate, _| {
        assert!(gate.is_locked());
        assert!(gate.child().is_none(), "shell unmounted while locked");
    });

    // Unlock through the gate's host result: the shell mounts cleanly.
    lock.unlock_with_password(Zeroizing::new("synthetic-password".to_owned()))
        .expect("unlock");
    gate.update(cx, |gate, cx| {
        gate.bind_manager(lock.clone(), cx);
        gate.unlock_result(Ok(()), cx);
    });
    cx.run_until_parked();
    let shell = gate.read_with(cx, |gate, _| gate.child().cloned());
    let Some(shell) = shell else {
        panic!("shell remounted after unlock");
    };
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Inbox);
        assert!(!shell.shows_onboarding(), "a seeded account exists");
    });
    assert!(
        cx.debug_bounds("shell-root").is_some(),
        "the shell renders after unlock"
    );

    // Idle lock must restart on user activity, then lock both manager and UI.
    cx.background_executor
        .advance_clock(Duration::from_secs(240));
    cx.simulate_keystrokes("j");
    cx.background_executor
        .advance_clock(Duration::from_secs(61));
    cx.run_until_parked();
    assert!(!lock.is_locked());
    cx.background_executor
        .advance_clock(Duration::from_secs(239));
    cx.run_until_parked();
    assert!(lock.is_locked());
    cx.run_until_parked();
    gate.read_with(cx, |gate, _| {
        assert!(gate.child().is_none(), "shell unmounted again");
    });

    // A failed unlock keeps the gate locked and shows the failure.
    gate.update(cx, |gate, cx| {
        gate.unlock_result(Err(UnlockFailure::WrongPassword), cx)
    });
    gate.read_with(cx, |gate, _| {
        assert!(gate.is_locked());
        assert!(gate.child().is_none());
        assert!(gate.lock_state().error.is_some());
    });
}

// ---------------------------------------------------------------------------
// 4. Full view navigation, overlays, escape cascade, themes
// ---------------------------------------------------------------------------

#[gpui::test]
fn shell_navigates_all_views_overlays_and_themes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    scheduler.arm();

    let (shell, cx) = cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services.clone(), scheduler.clone());
        window.focus(&shell.focus_handle());
        shell
    });
    cx.run_until_parked();

    // The first inbox paint released the deferred background stages.
    assert!(
        wait_for(Duration::from_secs(2), || scheduler.snapshot().started),
        "inbox_usable started the background group"
    );
    assert_eq!(
        scheduler.snapshot().trigger,
        Some(StartupTrigger::InboxUsable)
    );

    assert!(cx.debug_bounds("shell-root").is_some());
    assert!(cx.debug_bounds("top-bar").is_some());
    assert!(cx.debug_bounds("sidebar").is_some());
    assert!(cx.debug_bounds("list").is_some());
    assert!(cx.debug_bounds("center").is_some());
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Inbox);
        assert!(!shell.shows_onboarding());
        assert!(!shell.overlay_active(cx));
    });

    // Mouse focus is inside the sidebar. Its actions must reach the shell,
    // otherwise only the highlighted row changes and the old body stays put.
    for (selector, view, active) in [
        (
            "nav-calendar",
            ShellView::Calendar,
            crate::chrome::NavId::Calendar,
        ),
        ("nav-inbox", ShellView::Inbox, crate::chrome::NavId::Inbox),
        (
            "nav-settings",
            ShellView::Settings,
            crate::chrome::NavId::Settings,
        ),
    ] {
        let button = cx.debug_bounds(selector).expect("sidebar button");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.view(cx), view);
            assert_eq!(s.sidebar.read(cx).active, active);
        });
    }
    cx.dispatch_action(GoInbox);
    cx.run_until_parked();

    // Full view navigation.
    for (dispatch, expected) in [
        (0, ShellView::Waiting),
        (1, ShellView::Tasks),
        (2, ShellView::Calendar),
        (3, ShellView::Ferris),
        (4, ShellView::Compose),
    ] {
        match dispatch {
            0 => cx.dispatch_action(GoWaiting),
            1 => cx.dispatch_action(GoTasks),
            2 => cx.dispatch_action(GoCalendar),
            3 => cx.dispatch_action(GoFerris),
            _ => cx.dispatch_action(NewCompose),
        }
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.view(cx), expected);
        });
    }

    // Settings replaces sidebar + panes with the full-body view; all seven
    // pages render.
    cx.dispatch_action(OpenSettings);
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.view(cx), ShellView::Settings);
    });
    assert!(
        cx.debug_bounds("settings-view").is_some(),
        "the settings view replaces the panes"
    );
    let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
    for page in SettingsPageId::ALL {
        settings.update(cx, |settings, cx| {
            settings.page = page;
            cx.notify();
        });
        cx.run_until_parked();
        settings.read_with(cx, |settings, _| {
            assert_eq!(settings.page, page);
        });
    }
    assert_eq!(SettingsPageId::ALL.len(), 7, "all seven settings pages");

    // Back to the inbox, then the palette overlay drives overlay_active.
    cx.dispatch_action(GoInbox);
    cx.run_until_parked();
    cx.dispatch_action(OpenPalette);
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert!(shell.overlay_active(cx), "palette open => overlay_active");
    });
    assert!(cx.debug_bounds("palette-overlay").is_some());

    // The Esc cascade closes the palette first and clears overlay_active.
    cx.dispatch_action(EscapeCascade);
    cx.run_until_parked();
    shell.read_with(cx, |shell, cx| {
        assert!(!shell.overlay_active(cx), "escape closed the palette");
        assert_eq!(shell.view(cx), ShellView::Inbox);
    });

    // Theme and mode switching across the whole shell.
    let theme_of = |shell: &gpui::Entity<Shell>, cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |shell, cx| shell.state.read(cx).theme)
    };
    let mode_of = |shell: &gpui::Entity<Shell>, cx: &mut gpui::VisualTestContext| {
        shell.read_with(cx, |shell, cx| shell.state.read(cx).mode)
    };
    let initial_mode = mode_of(&shell, cx);
    // Ferripost -> Paper on the first cycle step…
    cx.dispatch_action(crate::shell::NextTheme);
    cx.run_until_parked();
    assert_eq!(theme_of(&shell, cx), Theme::Paper);
    // …and a full cycle returns to Ferripost.
    for _ in 0..4 {
        cx.dispatch_action(crate::shell::NextTheme);
        cx.run_until_parked();
    }
    assert_eq!(theme_of(&shell, cx), Theme::Ferripost);
    cx.dispatch_action(crate::shell::ToggleMode);
    cx.run_until_parked();
    assert_eq!(mode_of(&shell, cx), initial_mode.toggle());
    cx.dispatch_action(crate::shell::ToggleMode);
    cx.run_until_parked();
    assert_eq!(mode_of(&shell, cx), initial_mode);
}

#[gpui::test]
fn shell_shows_onboarding_without_accounts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services.clone(), scheduler.clone());
        window.focus(&shell.focus_handle());
        shell
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(shell.shows_onboarding(), "no account yet => onboarding");
    });
    assert!(cx.debug_bounds("onboarding").is_some());
    assert!(
        cx.debug_bounds("list").is_none(),
        "no panes during onboarding"
    );
    assert!(
        cx.debug_bounds("top-bar").is_none(),
        "the top bar is hidden while onboarding replaces the frame"
    );
}

#[test]
fn single_keys_suppresses_character_chords_only() {
    // The binding table drops exactly the three character chords.
    assert_eq!(key_bindings(true).len(), key_bindings(false).len() + 3);
    // The same predicate the help overlay uses (WCAG 2.1.4).
    assert!(crate::keyboard::key_allowed("/", true));
    assert!(!crate::keyboard::key_allowed("/", false));
    assert!(!crate::keyboard::key_allowed("?", false));
    assert!(crate::keyboard::key_allowed("cmd-k", false));
    assert!(crate::keyboard::key_allowed("escape", false));
}

// ---------------------------------------------------------------------------
// 5. StartupBackgroundScheduler
// ---------------------------------------------------------------------------

fn snapshot_started(scheduler: &Arc<StartupBackgroundScheduler>) -> SchedulerSnapshot {
    scheduler.snapshot()
}

#[test]
fn scheduler_defers_until_inbox_usable_then_runs_in_order() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let scheduler =
        StartupBackgroundScheduler::new(recording_stages(ran.clone()), Duration::from_secs(60));
    scheduler.arm();
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        recorded(&ran).is_empty(),
        "stages are deferred while no signal arrived"
    );
    assert!(!snapshot_started(&scheduler).started);

    scheduler.inbox_usable();
    assert!(
        wait_for(Duration::from_secs(2), || recorded(&ran).len() == 4),
        "all four stages ran after the inbox signal"
    );
    let snapshot = scheduler.snapshot();
    assert_eq!(snapshot.trigger, Some(StartupTrigger::InboxUsable));
    assert_eq!(recorded(&ran), BackgroundStageId::ALL);
    assert!(snapshot.pending.is_empty());

    // One shot: a second signal changes nothing.
    scheduler.inbox_usable();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(recorded(&ran).len(), 4);
}

#[test]
fn scheduler_fallback_is_bounded() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let scheduler =
        StartupBackgroundScheduler::new(recording_stages(ran.clone()), Duration::from_millis(30));
    scheduler.arm();
    assert!(
        wait_for(Duration::from_secs(2), || recorded(&ran).len() == 4),
        "the bounded fallback started the group without a signal"
    );
    assert_eq!(scheduler.snapshot().trigger, Some(StartupTrigger::Fallback));
}

#[test]
fn scheduler_dispose_cancels_cleanly() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let scheduler =
        StartupBackgroundScheduler::new(recording_stages(ran.clone()), Duration::from_millis(30));
    scheduler.arm();
    scheduler.dispose();
    assert!(scheduler.cancellation().is_cancelled());
    // Neither the fallback nor a late signal starts anything after dispose.
    scheduler.inbox_usable();
    std::thread::sleep(Duration::from_millis(80));
    assert!(recorded(&ran).is_empty(), "no stage starts after dispose");
    let snapshot = scheduler.snapshot();
    assert!(snapshot.disposed);
    assert!(snapshot.pending.is_empty(), "pending stages were dropped");
}

#[test]
fn scheduler_ensure_runs_one_stage_immediately() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let scheduler =
        StartupBackgroundScheduler::new(recording_stages(ran.clone()), Duration::from_secs(60));
    scheduler.arm();
    scheduler.ensure(BackgroundStageId::Network);
    assert_eq!(recorded(&ran), vec![BackgroundStageId::Network]);
    assert_eq!(
        scheduler.snapshot().trigger,
        Some(StartupTrigger::UserAction)
    );

    // The group still starts later — and never runs Network twice.
    scheduler.inbox_usable();
    assert!(wait_for(Duration::from_secs(2), || recorded(&ran).len() == 4));
    assert_eq!(recorded(&ran), BackgroundStageId::ALL);
}

#[test]
fn scheduler_buffers_a_signal_that_arrives_before_arm() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let scheduler =
        StartupBackgroundScheduler::new(recording_stages(ran.clone()), Duration::from_secs(60));
    scheduler.inbox_usable();
    assert!(recorded(&ran).is_empty(), "not armed yet: buffered");
    scheduler.arm();
    assert!(wait_for(Duration::from_secs(2), || recorded(&ran).len() == 4));
    assert_eq!(
        scheduler.snapshot().trigger,
        Some(StartupTrigger::InboxUsable)
    );
}

// ---------------------------------------------------------------------------
// 6. Durable SQLite security stores wired into AppRuntime (P1-7 / P1-8)
// ---------------------------------------------------------------------------

#[test]
fn app_runtime_persists_tofu_pins_pgp_and_smime_stores_across_restart() -> Result<(), AppError> {
    use std::time::{Duration, UNIX_EPOCH};

    use crate::app::runtime::AppRuntime;
    use ferripost_mail::loopback_tls::{PinDecision, PinStore};
    use ferripost_security::pgp::keystore::{PeerKeyEntry, PeerKeySource, PgpKeyStore};
    use ferripost_security::smime::certstore::{CertStore, PeerCertEntry};

    let dir = tempfile::tempdir().map_err(|_| AppError::Unavailable)?;
    let dirs = AppDataDirs::at(dir.path().to_path_buf());
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let account = AccountId::try_from(1)?;
    let fp_sha256 = ferripost_core::Sha256Fingerprint([0x42u8; 32]);
    let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

    {
        let runtime = AppRuntime::boot(dirs.clone(), Arc::clone(&vault), Vec::new(), true)?;
        let decision = runtime
            .services
            .pin_store()
            .compare_or_install(account, "127.0.0.1", 1143, fp_sha256)
            .expect("install pin");
        assert_eq!(decision, PinDecision::Installed);

        runtime.services.pgp_key_store().put_peer(PeerKeyEntry {
            address: "peer@example.invalid".into(),
            fingerprint: "ABCDEF1234567890".into(),
            armored_public:
                "-----BEGIN PGP PUBLIC KEY BLOCK-----\nstub\n-----END PGP PUBLIC KEY BLOCK-----"
                    .into(),
            source: PeerKeySource::Manual,
            prefer_encrypt_mutual: true,
            first_seen: t0,
            last_seen: t0,
            verified: false,
        });
        runtime.services.cert_store().put_peer(PeerCertEntry {
            address: "peer@example.invalid".into(),
            fingerprint: "001122334455".into(),
            cert_der: vec![0x30, 0x82, 0x01, 0x0a],
            not_after: t0 + Duration::from_secs(86_400),
            first_seen: t0,
            last_seen: t0,
        });
    }

    // Reopen fresh AppRuntime against the same directory + vault: all three
    // stores survive restart AND schema user_version stays 56!
    let reopened = AppRuntime::boot(dirs, vault, Vec::new(), true)?;
    assert_eq!(
        reopened
            .services
            .pin_store()
            .compare_or_install(account, "127.0.0.1", 1143, fp_sha256)
            .expect("match pin"),
        PinDecision::Match,
        "TOFU pin must persist across restart"
    );
    assert_eq!(
        reopened
            .services
            .pin_store()
            .compare_or_install(
                account,
                "127.0.0.1",
                1143,
                ferripost_core::Sha256Fingerprint([0x99u8; 32]),
            )
            .expect("mismatch pin"),
        PinDecision::Mismatch,
        "different SPKI fingerprint must be rejected after restart"
    );
    assert_eq!(reopened.services.pgp_key_store().list_peers().len(), 1);
    assert_eq!(reopened.services.cert_store().list_peers().len(), 1);
    let version: u32 = reopened
        .services
        .db()
        .read(|conn| conn.pragma_query_value(None, "user_version", |r| r.get(0)))
        .map_err(|_| AppError::Unavailable)?;
    assert_eq!(version, 57, "SQLCipher user_version stays 57");
    Ok(())
}

#[gpui::test]
fn live_shell_keyboard_and_data_in_both_themes(cx: &mut TestAppContext) {
    use crate::settings_ui::ColorMode;
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _, _) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    services.db().write(|tx| {
        tx.execute("INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,date) SELECT account_id,folder_id,3,'second','Older',100 FROM messages LIMIT 1",[])?;
        tx.execute("INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at) VALUES(42,'Test','https://dav.example.invalid/','/home/','test',0)",[])?;
        tx.execute("INSERT INTO calendars(id,account_id,url,display_name) VALUES(7,42,'https://dav.example.invalid/home/work/','Work')",[])?;
        tx.execute("INSERT INTO cal_objects(id,calendar_id,href,uid,ics) VALUES(9,7,'test.ics','test','')",[])?;
        let now=chrono::Local::now().timestamp_millis();
        tx.execute("INSERT INTO cal_instances(object_id,calendar_id,start_utc,end_utc,summary) VALUES(9,7,?1,?2,'Test')",[now,now+60000])?;
        Ok(())
    }).expect("seed calendar");
    cx.update(|cx| cx.bind_keys(key_bindings(true)));
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(
            cx,
            services.clone(),
            StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60)),
        );
        window.focus(&shell.focus_handle());
        shell
    });
    cx.run_until_parked();
    let settings = shell.read_with(cx, |s, cx| {
        assert_eq!(s.inbox_list.read(cx).rows.len(), 2);
        assert_eq!(s.email_sheet.read(cx).message_count(), 2);
        assert_eq!(s.calendar_sheet.read(cx).events.len(), 1);
        s.settings.clone()
    });
    for (theme, color_mode, mode) in [
        (Theme::Ferripost, ColorMode::Dark, Mode::Dark),
        (Theme::Paper, ColorMode::Light, Mode::Light),
    ] {
        settings.update(cx, |s, cx| {
            s.state.theme = theme;
            s.state.color_mode = color_mode;
            s.state.single_keys = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("j /");
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.state.read(cx).theme, theme);
            assert_eq!(s.state.read(cx).mode, mode);
            assert_eq!(s.email_sheet.read(cx).message_count(), 2);
            assert!(!s.overlay_active(cx));
        });
        cx.simulate_keystrokes("cmd-k");
        cx.run_until_parked();
        assert!(cx.debug_bounds("palette-overlay").is_some());
        cx.simulate_keystrokes("escape");
        settings.update(cx, |s, cx| {
            s.state.single_keys = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("j");
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.email_sheet.read(cx).message_count(), 1)
        });
        cx.simulate_keystrokes("k");
        cx.run_until_parked();
        cx.dispatch_action(NewCompose);
        cx.run_until_parked();
        let compose = shell.read_with(cx, |s, _| s.compose_sheet.clone());
        compose.update(cx, |sheet, cx| {
            sheet.set_subject("Unsent", cx);
            sheet
                .recipient_input(crate::composer::RecipientField::To)
                .update(cx, |field, cx| {
                    field.add_chip("recipient@example.invalid", cx)
                });
            sheet.send(cx);
        });
        cx.run_until_parked();
        compose.update(cx, |sheet, cx| {
            // Wave 5C: send enqueues a real outbox row (the seeded account
            // exists), so no blocker and the undo countdown starts.
            assert_eq!(sheet.last_send_blocked(), None);
            assert!(sheet.send_queue().pending().is_some());
            sheet.discard(cx);
            assert!(sheet.subject().is_empty());
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| assert_eq!(s.view(cx), ShellView::Inbox));
        cx.dispatch_action(GoFerris);
        cx.run_until_parked();
        cx.simulate_keystrokes("a space b backspace c");
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.ferris_view.read(cx).query(), "a c")
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert!(s.ferris_view.read(cx).query().is_empty())
        });
        cx.dispatch_action(GoCalendar);
        cx.run_until_parked();
        for (key, selector) in [
            ("m", "month-grid"),
            ("d", "time-grid"),
            ("w", "time-grid"),
            ("n", "editor-slot"),
        ] {
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(
                cx.debug_bounds(selector).is_some(),
                "{selector} after {key}"
            );
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert!(s.calendar_state.editor_state.is_none()));
        cx.dispatch_action(GoInbox);
        cx.run_until_parked();
    }
}

#[test]
fn replacing_profile_file_cannot_replace_vault_lock() {
    use ferripost_security::{FileLockStateStore, LockState, LockStateStore};
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = AppDataDirs::at(dir.path().into());
    let vault = Arc::new(MemoryVault::default());
    let lock = app_lock_manager(&dirs, vault.clone(), false).expect("manager");
    enable_lock(&lock).expect("enroll");
    FileLockStateStore::new(dirs.lock_state().into())
        .save(&LockState::default())
        .expect("replace");
    let restarted = app_lock_manager(&dirs, vault.clone(), false).expect("restart");
    assert!(restarted.is_locked());
    assert!(!restarted.enrollment_lost());
    vault
        .remove(super::runtime::LOCK_STATE_LABEL)
        .expect("delete");
    let missing = app_lock_manager(&dirs, vault, false).expect("restart");
    assert!(missing.is_locked());
    assert!(missing.enrollment_lost());
}

// ---------------------------------------------------------------------------
// 7. Shell chrome: per-view rail state, pinning, persistence, toast host
// ---------------------------------------------------------------------------

/// The persisted `ui.railByView` JSON from the settings table.
fn stored_rail_by_view(db: &DbHandle) -> Option<String> {
    db.read(|conn| repos::get_setting(conn, "ui.railByView").map_err(sq))
        .ok()
        .flatten()
}

#[gpui::test]
fn calendar_rail_strip_expands_pins_and_persists_per_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services.clone(), scheduler.clone());
        window.focus(&shell.focus_handle());
        shell
    });
    cx.run_until_parked();

    // Inbox: the rail is open by default.
    assert!(cx.debug_bounds("ferris-rail").is_some(), "inbox rail open");

    // Calendar: the rail starts CLOSED (per-view default) — the strip shows.
    // (Note: this GPUI version's debug_bounds map keeps entries from earlier
    // frames, so absence is proven through state + click hit-testing, not
    // through is_none() on a previously painted selector.)
    cx.dispatch_action(GoCalendar);
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.view(cx), ShellView::Calendar);
        assert!(
            !s.state.read(cx).rail_open(),
            "calendar rail closed by default"
        );
    });
    // The strip is painted in the calendar frame (it never was in the inbox
    // frame) and clicking it expands + pins the rail — the click only lands
    // if the strip is really in the current frame's hitboxes.
    let strip = cx.debug_bounds("pane-strip-rail").expect("rail strip");
    cx.simulate_click(strip.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let state = s.state.read(cx);
        assert!(state.rail_open(), "strip click expanded the rail");
        assert!(
            state.pinned_panes.contains(&crate::chrome::PaneId::Rail),
            "an explicitly expanded rail is pinned"
        );
    });
    assert!(
        cx.debug_bounds("ferris-rail").is_some(),
        "rail repainted after the expand"
    );
    // The choice persisted as ui.railByView.
    let stored = stored_rail_by_view(&db).expect("railByView persisted");
    assert!(
        stored.contains("\"calendar\":true"),
        "calendar rail open persisted: {stored}"
    );

    // A narrow window auto-collapses the list but never the pinned rail: the
    // collapse button must still be clickable in the current frame (a stale
    // bounds entry would miss and the state would not change).
    cx.simulate_resize(gpui::size(gpui::px(960.), gpui::px(800.)));
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(s.state.read(cx).rail_open(), "pinned rail stays open");
    });
    let collapse = cx
        .debug_bounds("pane-collapse-rail")
        .expect("collapse button");
    cx.simulate_click(collapse.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let state = s.state.read(cx);
        assert!(
            !state.rail_open(),
            "the collapse button closed the still-expanded pinned rail"
        );
        assert!(!state.pinned_panes.contains(&crate::chrome::PaneId::Rail));
    });
    let stored = stored_rail_by_view(&db).expect("railByView persisted");
    assert!(
        stored.contains("\"calendar\":false"),
        "calendar rail closed persisted: {stored}"
    );

    // The choice is per view: the inbox rail is still open.
    cx.dispatch_action(GoInbox);
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        assert!(
            s.state.read(cx).rail_open(),
            "the inbox rail is unaffected by the calendar choice"
        );
    });
}

#[gpui::test]
fn undo_send_countdown_lives_in_the_toast_host(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    seed_mail(services.db()).expect("seed");
    let scheduler = StartupBackgroundScheduler::new(Vec::new(), Duration::from_secs(60));
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let shell = Shell::with_services(cx, services.clone(), scheduler.clone());
        window.focus(&shell.focus_handle());
        shell
    });
    cx.run_until_parked();
    // Isolate the countdown flow from unrelated setup toasts (a failing
    // background read pushes a "sync failed" info toast at startup).
    shell.update(cx, |s, _| {
        s.toasts.current = None;
        s.toasts.queue.clear();
    });

    // Queue a real send through the composer (the seeded account exists).
    cx.dispatch_action(NewCompose);
    cx.run_until_parked();
    let compose = shell.read_with(cx, |s, _| s.compose_sheet.clone());
    compose.update(cx, |sheet, cx| {
        sheet.set_subject("Countdown", cx);
        sheet
            .recipient_input(crate::composer::RecipientField::To)
            .update(cx, |field, cx| {
                field.add_chip("recipient@example.invalid", cx)
            });
        sheet.send(cx);
    });
    cx.run_until_parked();
    compose.read_with(cx, |sheet, _| {
        assert!(
            sheet.send_queue().pending().is_some(),
            "the send is inside its undo window"
        );
    });

    // The ticker reconciles the pending send into a countdown toast.
    shell.update(cx, |s, cx| s.tick_toasts(cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("toast-host").is_some(),
        "the countdown renders in the bottom-center toast host"
    );
    assert!(cx.debug_bounds("toast-bar").is_some());
    assert!(cx.debug_bounds("toast-primary").is_some(), "Undo button");
    assert!(
        cx.debug_bounds("toast-secondary").is_some(),
        "Send now button"
    );
    assert!(
        cx.debug_bounds("undo-send").is_none(),
        "the old standalone undo pill is gone"
    );

    // "Send now" finishes the undo window early and dismisses the toast.
    let send_now = cx.debug_bounds("toast-secondary").expect("send now");
    cx.simulate_click(send_now.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    compose.read_with(cx, |sheet, _| {
        assert!(
            sheet.send_queue().pending().is_none(),
            "send now finished the undo window"
        );
    });
    shell.update(cx, |s, cx| s.tick_toasts(cx));
    cx.run_until_parked();
    shell.read_with(cx, |s, _| {
        assert!(
            s.toasts.current.is_none(),
            "the toast queue is empty after send now (debug_bounds keeps stale entries)"
        );
    });
}
