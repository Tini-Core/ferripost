//! Settings → Calendar accounts section.
//!
//! The connected calendar accounts with their calendars and address books, and
//! the form that adds one.

use super::SettingsView;
use super::address_books::render_address_books_panel;
use super::events::{CalAccountCardView, CalendarAction, SettingsAction};
use super::rows::{ROW_PY, link_text, small_switch, stack};
use crate::corners::Corners as _;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::{
    calendar_ui::{hhmm, input_div},
    theme::Palette,
};
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, FocusHandle, FontWeight, div, prelude::*, px, relative, rgb};
use zeroize::Zeroizing;

/// How long "Yes, disconnect" waits for the second click.
const ARMED: std::time::Duration = std::time::Duration::from_secs(5);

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
        let mut panel = stack().fs_sm();
        panel = panel.children(self.caldav_form(p, cx));

        if !self.cal_account_cards.is_empty() {
            for account in &self.cal_account_cards {
                panel = panel.child(self.calendar_account(account, p, cx));
            }
        } else {
            panel = panel.children(
                self.calendar_accounts
                    .iter()
                    .map(|(_, name)| div().text_color(rgb(p.text)).child(name.clone())),
            );
        }

        panel
            .child(
                stack()
                    .py(px(ROW_PY))
                    .fs_md()
                    .line_height(relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(
                        div().flex().child(
                            link_text(
                                p,
                                t(
                                    lang,
                                    if self.caldav.is_some() {
                                        StringKey::Cancel
                                    } else {
                                        StringKey::CalAdd
                                    },
                                ),
                                false,
                                false,
                            )
                            .id("calendar-add")
                            .debug_selector(|| "calendar-add".into())
                            .cursor_pointer()
                            .on_click(cx.listener(
                                |view, _, window, cx| {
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
                                },
                            )),
                        ),
                    )
                    .child(div().mt(px(4.)).child(t(lang, StringKey::CalNote))),
            )
            .when(
                self.calendar_accounts.is_empty()
                    && self.cal_account_cards.is_empty()
                    && self.caldav.is_none(),
                |el| {
                    el.child(
                        div()
                            .italic()
                            .fs_sm()
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::CalEmpty)),
                    )
                },
            )
    }
    /// The form that connects a calendar account.
    fn caldav_form(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.caldav.as_ref()?;
        let lang = self.state.language;
        let mut panel = div().flex().flex_col().gap(px(8.)).mb(px(10.));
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
                                TextField::bound(handle, values[i], p, cx, move |view, text, _| {
                                    let Some(form) =
                                        view.caldav.as_mut().filter(|form| form.task.is_none())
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
                                })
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
                            .corner(6.)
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
                    .fs_sm()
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
        Some(panel)
    }

    /// A connected account: how its sync goes, its calendars and address books
    /// and what can be done with it.
    fn calendar_account(
        &self,
        account: &CalAccountCardView,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        let id = account.id;
        let failed = matches!(account.state.as_str(), "error" | "needs-reauth");
        let mut status = match account.state.as_str() {
            "needs-reauth" => t(lang, StringKey::SyncNeedsReauth).to_owned(),
            "error" => t(lang, StringKey::SyncFailed).to_owned(),
            "syncing" | "connecting" => t(lang, StringKey::CalSyncing).to_owned(),
            _ => account.last_sync.map_or_else(String::new, |at| {
                i18n::fmt(lang, StringKey::CalSynced, &[("time", &hhmm(at))])
            }),
        };
        for (count, key) in [
            (account.pending_ops, StringKey::CalPending),
            (account.dead_ops, StringKey::CalDead),
        ] {
            if count > 0 {
                status += &format!(" · {}", i18n::fmt(lang, key, &[("n", &count.to_string())]));
            }
        }
        let error = |text: &str| {
            div()
                .mt(px(4.))
                .italic()
                .text_color(rgb(p.danger))
                .child(text.to_owned())
        };

        let calendars = account.calendars.iter().map(|calendar| {
            let (cid, visible) = (calendar.id, calendar.visible);
            let color = calendar
                .color
                .as_deref()
                .and_then(|c| u32::from_str_radix(c.trim_start_matches('#').get(..6)?, 16).ok())
                .unwrap_or(p.text3);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(
                    small_switch(p, visible)
                        .id(("cal-vis", cid as u64))
                        .debug_selector(move || format!("cal-vis-{cid}"))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            for account in &mut v.cal_account_cards {
                                for calendar in &mut account.calendars {
                                    if calendar.id == cid {
                                        calendar.visible = !visible;
                                    }
                                }
                            }
                            cx.emit(SettingsAction::Calendar(CalendarAction::SetVisible {
                                calendar_id: cid,
                                visible: !visible,
                            }));
                            cx.notify();
                        })),
                )
                .child(div().flex_none().size(px(9.)).corner_full().bg(rgb(color)))
                .child(
                    div()
                        .text_color(rgb(p.text))
                        .child(calendar.display_name.clone()),
                )
                .when(calendar.read_only, |el| {
                    el.child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::CalReadOnly)),
                    )
                })
        });
        let calendars: Vec<_> = calendars.collect();

        stack()
            .debug_selector(move || format!("cal-account-card-{id}"))
            .mt(px(10.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(p.border))
            .line_height(relative(1.25))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .items_baseline()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text))
                                    .child(account.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(rgb(p.text3))
                                    .child(format!("{} · {}", account.username, account.host)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if failed { p.danger } else { p.text2 }))
                            .child(status),
                    ),
            )
            .children(
                account
                    .last_error
                    .as_deref()
                    .filter(|_| failed)
                    .map(|text| {
                        error(text).debug_selector(move || format!("cal-account-err-{id}"))
                    }),
            )
            .child(stack().mt(px(8.)).children(calendars))
            .child(render_address_books_panel(self, account, p, cx))
            .child(self.calendar_account_actions(account, failed, p, cx))
            .children(account.problem.as_deref().map(error))
    }

    fn calendar_account_actions(
        &self,
        account: &CalAccountCardView,
        failed: bool,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        let id = account.id;
        let button = |name: &'static str, key, color: u32, enabled: bool| {
            div()
                .id((name, id as u64))
                .debug_selector(move || format!("{name}-{id}"))
                .fs_md()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if enabled { color } else { p.text3 }))
                .when(enabled, |el| el.cursor_pointer())
                .child(t(lang, key))
        };
        let idle = !account.busy;
        let armed = self.cal_remove_armed == Some(id);

        let password = if self.cal_pw_editing == Some(id) {
            let ready = idle && !self.cal_pw_draft.is_empty();
            let shown = "•".repeat(self.cal_pw_draft.chars().count());
            let hint = t(lang, StringKey::CredNewPassword);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    input_div(&shown, hint, p)
                        .id(("cal-pw-in", id as u64))
                        .debug_selector(move || format!("cal-pw-in-{id}"))
                        .w(px(180.))
                        .overflow_hidden()
                        .track_focus(&self.cal_pw_focus)
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| window.focus(&v.cal_pw_focus)))
                        .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                            cx.stop_propagation();
                            match ev.keystroke.key.as_str() {
                                "enter" => v.save_calendar_password(id, cx),
                                "escape" => {
                                    v.cal_pw_editing = None;
                                    v.cal_pw_draft = Default::default();
                                }
                                _ => {
                                    crate::keyboard::edit_form_field(&mut v.cal_pw_draft, ev, cx);
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    button("cal-pw-save", StringKey::CredSave, p.accent, ready).when(ready, |el| {
                        el.on_click(
                            cx.listener(move |v, _, _, cx| v.save_calendar_password(id, cx)),
                        )
                    }),
                )
                .into_any_element()
        } else {
            let color = if failed { p.text } else { p.accent };
            button("cal-reenter", StringKey::CredReenter, color, true)
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.cal_pw_editing = Some(id);
                    v.cal_pw_draft = Default::default();
                    window.focus(&v.cal_pw_focus);
                    cx.notify();
                }))
                .into_any_element()
        };
        let remove = if armed {
            button("cal-remove", StringKey::CalRemoveConfirm, p.danger, true)
        } else {
            button("cal-remove", StringKey::CalRemove, p.accent, true)
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(18.))
            .mt(px(10.))
            .child(password)
            .child(
                button("cal-refresh", StringKey::CalRefresh, p.accent, true).on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.emit(SettingsAction::Calendar(CalendarAction::Refresh {
                            account_id: id,
                        }));
                    },
                )),
            )
            .child(
                button("cal-test-acc", StringKey::CalTest, p.accent, idle).when(idle, |el| {
                    el.on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(account) = v.cal_account_cards.iter_mut().find(|a| a.id == id) {
                            account.busy = true;
                            account.problem = None;
                        }
                        cx.emit(SettingsAction::Calendar(CalendarAction::Test {
                            account_id: id,
                        }));
                        cx.notify();
                    }))
                }),
            )
            .child(remove.on_click(cx.listener(move |v, _, _, cx| {
                if !armed {
                    v.cal_remove_armed = Some(id);
                    // Without a second click it is off again.
                    v.run_after(ARMED, "cal-remove", cx, |v, _| v.cal_remove_armed = None);
                } else {
                    v.cal_remove_armed = None;
                    cx.emit(SettingsAction::Calendar(CalendarAction::Remove {
                        account_id: id,
                    }));
                }
                cx.notify();
            })))
    }

    fn save_calendar_password(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.cal_pw_draft.is_empty() {
            return;
        }
        self.cal_pw_editing = None;
        cx.emit(SettingsAction::Calendar(CalendarAction::UpdatePassword {
            account_id: id,
            password: std::mem::take(&mut self.cal_pw_draft),
        }));
        cx.notify();
    }
}
