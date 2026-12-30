//! The one window of the app.
//!
//! Closing it does not quit Ferripost on a Mac: mail keeps arriving, reminders
//! come and planned mails go out. What the window showed lives on in the
//! [`AppLockGate`], so the next window continues where the last one ended. The
//! lock keeps working in between.

use std::time::Instant;

use ferripost_core::{Pool, record_pool};
use gpui::{
    Action, App, Bounds, DisplayId, Entity, Global, Pixels, TitlebarOptions, WindowBounds,
    WindowOptions, point, px, size,
};

use super::menus::{
    CloseWindow, MinimizeWindow, OpenAddAccount, OpenReportProblem, ToggleFullScreen, ZoomWindow,
};
use crate::keyboard::{
    GoCalendar, GoFerris, GoInbox, GoTasks, GoWaiting, NewCompose, OpenHelp, OpenPalette,
    OpenSettings,
};
use crate::shell::{MIN_WIDTH, Shell};
use crate::views::AppLockGate;

struct MainWindow {
    gate: Entity<AppLockGate<Shell>>,
    /// Where the user left the window.
    place: Option<(DisplayId, Bounds<Pixels>)>,
}

impl Global for MainWindow {}

/// Opens the first window. From now on [`show`] brings it back.
pub fn start(gate: Entity<AppLockGate<Shell>>, cx: &mut App) -> gpui::Result<()> {
    cx.set_global(MainWindow { gate, place: None });
    cx.on_window_closed(|cx| {
        if !cx.windows().is_empty() {
            return;
        }
        // Only macOS has a Dock that brings the window back.
        if cfg!(any(target_os = "macos", test)) {
            leave(cx);
        } else {
            cx.quit();
        }
    })
    .detach();
    connect_window_menu(cx);
    connect_menu_without_window(cx);
    open(cx)
}

/// What the window shows or will show, unless the app is locked.
pub fn shell(cx: &App) -> Option<Entity<Shell>> {
    let main = cx.try_global::<MainWindow>()?;
    main.gate.read(cx).child().cloned()
}

/// After a click on the icon in the Dock.
pub fn reopen(cx: &mut App) {
    // GPUI calls this outside of an update. What is deferred there would wait
    // until something else happens in the app.
    cx.spawn(async |cx| cx.update(show)).detach();
}

/// Brings the window to the front, and opens it again if it was closed.
pub fn show(cx: &mut App) {
    // The caller may be a part of what the new window draws at once.
    cx.defer(|cx| {
        if let Some(window) = cx.windows().first() {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        } else if cx.has_global::<MainWindow>()
            && let Err(error) = open(cx)
        {
            eprintln!("Could not open Ferripost window: {error}");
        }
        cx.activate(true);
    });
}

fn open(cx: &mut App) -> gpui::Result<()> {
    let main = cx.global::<MainWindow>();
    let gate = main.gate.clone();
    // The display may be unplugged by now.
    let place = main.place.filter(|(id, _)| cx.find_display(*id).is_some());
    let bounds = place.map_or_else(
        || Bounds::centered(None, size(px(1440.), px(900.)), cx),
        |(_, bounds)| bounds,
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: place.map(|(id, _)| id),
        window_min_size: Some(size(px(MIN_WIDTH), px(480.))),
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(16.), px(19.))),
        }),
        ..Default::default()
    };
    let opening = Instant::now();
    cx.open_window(options, move |window, cx| {
        window.on_next_frame(move |_, _| record_pool(Pool::Window, opening.elapsed()));
        gate.update(cx, |gate, cx| {
            cx.observe_window_bounds(window, |_, window, cx| {
                let bounds = window.window_bounds().get_bounds();
                let display = window.display(cx).map(|display| display.id());
                cx.global_mut::<MainWindow>().place = display.map(|id| (id, bounds));
            })
            .detach();
            // A lock that came without a window asks for the finger now.
            gate.auto_touch_id(cx);
        });
        // The lock screen has an own field for the keyboard.
        let focus = gate.read(cx).child().map_or_else(
            || gate.read(cx).password_focus_handle(),
            |shell| shell.read(cx).focus_handle(),
        );
        window.focus(&focus);
        gate
    })?;
    Ok(())
}

/// The window is gone and the app stays.
fn leave(cx: &mut App) {
    let gate = cx.global::<MainWindow>().gate.clone();
    if let Some(shell) = gate.read(cx).child().cloned() {
        shell.update(cx, |shell, cx| shell.window_closed(cx));
    }
}

fn connect_window_menu(cx: &mut App) {
    cx.on_action(|_: &CloseWindow, cx| each_window(cx, gpui::Window::remove_window));
    cx.on_action(|_: &MinimizeWindow, cx| each_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &ZoomWindow, cx| each_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| {
        each_window(cx, |window| window.toggle_fullscreen());
    });
}

/// Runs `change` once the window that sent the action is free again.
fn each_window(cx: &mut App, change: fn(&mut gpui::Window)) {
    cx.defer(move |cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, _| change(window));
        }
    });
}

/// The menu bar stays when the window is closed. What leads to a place in the
/// app opens it again.
fn connect_menu_without_window(cx: &mut App) {
    fn open_for<A: Action>(cx: &mut App) {
        cx.on_action(|action: &A, cx| {
            // With a window this only comes here while the app is locked.
            if !cx.windows().is_empty() {
                return;
            }
            show(cx);
            let action = action.boxed_clone();
            cx.defer(move |cx| {
                if let Some(window) = cx.windows().first() {
                    let _ = window.update(cx, |_, window, cx| window.dispatch_action(action, cx));
                }
            });
        });
    }
    open_for::<NewCompose>(cx);
    open_for::<OpenSettings>(cx);
    open_for::<OpenAddAccount>(cx);
    open_for::<OpenPalette>(cx);
    open_for::<OpenHelp>(cx);
    open_for::<OpenReportProblem>(cx);
    open_for::<GoInbox>(cx);
    open_for::<GoWaiting>(cx);
    open_for::<GoTasks>(cx);
    open_for::<GoCalendar>(cx);
    open_for::<GoFerris>(cx);
}
