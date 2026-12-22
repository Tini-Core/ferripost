//! Settings → Calendar accounts section.
//!
//! Renders connected CalDAV account cards (status, last error, per-calendar
//! visibility toggles, nested CardDAV `AddressBooksPanel`, Refresh, Test,
//! inline password re-entry, and 2-step armed Remove) plus the Add CalDAV
//! account form with descriptive error surfacing.

use super::SettingsView;
use super::address_books::render_address_books_panel;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text, switch_track};
use crate::text_edit::TextField;
use crate::{calendar_ui::input_div, theme::Palette};
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, FocusHandle, FontWeight, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

#[derive(Default, Clone)]
pub(crate) struct CalDavInput {
    pub name: String,
    pub server: String,
    pub username: String,
    pub password: Zeroizing<String>,
}
pub(crate) enum CalDavRequest {
    Test(CalDavInput),
    Connect(CalDavInput),
}
impl gpui::EventEmitter<CalDavRequest> for SettingsView {}

pub(crate) struct Setup {
    fields: [FocusHandle; 4],
    input: CalDavInput,
    pub task: Option<gpui::Task<()>>,
    /// Descriptive error message on `Err(String)` instead of a bare `Err(())`.
    pub feedback: Option<Result<(usize, String), String>>,
}

impl SettingsView {
    pub(super) fn calendar_accounts_section(
        &self,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        let theme = self.state.theme;
        let mut panel = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap_3()
            .text_size(px(MIN_FONT));

        // Connected account cards (falls back to simple name list if cards not hydrated).
        if !self.cal_account_cards.is_empty() {
            for acc in &self.cal_account_cards {
                let acc_id = acc.id;
                let failed = acc.state == "error" || acc.state == "auth_error";
                let status_text = match acc.state.as_str() {
                    "syncing" => t(lang, StringKey::CalSyncing).to_owned(),
                    "auth_error" => t(lang, StringKey::SyncNeedsReauth).to_owned(),
                    "error" => t(lang, StringKey::SyncFailed).to_owned(),
                    _ => t(lang, StringKey::CalSynced).to_owned(),
                };
                let editing_pw = self.cal_pw_editing == Some(acc_id);
                let remove_armed = self.cal_remove_armed == Some(acc_id);

                let mut card = div()
                    .debug_selector(move || format!("cal-account-card-{acc_id}"))
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child(acc.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(MIN_FONT))
                                            .text_color(rgb(p.text3))
                                            .child(format!("{} · {}", acc.username, acc.host)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(if failed { p.danger } else { p.success }))
                                    .child(status_text),
                            ),
                    );

                if let Some(err) = &acc.last_error {
                    card = card.child(
                        div()
                            .debug_selector(move || format!("cal-account-err-{acc_id}"))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.danger))
                            .child(err.clone()),
                    );
                }

                if acc.pending_ops > 0 || acc.dead_ops > 0 {
                    card = card.child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(if acc.dead_ops > 0 { p.danger } else { p.text3 }))
                            .child(format!(
                                "Pending: {} · Failed ops: {}",
                                acc.pending_ops, acc.dead_ops
                            )),
                    );
                }

                // Per-calendar visibility toggles
                for cal in &acc.calendars {
                    let cid = cal.id;
                    let vis = cal.visible;
                    let dot_color = cal
                        .color
                        .as_deref()
                        .and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok())
                        .unwrap_or(p.accent);
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pl_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(10.))
                                            .h(px(10.))
                                            .rounded_full()
                                            .bg(rgb(dot_color)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(MIN_FONT))
                                            .text_color(rgb(p.text))
                                            .child(cal.display_name.clone()),
                                    )
                                    .when(cal.read_only, |el| {
                                        el.child(
                                            div()
                                                .text_size(px(MIN_FONT))
                                                .text_color(rgb(p.text3))
                                                .child(t(lang, StringKey::CalReadOnly)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id(("cal-vis", cid as u64))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        for a in &mut v.cal_account_cards {
                                            if let Some(c) =
                                                a.calendars.iter_mut().find(|c| c.id == cid)
                                            {
                                                c.visible = !vis;
                                            }
                                        }
                                        cx.emit(SettingsAction::SetCalendarVisible {
                                            calendar_id: cid,
                                            visible: !vis,
                                        });
                                        cx.notify();
                                    }))
                                    .child(switch_track(p, theme, vis, false)),
                            ),
                    );
                }

                // Nested CardDAV AddressBooksPanel
                card = card.child(render_address_books_panel(self, acc, p, cx));

                // Account actions bar: Refresh, Test, Re-enter password, Remove (2-step)
                let mut actions = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .id(("cal-refresh", acc_id as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SettingsAction::RefreshCalAccount { account_id: acc_id });
                            }))
                            .child(link_text(p, t(lang, StringKey::CalRefresh), false, false)),
                    )
                    .child(
                        div()
                            .id(("cal-test-acc", acc_id as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SettingsAction::TestCalAccount { account_id: acc_id });
                            }))
                            .child(link_text(p, t(lang, StringKey::CalTest), false, false)),
                    )
                    .child(
                        div()
                            .id(("cal-reenter", acc_id as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, window, cx| {
                                if v.cal_pw_editing == Some(acc_id) {
                                    v.cal_pw_editing = None;
                                    v.cal_pw_draft = Zeroizing::new(String::new());
                                } else {
                                    v.cal_pw_editing = Some(acc_id);
                                    v.cal_pw_draft = Zeroizing::new(String::new());
                                    window.focus(&v.cal_pw_focus);
                                }
                                cx.notify();
                            }))
                            .child(link_text(p, t(lang, StringKey::CredReenter), false, false)),
                    )
                    .child(
                        div()
                            .id(("cal-remove", acc_id as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if remove_armed {
                                    v.cal_remove_armed = None;
                                    cx.emit(SettingsAction::RemoveCalAccount {
                                        account_id: acc_id,
                                    });
                                } else {
                                    v.cal_remove_armed = Some(acc_id);
                                }
                                cx.notify();
                            }))
                            .child(link_text(
                                p,
                                t(
                                    lang,
                                    if remove_armed {
                                        StringKey::DisconnectYes
                                    } else {
                                        StringKey::CalRemove
                                    },
                                ),
                                true,
                                false,
                            )),
                    );

                if let Some(status) = &acc.test_status {
                    actions = actions.child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .child(status.clone()),
                    );
                }
                card = card.child(actions);

                if editing_pw {
                    let masked = "•".repeat(self.cal_pw_draft.chars().count());
                    let has_pw = !self.cal_pw_draft.is_empty();
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(("cal-pw-in", acc_id as u64))
                                    .track_focus(&self.cal_pw_focus)
                                    .flex_1()
                                    .px_2()
                                    .py_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(rgb(p.accent))
                                    .bg(rgb(p.content))
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(if has_pw { p.text } else { p.text3 }))
                                    .cursor_text()
                                    .on_click(cx.listener(|v, _, window, _| {
                                        window.focus(&v.cal_pw_focus);
                                    }))
                                    .on_key_down(cx.listener(
                                        move |v, ev: &gpui::KeyDownEvent, _, cx| {
                                            if ev.keystroke.key == "enter"
                                                && !v.cal_pw_draft.is_empty()
                                            {
                                                cx.stop_propagation();
                                                let pw = std::mem::replace(
                                                    &mut v.cal_pw_draft,
                                                    Zeroizing::new(String::new()),
                                                );
                                                v.cal_pw_editing = None;
                                                cx.emit(SettingsAction::UpdateCalPassword {
                                                    account_id: acc_id,
                                                    password: pw,
                                                });
                                                cx.notify();
                                                return;
                                            }
                                            if crate::keyboard::edit_form_field(
                                                &mut v.cal_pw_draft,
                                                ev,
                                                cx,
                                            ) {
                                                cx.stop_propagation();
                                                cx.notify();
                                            }
                                        },
                                    ))
                                    .child(if has_pw {
                                        masked
                                    } else {
                                        t(lang, StringKey::CalPassPh).to_owned()
                                    }),
                            )
                            .child(
                                div()
                                    .id(("cal-pw-save", acc_id as u64))
                                    .when(has_pw, |el| {
                                        el.cursor_pointer().on_click(cx.listener(
                                            move |v, _, _, cx| {
                                                let pw = std::mem::replace(
                                                    &mut v.cal_pw_draft,
                                                    Zeroizing::new(String::new()),
                                                );
                                                v.cal_pw_editing = None;
                                                cx.emit(SettingsAction::UpdateCalPassword {
                                                    account_id: acc_id,
                                                    password: pw,
                                                });
                                                cx.notify();
                                            },
                                        ))
                                    })
                                    .child(link_text(
                                        p,
                                        t(lang, StringKey::CvSave),
                                        false,
                                        !has_pw,
                                    )),
                            ),
                    );
                }

                panel = panel.child(card);
            }
        } else {
            panel = panel.children(
                self.calendar_accounts
                    .iter()
                    .map(|(_, name)| div().text_color(rgb(p.text)).child(name.clone())),
            );
        }

        // Add CalDAV form
        if let Some(form) = &self.caldav {
            let masked = "•".repeat(form.input.password.chars().count());
            let values = [
                &form.input.name,
                &form.input.server,
                &form.input.username,
                &masked,
            ];
            let labels = [
                StringKey::CalNamePh,
                StringKey::CalServerPh,
                StringKey::CalUserPh,
                StringKey::CalPassPh,
            ];
            for (i, handle) in form.fields.iter().enumerate() {
                let focus = handle.clone();
                panel = panel.child(
                    div()
                        .id(("caldav", i))
                        .map(|el| {
                            if i < 3 {
                                return el.child(
                                    TextField::bound(
                                        handle,
                                        values[i],
                                        p,
                                        cx,
                                        move |view, text, _| {
                                            let Some(form) = view
                                                .caldav
                                                .as_mut()
                                                .filter(|form| form.task.is_none())
                                            else {
                                                return;
                                            };
                                            let field = match i {
                                                0 => &mut form.input.name,
                                                1 => &mut form.input.server,
                                                _ => &mut form.input.username,
                                            };
                                            *field = text.to_owned();
                                            form.feedback = None;
                                        },
                                    )
                                    .placeholder(t(lang, labels[i]))
                                    .boxed(),
                                );
                            }
                            // The password stays in its zeroizing buffer.
                            el.child(
                                input_div(values[i], t(lang, labels[i]), p)
                                    .track_focus(&focus)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .focus(|el| el.border_color(rgb(p.accent)))
                                    .cursor_text(),
                            )
                            .on_click(move |_, window, _| window.focus(&focus))
                        })
                        .on_key_down(cx.listener(
                            move |view, event: &gpui::KeyDownEvent, window, cx| {
                                let Some(form) = &mut view.caldav else { return };
                                if event.keystroke.key == "tab" {
                                    let step = if event.keystroke.modifiers.shift {
                                        3
                                    } else {
                                        1
                                    };
                                    window.focus(&form.fields[(i + step) % 4]);
                                    cx.stop_propagation();
                                } else if i == 3 && form.task.is_none() {
                                    let password = &mut form.input.password;
                                    if crate::keyboard::edit_form_field(password, event, cx) {
                                        form.feedback = None;
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                }
                            },
                        )),
                );
            }
            let ready = form.task.is_none()
                && !form.input.server.trim().is_empty()
                && !form.input.username.trim().is_empty()
                && !form.input.password.is_empty();
            let buttons =
                [(false, StringKey::CalTest), (true, StringKey::Connect)].map(|(connect, key)| {
                    div()
                        .id(if connect {
                            "caldav-connect"
                        } else {
                            "caldav-test"
                        })
                        .text_color(rgb(p.accent))
                        .when(connect, |el| {
                            el.bg(rgb(p.accent))
                                .text_color(rgb(p.on_accent))
                                .px_3()
                                .py_1()
                                .rounded_md()
                        })
                        .child(if form.task.is_some() {
                            "···"
                        } else {
                            t(lang, key)
                        })
                        .when(!ready, |el| el.opacity(0.55))
                        .when(ready, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(form) = &v.caldav
                                        && form.task.is_none()
                                    {
                                        let input = form.input.clone();
                                        cx.emit(if connect {
                                            CalDavRequest::Connect(input)
                                        } else {
                                            CalDavRequest::Test(input)
                                        });
                                    }
                                }))
                        })
                });
            panel = panel.child(
                div().flex().items_center().gap_3().children(buttons).child(
                    div()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text3))
                        .child(t(lang, StringKey::CalHttpsNote)),
                ),
            );
            if let Some(result) = &form.feedback {
                panel = panel.child(match result {
                    Ok((n, names)) => div()
                        .debug_selector(|| "caldav-feedback-ok".into())
                        .text_color(rgb(p.text2))
                        .child(i18n::fmt(
                            lang,
                            StringKey::CalTestOk,
                            &[("n", &n.to_string())],
                        ))
                        .child(div().child(names.clone())),
                    Err(msg) => div()
                        .debug_selector(|| "caldav-feedback-err".into())
                        .text_color(rgb(p.danger))
                        .child(msg.clone()),
                });
            }
        }

        panel
            .child(
                div()
                    .flex()
                    .items_start()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .child(
                        div()
                            .id("calendar-add")
                            .debug_selector(|| "calendar-add".into())
                            .flex_none()
                            .cursor_pointer()
                            .text_color(rgb(p.accent))
                            .child(t(
                                lang,
                                if self.caldav.is_some() {
                                    StringKey::Cancel
                                } else {
                                    StringKey::CalAdd
                                },
                            ))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if view.caldav.take().is_none() {
                                    let fields = std::array::from_fn(|_| cx.focus_handle());
                                    window.focus(&fields[0]);
                                    view.caldav = Some(Setup {
                                        fields,
                                        input: Default::default(),
                                        task: None,
                                        feedback: None,
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::CalNote)),
                    ),
            )
            .when(
                self.calendar_accounts.is_empty()
                    && self.cal_account_cards.is_empty()
                    && self.caldav.is_none(),
                |el| {
                    el.child(
                        div()
                            .italic()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::CalEmpty)),
                    )
                },
            )
    }
}
