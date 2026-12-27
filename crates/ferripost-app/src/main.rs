#![forbid(unsafe_code)]
//! Ferripost — the native macOS mail client (GPUI composition root).
//!
//! Boot order is security-relevant: the hybrid post-quantum TLS provider
//! (`X25519MLKEM768`) is installed FIRST, before any network or service
//! initialization, then the composition root boots (data dirs, vault key,
//! migrated SQLCipher database, app lock, live services, startup scheduler)
//! and only then does the first window open — wrapped in
//! `views::AppLockGate`, which truly unmounts the shell while locked.
//!
//! The `SystemLockMonitor` and the
//! shared Tokio runtime live in a [`ProcessLifetime`] GPUI global for the
//! ENTIRE process lifetime (not dropped when `Application::run`'s `FnOnce`
//! returns); a `SensitiveResourceGuard` registered at boot publishes
//! `AppEvent::LockChanged`, and a GPUI listener reacts by unmounting the
//! `Shell` inside the gate; Touch ID unlock runs on the background executor
//! so the main thread never blocks on the OS prompt.

pub mod app;
pub mod calendar_ui;
pub mod chrome;
pub mod composer;
mod corners;
pub mod ferris_sprite;
pub mod icons;
pub mod keyboard;
pub mod lists;
mod native_cover;
mod one_line;
pub mod overlays;
pub mod reader;
pub mod select;
pub mod settings_ui;
mod shell;
mod start_failure;
pub mod text_edit;
mod theme;
mod type_scale;
mod ui_kit;
pub mod views;

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use ferripost_core::{AppError, AppEvent, Language, ORG_CONFIG, Pool, record_pool};
use ferripost_security::AppLockManager;
use gpui::{
    App, AppContext, Application, Bounds, Global, TitlebarOptions, WindowBounds, WindowOptions,
    actions, point, px, size,
};

use app::menus::{LockNow, MinimizeWindow, ToggleFullScreen, ZoomWindow};
use app::runtime::{AppDataDirs, AppRuntime, disk_vault};
use app::services::LiveAppServices;
use composer::ComposerEnv;
use shell::{MIN_WIDTH, Shell};
use theme::{Mode, Theme};
use views::{AppLockEvent, AppLockGate, UnlockFailure};

actions!(ferripost, [Quit]);

/// Process-lifetime ownership of the system lock monitor and the shared
/// Tokio runtime. Stored as a GPUI global inside
/// `Application::run` so both live until the process exits — the old code
/// bound the monitor to a closure-local that was dropped the moment the
/// `FnOnce` returned, so sleep/screen-lock never reached the app.
struct ProcessLifetime {
    _lock_monitor: Option<ferripost_macos::lock_monitor::SystemLockMonitor>,
    _tokio: Option<Arc<tokio::runtime::Runtime>>,
}

impl Global for ProcessLifetime {}

/// Remembers crashes for "Report a problem". Nothing is sent.
fn record_panics(services: &Arc<app::services::LiveAppServices>) {
    let services = Arc::clone(services);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let place = panic.location().map(ToString::to_string);
        // The frames of the libraries say little and would fill the report.
        let stack: Vec<String> = std::backtrace::Backtrace::force_capture()
            .to_string()
            .lines()
            .filter(|line| line.contains("ferripost") && !line.contains("record_panics"))
            .map(str::to_owned)
            .collect();
        services.record_error(ferripost_core::ErrorRecordInput {
            source: ferripost_core::ErrorSource::Process,
            r#where: place.as_deref().unwrap_or("panic"),
            name: "Panic",
            message: panic.payload_as_str().unwrap_or_default(),
            stack: Some(&stack.join("\n")),
            component_stack: None,
        });
        before(panic);
    }));
}

fn main() {
    // This process may only be here to read one attached file.
    app::file_reader::serve_if_asked();
    app::performance::process_start();
    // Post-quantum hybrid TLS process-wide, before ANY network/service init.
    ferripost_mail::loopback_tls::install_hybrid_tls_provider();

    let dev = cfg!(debug_assertions);
    let runtime = match boot(dev) {
        Ok(runtime) => runtime,
        Err(error) => {
            // Fail closed: no vault key, no mailbox. There is no plaintext
            // database fallback.
            eprintln!("Ferripost could not start: {error}");
            start_failure::show(error);
            std::process::exit(1);
        }
    };
    let crashed = runtime.services.begin_run(runtime.dirs.root());
    runtime.services.crashed.store(crashed, Ordering::Relaxed);
    record_panics(&runtime.services);
    runtime.scheduler.arm();
    let profile = runtime.dirs.root().to_path_buf();
    let measurements = runtime.dirs.diagnostics();
    let measuring = app::measures_performance(&runtime.services);
    let services = runtime.services.clone();
    let scheduler = runtime.scheduler.clone();
    let tokio_runtime = runtime.tokio.clone();

    Application::new()
        .with_assets(chrome::turned_text::TurnedText)
        .run(move |cx: &mut App| {
            // Own the lock monitor AND the Tokio runtime for the
            // entire process lifetime via a GPUI global. The monitor locks the
            // manager the moment the OS reports sleep or a screen lock; the
            // SensitiveResourceGuard registered at boot publishes
            // AppEvent::LockChanged, and the window listener below unmounts the
            // Shell. Fails closed off macOS.
            let lock = services.lock_manager().clone();
            let lock_monitor =
                ferripost_macos::lock_monitor::SystemLockMonitor::start(Arc::new(move || {
                    let _ = lock.lock_now();
                }))
                .map_err(|error| eprintln!("system lock monitor unavailable: {error}"))
                .ok();
            cx.set_global(ProcessLifetime {
                _lock_monitor: lock_monitor,
                _tokio: tokio_runtime.clone(),
            });
            app::performance::start(measurements, measuring, cx);
            type_scale::load_fonts(cx);
            cx.set_menus(app::menus::app_menus());
            cx.bind_keys(app::menus::key_bindings());
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_action(|_: &MinimizeWindow, cx| {
                for window in cx.windows() {
                    let _ = window.update(cx, |_, window, _| window.minimize_window());
                }
            });
            cx.on_action(|_: &ZoomWindow, cx| {
                for window in cx.windows() {
                    let _ = window.update(cx, |_, window, _| window.zoom_window());
                }
            });
            cx.on_action(|_: &ToggleFullScreen, cx| {
                for window in cx.windows() {
                    let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
                }
            });
            let quit_scheduler = scheduler.clone();
            cx.on_app_quit(move |_| {
                LiveAppServices::end_run(&profile);
                let scheduler = quit_scheduler.clone();
                async move { scheduler.dispose() }
            })
            .detach();
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(MIN_WIDTH), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(19.))),
                }),
                ..Default::default()
            };
            let opening = Instant::now();
            let window_services = services.clone();
            let window_scheduler = scheduler.clone();
            if let Err(error) = cx.open_window(options, move |window, cx| {
                window.on_next_frame(move |_, _| record_pool(Pool::Window, opening.elapsed()));
                // The lock screen must match the user's configured theme &
                // language while locked (port of the LockScreen
                // `settings:getMany` effect): read ui.colorTheme / ui.colorMode /
                // ui.language before the first view is built.
                let (theme, mode, language) =
                    boot_appearance(&window_services, window.appearance());
                let env = ComposerEnv::new(theme, mode, language);
                let locked = window_services.lock_manager().is_locked();
                let gate = cx.new(|cx| {
                    let factory_services = window_services.clone();
                    let factory_scheduler = window_scheduler.clone();
                    // Without a lock the inbox belongs to the start of the
                    // app. After each unlocking it is loaded again.
                    let launch = Cell::new((!locked).then(app::performance::process_start));
                    let mut gate = AppLockGate::new(
                        env,
                        locked,
                        move |app: &mut App| {
                            let launched = launch
                                .take()
                                .unwrap_or_else(app::performance::begin_warm_launch);
                            app.new(|cx| {
                                let shell = Shell::with_services(
                                    cx,
                                    factory_services.clone(),
                                    factory_scheduler.clone(),
                                );
                                shell.paint_watch.launched(launched);
                                shell
                            })
                        },
                        cx,
                    );
                    let manager = window_services.lock_manager();
                    gate.bind_manager(manager.clone(), cx);
                    if locked
                        && (manager.enrollment_lost() || manager.lockout_remaining_ms().is_some())
                    {
                        gate.unlock_result(
                            Err(UnlockFailure::from_password_result(
                                &AppError::PolicyDenied,
                                manager.lockout_remaining_ms(),
                                manager.enrollment_lost(),
                            )),
                            cx,
                        );
                    }
                    gate
                });
                // Drive the real AppLockManager from the gate's unlock events.
                // Touch ID runs on the background executor — the OS prompt
                // can wait up to 60 s and must NEVER block the GPUI main thread
                // (or lock_now/configure from other threads).
                // Subscribed BEFORE the lock-event reconcile below, so a
                // boot-time lock transition cannot emit into the void.
                let lock = window_services.lock_manager().clone();
                cx.subscribe(&gate, move |gate, event, cx| {
                    match event {
                        AppLockEvent::UnlockPassword { password } => {
                            let result = lock.unlock_with_password(password.clone());
                            let failure = unlock_failure(&lock, result, event);
                            gate.update(cx, |gate, cx| gate.unlock_result(failure, cx));
                        }
                        AppLockEvent::UnlockTouchId => {
                            let lock = lock.clone();
                            let gate = gate.clone();
                            cx.spawn(async move |cx| {
                                // Run the blocking OS prompt on the background
                                // executor, then deliver the result to the gate
                                // on the main thread.
                                let prompt = lock.clone();
                                let result = cx
                                    .background_executor()
                                    .spawn(async move { prompt.unlock_with_biometrics() })
                                    .await;
                                let _ = gate.update(cx, |gate, cx| {
                                    let failure = match result {
                                        Ok(()) if lock.is_locked() => Err(UnlockFailure::Failed),
                                        Ok(()) => Ok(()),
                                        Err(err) => Err(UnlockFailure::from_biometric_result(&err)),
                                    };
                                    gate.unlock_result(failure, cx);
                                });
                            })
                            .detach();
                        }
                    }
                })
                .detach();
                // Reconcile with the manager AFTER subscribing (a boot-time lock
                // transition must not emit into the void), then ask Touch ID
                // right away where it exists — exactly once per lock cycle.
                connect_lock_events(&gate, &window_services, cx);
                gate.update(cx, |gate, cx| gate.auto_touch_id(cx));
                // The macOS menu's Lock Screen item locks through the manager and
                // unmounts the shell via the gate.
                let lock_now = window_services.lock_manager().clone();
                let lock_gate = gate.clone();
                cx.on_action(move |_: &LockNow, cx| {
                    if lock_now.is_enabled() && lock_now.lock_now().is_ok() {
                        lock_gate.update(cx, |gate, cx| gate.set_locked(true, cx));
                    }
                });
                // Focus the workspace while unlocked; the lock screen keeps the
                // gate's own focus handle.
                match gate.read(cx).child() {
                    Some(child) => window.focus(&child.read(cx).focus_handle()),
                    None => window.focus(&gate.read(cx).password_focus_handle()),
                }
                gate
            }) {
                eprintln!("Could not open Ferripost window: {error}");
                cx.quit();
                return;
            }
            cx.activate(true);
        });
}

/// Subscribe synchronously, then reconcile with the manager. Neither a missed
/// startup event, broadcast lag nor a stale unlock can expose a locked shell.
fn connect_lock_events(
    gate: &gpui::Entity<AppLockGate<Shell>>,
    services: &app::services::LiveAppServices,
    cx: &mut App,
) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = services.events().subscribe();
    let manager = services.lock_manager().clone();
    gate.update(cx, |gate, cx| gate.set_locked(manager.is_locked(), cx));
    let gate = gate.downgrade();
    cx.spawn(async move |cx| {
        loop {
            match events.recv().await {
                Ok(AppEvent::LockChanged(_)) | Err(RecvError::Lagged(_)) => {
                    if gate
                        .update(cx, |gate, cx| gate.set_locked(manager.is_locked(), cx))
                        .is_err()
                    {
                        return;
                    }
                }
                Ok(_) => {}
                Err(RecvError::Closed) => return,
            }
        }
    })
    .detach();
}

/// The persisted appearance of the lock screen: the stored `ui.colorTheme` /
/// `ui.colorMode` / `ui.language` win over the system appearance and the org
/// default, so the gate matches the user's configuration while locked.
fn boot_appearance(
    services: &app::services::LiveAppServices,
    appearance: gpui::WindowAppearance,
) -> (Theme, Mode, Language) {
    let system_mode = match appearance {
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => Mode::Dark,
        _ => Mode::Light,
    };
    let read = |key: &str| {
        services
            .db()
            .read(|conn| ferripost_db::repos::get_setting(conn, key))
            .ok()
            .flatten()
    };
    let theme = match read("ui.colorTheme").as_deref() {
        Some("paper") => Theme::Paper,
        Some("nord") => Theme::Nord,
        Some("catppuccin") => Theme::Catppuccin,
        Some("contrast") => Theme::Contrast,
        _ => Theme::Ferripost,
    };
    let mode = match read("ui.colorMode").as_deref() {
        Some("light") => Mode::Light,
        Some("dark") => Mode::Dark,
        _ => system_mode,
    };
    let language = match read("ui.language").as_deref() {
        Some("de") => Language::De,
        Some("en") => Language::En,
        _ => match ORG_CONFIG.defaults.as_ref().and_then(|d| d.language) {
            Some(ferripost_core::LanguageDefault::De) => Language::De,
            _ => Language::En,
        },
    };
    (theme, mode, language)
}

/// Boots the composition root for one profile (dev vs release data dirs):
/// the live runtime with the real Tokio background stages.
fn boot(dev: bool) -> Result<AppRuntime, AppError> {
    let dirs = AppDataDirs::for_profile(dev)?;
    app::performance::begin_launch(&dirs.diagnostics());
    let vault = disk_vault(dev)?;
    AppRuntime::boot_live(dirs, vault, false)
}

/// Maps the manager's unlock result onto the gate's lock-screen failure.
fn unlock_failure(
    lock: &AppLockManager,
    result: Result<(), AppError>,
    event: &AppLockEvent,
) -> Result<(), UnlockFailure> {
    result.map_err(|err| match event {
        AppLockEvent::UnlockPassword { .. } => UnlockFailure::from_password_result(
            &err,
            lock.lockout_remaining_ms(),
            lock.enrollment_lost(),
        ),
        AppLockEvent::UnlockTouchId => UnlockFailure::from_biometric_result(&err),
    })
}
