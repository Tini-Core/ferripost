//! App Lock settings rows for Settings › Privacy

//! - Switch toggle with Touch ID awareness (`AppLockToggle` vs `AppLockTogglePassword`)
//! - Repeat-password validation (`>= 6` chars, mismatch inline error)
//! - `appLockAfter` segmented/selector UX (`0, 1, 5, 15, 60` min) + Change password

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, Window, div, prelude::*, rgb};
use zeroize::Zeroizing;

use super::rows::{link_text, segment, segmented_track, setting_row, switch_track};
use super::text_field::Edit;
use super::{ConfigureLock, SettingsView};
use crate::theme::Palette;

const APP_LOCK_MINUTES: [u32; 5] = [0, 1, 5, 15, 60];
const MIN_LOCK_PASSWORD_LEN: usize = 6;

pub fn render_app_lock_rows(
    view: &SettingsView,
    p: &'static Palette,
    window: &Window,
    cx: &mut Context<SettingsView>,
) -> Vec<Div> {
    let s = &view.state;
    let lang = s.language;
    let enabled = s.app_lock;
    let bio = s.app_lock_biometrics;
    let form_open = s.app_lock_form_open;

    let label = t(
        lang,
        if bio {
            StringKey::AppLockToggle
        } else {
            StringKey::AppLockTogglePassword
        },
    );

    let mut rows = Vec::new();

    let form_below = form_open.then(|| {
        let needs_current = enabled && !bio && s.app_lock_has_password;
        let field_box = |idx: usize, ph: &'static str| {
            let focus = view.lock_focus[idx].clone();
            let focused = focus.is_focused(window);
            let display = view.lock_fields[idx].display();
            div()
                .id(("app-lock-f", idx))
                .debug_selector(move || format!("app-lock-f-{idx}"))
                .track_focus(&focus)
                .w_full()
                .px_2p5()
                .py_1p5()
                .corner(6.)
                .border_1()
                .border_color(rgb(if focused { p.accent } else { p.border }))
                .bg(rgb(p.raised))
                .fs_sm()
                .text_color(rgb(if display.is_empty() { p.text3 } else { p.text }))
                .cursor_text()
                .on_click(move |_, window, _| window.focus(&focus))
                .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "enter" {
                        cx.stop_propagation();
                        submit_lock_password_form(v, cx);
                        return;
                    }
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        v.state.app_lock_form_open = false;
                        v.state.app_lock_error = None;
                        v.clear_sensitive_fields();
                        cx.notify();
                        return;
                    }
                    if v.lock_fields[idx].apply_key(ev) != Edit::Ignored {
                        cx.stop_propagation();
                        v.state.app_lock_error = None;
                        cx.notify();
                    }
                }))
                .child(if display.is_empty() {
                    ph.to_owned()
                } else {
                    display.to_string()
                })
        };

        let mut form = div()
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
            .gap_2();

        form = form.child(
            div()
                .debug_selector(|| "app-lock-why".into())
                .fs_sm()
                .text_color(rgb(p.text2))
                .child(t(
                    lang,
                    if bio {
                        StringKey::AppLockPasswordWhy
                    } else {
                        StringKey::AppLockPasswordWhyNoTouch
                    },
                )),
        );
        if needs_current {
            form = form.child(field_box(2, t(lang, StringKey::AppLockPassword)));
        }
        form = form
            .child(field_box(0, t(lang, StringKey::AppLockPasswordNew)))
            .child(field_box(1, t(lang, StringKey::AppLockPasswordRepeat)));

        if let Some(err) = &s.app_lock_error {
            form = form.child(
                div()
                    .debug_selector(|| "app-lock-error".into())
                    .fs_sm()
                    .text_color(rgb(p.danger))
                    .child(err.clone()),
            );
        }

        form = form.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("app-lock-save")
                        .debug_selector(|| "app-lock-save".into())
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .corner(6.)
                        .bg(rgb(p.accent))
                        .fs_sm()
                        .text_color(rgb(p.on_accent))
                        .on_click(cx.listener(|v, _, _, cx| {
                            submit_lock_password_form(v, cx);
                        }))
                        .child(t(
                            lang,
                            if enabled {
                                StringKey::AppLockPasswordSave
                            } else {
                                StringKey::AppLockTurnOn
                            },
                        )),
                )
                .child(
                    div()
                        .id("app-lock-cancel")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.state.app_lock_form_open = false;
                            v.state.app_lock_error = None;
                            v.clear_sensitive_fields();
                            cx.notify();
                        }))
                        .child(link_text(p, t(lang, StringKey::Cancel), false, false)),
                ),
        );

        form.into_any_element()
    });

    // Main AppLock row with Switch toggle
    rows.push(setting_row(
        p,
        lang,
        "appLock",
        label,
        Some(t(lang, StringKey::AppLockNote)),
        false,
        s.focused_setting == "appLock",
        Some(
            switch_track(p, enabled, false)
                .id("app-lock-switch")
                .cursor_pointer()
                .debug_selector(|| "app-lock-switch".into())
                .on_click(cx.listener(move |v, _, window, cx| {
                    if !enabled {
                        if v.state.app_lock_biometrics && v.state.app_lock_has_password {
                            cx.emit(ConfigureLock {
                                enabled: true,
                                password: None,
                                current_password: None,
                                minutes: v.state.app_lock_minutes,
                            });
                        } else {
                            v.state.app_lock_form_open = true;
                            v.state.app_lock_error = None;
                            v.clear_sensitive_fields();
                            window.focus(&v.lock_focus[0]);
                        }
                    } else {
                        cx.emit(ConfigureLock {
                            enabled: false,
                            password: None,
                            current_password: None,
                            minutes: v.state.app_lock_minutes,
                        });
                        v.state.app_lock_form_open = false;
                    }
                    cx.notify();
                }))
                .into_any_element(),
        ),
        form_below,
    ));

    // Timeout selector + Change password row when enabled
    if enabled {
        let cur_mins = s.app_lock_minutes;
        let segments: Vec<gpui::AnyElement> = APP_LOCK_MINUTES
            .iter()
            .map(|&m| {
                let lbl = if m == 0 {
                    t(lang, StringKey::AppLockOnlyAway).to_owned()
                } else {
                    i18n::fmt(lang, StringKey::AppLockMinutes, &[("n", &m.to_string())])
                };
                segment(p, s.theme, &lbl, cur_mins == m, false)
                    .id(("app-lock-min", m as u64))
                    .cursor_pointer()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.state.app_lock_minutes = m;
                        cx.emit(ConfigureLock {
                            enabled: true,
                            password: None,
                            current_password: None,
                            minutes: m,
                        });
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let track = segmented_track(p, s.theme, segments);

        let pw_label = t(
            lang,
            if s.app_lock_has_password {
                StringKey::AppLockPasswordChange
            } else {
                StringKey::AppLockPasswordSet
            },
        );

        rows.push(setting_row(
            p,
            lang,
            "appLockAfter",
            t(lang, StringKey::AppLockAfter),
            None,
            false,
            s.focused_setting == "appLockAfter",
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(track)
                    .child(
                        div()
                            .id("app-lock-change-pw")
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, window, cx| {
                                v.state.app_lock_form_open = !v.state.app_lock_form_open;
                                v.state.app_lock_error = None;
                                v.clear_sensitive_fields();
                                if v.state.app_lock_form_open {
                                    window.focus(&v.lock_focus[0]);
                                }
                                cx.notify();
                            }))
                            .child(link_text(p, pw_label, false, false)),
                    )
                    .into_any_element(),
            ),
            None,
        ));
    }

    rows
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
