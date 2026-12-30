//! App Lock settings rows for Settings › Privacy
//!
//! - Switch toggle with Touch ID awareness (`AppLockToggle` vs `AppLockTogglePassword`)
//! - Repeat-password validation (`>= 6` chars, mismatch inline error)
//! - `appLockAfter` segmented/selector UX (`0, 1, 5, 15, 60` min) + Change password

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{App, Context, Div, IntoElement, Window, div, prelude::*, rgb};
use zeroize::Zeroizing;

use super::page::{SettingRow, setting};
use super::rows::{link_button, segment, segmented_track, switch_track};
use super::text_field::Edit;
use super::{ConfigureLock, SettingsView};
use crate::theme::Palette;

const APP_LOCK_MINUTES: [u32; 5] = [0, 1, 5, 15, 60];
const MIN_LOCK_PASSWORD_LEN: usize = 6;

/// The switch with the password form, and what follows once the lock is on.
pub fn render_app_lock_rows(
    view: &SettingsView,
    p: &'static Palette,
    window: &Window,
    cx: &mut Context<SettingsView>,
) -> Vec<SettingRow> {
    let s = &view.state;
    let lang = s.language;
    let label = if s.app_lock_biometrics {
        StringKey::AppLockToggle
    } else {
        StringKey::AppLockTogglePassword
    };
    let on = s.app_lock;
    let switch = switch_track(p, on, false)
        .id("app-lock-switch")
        .cursor_pointer()
        .debug_selector(|| "app-lock-switch".into())
        .on_click(cx.listener(move |v, _, window, cx| {
            if on {
                configure(v, false, cx);
                v.state.app_lock_form_open = false;
            } else if v.state.app_lock_biometrics && v.state.app_lock_has_password {
                configure(v, true, cx);
            } else {
                show_password_form(v, true, window, cx);
            }
            cx.notify();
        }));
    let mut rows = vec![
        setting(s, "appLock", t(lang, label))
            .desc(t(lang, StringKey::AppLockNote))
            .control(switch)
            .when(s.app_lock_form_open, |row| {
                row.below(password_form(view, p, window, cx))
            }),
    ];
    if on {
        rows.push(timeout_row(view, p, cx));
    }
    rows
}

/// Turns the lock on or off, or changes its time, with the password it has.
fn configure(view: &SettingsView, enabled: bool, cx: &mut Context<SettingsView>) {
    cx.emit(ConfigureLock {
        enabled,
        password: None,
        current_password: None,
        minutes: view.state.app_lock_minutes,
    });
}

/// Opens an empty form, or closes it and forgets what was typed.
fn show_password_form(view: &mut SettingsView, open: bool, window: &mut Window, cx: &mut App) {
    close_password_form(view);
    if open {
        view.state.app_lock_form_open = true;
        window.focus(&view.lock_focus[0], cx);
    }
}

fn close_password_form(view: &mut SettingsView) {
    view.state.app_lock_form_open = false;
    view.state.app_lock_error = None;
    view.clear_sensitive_fields();
}

fn password_form(
    view: &SettingsView,
    p: &'static Palette,
    window: &Window,
    cx: &mut Context<SettingsView>,
) -> Div {
    let s = &view.state;
    let lang = s.language;
    let needs_current = s.app_lock && !s.app_lock_biometrics && s.app_lock_has_password;
    let why = if s.app_lock_biometrics {
        StringKey::AppLockPasswordWhy
    } else {
        StringKey::AppLockPasswordWhyNoTouch
    };
    let save_label = if s.app_lock {
        StringKey::AppLockPasswordSave
    } else {
        StringKey::AppLockTurnOn
    };
    let save = div()
        .id("app-lock-save")
        .debug_selector(|| "app-lock-save".into())
        .cursor_pointer()
        .px_3()
        .py_1()
        .corner(6.)
        .bg(rgb(p.accent))
        .fs_sm()
        .text_color(rgb(p.on_accent))
        .on_click(cx.listener(|v, _, _, cx| submit_lock_password_form(v, cx)))
        .child(t(lang, save_label));
    let cancel = link_button(p, "app-lock-cancel", t(lang, StringKey::Cancel)).on_click(
        cx.listener(|v, _, _, cx| {
            close_password_form(v);
            cx.notify();
        }),
    );
    let mut field = |i, hint| password_field(view, i, t(lang, hint), p, window, cx);
    div()
        .debug_selector(|| "app-lock-form".into())
        .w_full()
        .mt_2()
        .p_2p5()
        .corner(6.)
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.content))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .debug_selector(|| "app-lock-why".into())
                .fs_sm()
                .text_color(rgb(p.text2))
                .child(t(lang, why)),
        )
        .children(needs_current.then(|| field(2, StringKey::AppLockPassword)))
        .child(field(0, StringKey::AppLockPasswordNew))
        .child(field(1, StringKey::AppLockPasswordRepeat))
        .children(s.app_lock_error.clone().map(|error| {
            div()
                .debug_selector(|| "app-lock-error".into())
                .fs_sm()
                .text_color(rgb(p.danger))
                .child(error)
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(save)
                .child(cancel),
        )
}

/// One of the masked fields. `i` is its place in `lock_fields`.
fn password_field(
    view: &SettingsView,
    i: usize,
    hint: &'static str,
    p: &'static Palette,
    window: &Window,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement + use<> {
    let focus = view.lock_focus[i].clone();
    let focused = focus.is_focused(window);
    let shown = view.lock_fields[i].display();
    div()
        .id(("app-lock-f", i))
        .debug_selector(move || format!("app-lock-f-{i}"))
        .track_focus(&focus)
        .w_full()
        .px_2p5()
        .py_1p5()
        .corner(6.)
        .border_1()
        .border_color(rgb(if focused { p.accent } else { p.border }))
        .bg(rgb(p.raised))
        .fs_sm()
        .text_color(rgb(if shown.is_empty() { p.text3 } else { p.text }))
        .cursor_text()
        .on_click(move |_, window, cx| window.focus(&focus, cx))
        .on_key_down(cx.listener(move |v, event: &gpui::KeyDownEvent, _, cx| {
            match event.keystroke.key.as_str() {
                "enter" => submit_lock_password_form(v, cx),
                "escape" => close_password_form(v),
                _ if v.lock_fields[i].apply_key(event) == Edit::Ignored => return,
                _ => v.state.app_lock_error = None,
            }
            cx.stop_propagation();
            cx.notify();
        }))
        .child(if shown.is_empty() { hint.into() } else { shown })
}

/// When the app locks itself, and the button for another password.
fn timeout_row(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let choices = APP_LOCK_MINUTES.map(|minutes| {
        let label = if minutes == 0 {
            t(lang, StringKey::AppLockOnlyAway).to_owned()
        } else {
            i18n::fmt(
                lang,
                StringKey::AppLockMinutes,
                &[("n", &minutes.to_string())],
            )
        };
        segment(p, s.theme, &label, s.app_lock_minutes == minutes, false)
            .id(("app-lock-min", minutes as u64))
            .cursor_pointer()
            .on_click(cx.listener(move |v, _, _, cx| {
                v.state.app_lock_minutes = minutes;
                configure(v, true, cx);
                cx.notify();
            }))
            .into_any_element()
    });
    let password_label = if s.app_lock_has_password {
        StringKey::AppLockPasswordChange
    } else {
        StringKey::AppLockPasswordSet
    };
    let password = link_button(p, "app-lock-change-pw", t(lang, password_label)).on_click(
        cx.listener(|v, _, window, cx| {
            show_password_form(v, !v.state.app_lock_form_open, window, cx);
            cx.notify();
        }),
    );
    setting(s, "appLockAfter", t(lang, StringKey::AppLockAfter)).control(
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(segmented_track(p, s.theme, choices.into()))
            .child(password),
    )
}

fn submit_lock_password_form(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let lang = view.state.language;
    let first = view.lock_fields[0].content().to_owned();
    let second = view.lock_fields[1].content().to_owned();
    let current = view.lock_fields[2].content().to_owned();

    if first.chars().count() < MIN_LOCK_PASSWORD_LEN {
        view.state.app_lock_error = Some(t(lang, StringKey::AppLockPasswordShort).to_owned());
        cx.notify();
        return;
    }
    if first != second {
        view.state.app_lock_error = Some(t(lang, StringKey::AppLockPasswordMismatch).to_owned());
        cx.notify();
        return;
    }

    let current_opt =
        if view.state.app_lock && !view.state.app_lock_biometrics && !current.is_empty() {
            Some(Zeroizing::new(current))
        } else {
            None
        };
    view.state.app_lock_error = None;
    view.state.app_lock_form_open = false;
    view.clear_sensitive_fields();
    cx.emit(ConfigureLock {
        enabled: true,
        password: Some(Zeroizing::new(first)),
        current_password: current_opt,
        minutes: view.state.app_lock_minutes,
    });
    cx.notify();
}
