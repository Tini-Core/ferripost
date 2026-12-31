//! Settings → Calendar accounts section.
//!
//! The connected calendar accounts with their calendars and address books, and
//! the form that adds one.

use super::SettingsView;
use super::address_books::render_address_books_panel;
use super::events::{CalAccountCardView, CalendarAction, SettingsAction, provider_name};
use super::rows::{ROW_PY, link_text, small_switch, stack};
use crate::corners::Corners as _;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;
use crate::{
    calendar_ui::{hhmm, input_div},
    theme::Palette,
};
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_dav::calendar::repo::CalProvider;
use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px, relative, rgb};
use zeroize::Zeroizing;

/// How long "Yes, disconnect" waits for the second click.
const ARMED: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default, Clone)]
pub(crate) struct CalDavInput {
    pub name: String,
    pub server: String,
    pub username: String,
    pub password: Zeroizing<String>,
    /// Sign in with the password of this mail account instead.
    pub password_of: Option<i64>,
}

/// What a mail account says about the calendars of the same address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CalendarTemplate {
    pub account_id: i64,
    pub name: String,
    pub email: String,
    /// Empty when the provider has no calendars for other apps.
    pub server: String,
    pub has_password: bool,
}

/// What a test found.
pub(crate) struct CalendarsFound {
    pub count: usize,
    pub host: String,
    pub sends_invitations: bool,
    pub names: Vec<String>,
}

pub(crate) enum CalDavRequest {
    Test(CalDavInput),
    Connect(CalDavInput),
    /// Opens the browser.
    SignIn(CalProvider),
}
impl gpui::EventEmitter<CalDavRequest> for SettingsView {}

/// The sign-in at Google or Microsoft.
pub(crate) enum BrowserSignIn {
    Idle,
    Waiting,
    Failed(String),
}

pub(crate) struct Setup {
    fields: [FocusHandle; 4],
    pub input: CalDavInput,
    /// The mail account that filled in the form.
    template: Option<i64>,
    pub task: Option<gpui::Task<()>>,
    /// What the test found, or what went wrong.
    pub feedback: Option<Result<CalendarsFound, String>>,
    pub browser: BrowserSignIn,
}

impl Setup {
    /// Closing the form drops the task, which ends the sign-in.
    pub(crate) fn waits_for_browser(&mut self, started: Result<gpui::Task<()>, String>) {
        self.feedback = None;
        match started {
            Ok(task) => {
                self.task = Some(task);
                self.browser = BrowserSignIn::Waiting;
            }
            Err(problem) => {
                self.task = None;
                self.browser = BrowserSignIn::Failed(problem);
            }
        }
    }

    fn ready(&self) -> bool {
        self.task.is_none()
            && !self.input.server.trim().is_empty()
            && !self.input.username.trim().is_empty()
            && (self.input.password_of.is_some() || !self.input.password.is_empty())
    }

    fn use_template(&mut self, template: Option<&CalendarTemplate>) {
        self.feedback = None;
        self.template = template.map(|template| template.account_id);
        self.input.password_of = None;
        let Some(template) = template else { return };
        self.input.username.clone_from(&template.email);
        self.input.server.clone_from(&template.server);
        if self.input.name.is_empty() {
            self.input.name.clone_from(&template.name);
        }
        if template.has_password {
            self.input.password_of = self.template;
        }
    }
}

impl SettingsView {
    pub(crate) fn open_calendar_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fields = std::array::from_fn(|_| cx.focus_handle());
        window.focus(&fields[0], cx);
        self.caldav = Some(Setup {
            fields,
            input: Default::default(),
            template: None,
            task: None,
            feedback: None,
            browser: BrowserSignIn::Idle,
        });
        cx.notify();
    }

    fn submit_caldav(&self, connect: bool, cx: &mut Context<Self>) {
        let Some(form) = self.caldav.as_ref().filter(|form| form.ready()) else {
            return;
        };
        let input = form.input.clone();
        cx.emit(if connect {
            CalDavRequest::Connect(input)
        } else {
            CalDavRequest::Test(input)
        });
    }

    /// Lets a mail account fill in the form.
    fn template_select(
        &self,
        form: &Setup,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.calendar_templates.is_empty() {
            return None;
        }
        let mut names = vec![t(self.state.language, StringKey::CalFromMail).into()];
        names.extend(
            self.calendar_templates
                .iter()
                .map(|mail| format!("{} · {}", mail.name, mail.email).into()),
        );
        let chosen = form.template.and_then(|id| {
            self.calendar_templates
                .iter()
                .position(|mail| mail.account_id == id)
        });
        let chosen = Some(chosen.map_or(0, |i| i + 1));
        Some(
            self.boxed_select("caldav-template", p, names, chosen, cx, |view, i, _| {
                let template = i
                    .checked_sub(1)
                    .and_then(|i| view.calendar_templates.get(i));
                if let Some(form) = view.caldav.as_mut().filter(|form| form.task.is_none()) {
                    form.use_template(template);
                }
            }),
        )
    }

    /// "Use the password of the email account", when it has one.
    fn reuse_password_row(
        &self,
        form: &Setup,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let account_id = form.template?;
        self.calendar_templates
            .iter()
            .find(|mail| mail.account_id == account_id && mail.has_password)?;
        let on = form.input.password_of.is_some();
        Some(
            div()
                .id("caldav-reuse-password")
                .debug_selector(|| "caldav-reuse-password".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .fs_sm()
                .text_color(rgb(p.text2))
                .cursor_pointer()
                .child(Look::new(self.state.theme, p).check_box(on))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(t(self.state.language, StringKey::CalReusePassword)),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(form) = view.caldav.as_mut().filter(|form| form.task.is_none()) {
                        form.input.password_of = (!on).then_some(account_id);
                        form.feedback = None;
                        cx.notify();
                    }
                })),
        )
    }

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
                                        view.open_calendar_form(window, cx);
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

    /// Google and Microsoft have no password for other apps.
    fn browser_sign_in(&self, form: &Setup, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        if matches!(form.browser, BrowserSignIn::Waiting) {
            return div()
                .debug_selector(|| "calendar-browser-waits".into())
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(rgb(p.text2))
                .child(t(lang, StringKey::WaitingForBrowser))
                .child(
                    link_text(p, t(lang, StringKey::Cancel), false, false)
                        .id("calendar-browser-cancel")
                        .debug_selector(|| "calendar-browser-cancel".into())
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            // Dropping the task ends the wait.
                            if let Some(form) = &mut view.caldav {
                                form.task = None;
                                form.browser = BrowserSignIn::Idle;
                            }
                            cx.notify();
                        })),
                );
        }
        let look = Look::new(self.state.theme, p);
        let free = form.task.is_none();
        let buttons = [
            ("calendar-google", CalProvider::Google),
            ("calendar-microsoft", CalProvider::Microsoft),
        ]
        .map(|(id, provider)| {
            let name = provider_name(provider).unwrap_or_default();
            let label = i18n::fmt(lang, StringKey::CalSignInWith, &[("provider", name)]);
            look.small_outline(id, &label)
                .h(px(34.))
                .px(px(14.))
                .corner(6.)
                .fs_md()
                .bg(rgb(p.raised))
                .debug_selector(move || id.into())
                .when(!free, |el| el.opacity(0.55))
                .when(free, |el| {
                    el.on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(CalDavRequest::SignIn(provider))),
                    )
                })
        });
        let problem = match &form.browser {
            BrowserSignIn::Failed(problem) => Some(problem.clone()),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().flex_wrap().gap(px(8.)).children(buttons))
            .children(problem.map(|problem| {
                div()
                    .debug_selector(|| "calendar-browser-problem".into())
                    .text_color(rgb(p.danger))
                    .child(problem)
            }))
    }

    /// Signing in again worked, or `problem` says why not.
    pub(crate) fn calendar_signed_in(
        &mut self,
        id: i64,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.cal_sign_in.as_ref().is_some_and(|(of, _)| *of == id) {
            self.cal_sign_in = None;
        }
        if let Some(account) = self.cal_account_cards.iter_mut().find(|a| a.id == id) {
            account.problem = problem;
        }
        cx.notify();
    }

    /// The form that connects a calendar account.
    fn caldav_form(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.caldav.as_ref()?;
        let lang = self.state.language;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mb(px(10.))
            .child(self.browser_sign_in(form, p, cx));
        if matches!(form.browser, BrowserSignIn::Waiting) {
            return Some(panel);
        }
        panel = panel
            .child(
                div()
                    .mt(px(4.))
                    .text_color(rgb(p.text2))
                    .child(t(lang, StringKey::CalOtherServer)),
            )
            .children(self.template_select(form, p, cx));
        // The password of the mail account takes the place of the last field.
        let shown = if form.input.password_of.is_some() {
            3
        } else {
            4
        };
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
        for (i, handle) in form.fields.iter().enumerate().take(shown) {
            if i == 3 {
                panel = panel.children(self.reuse_password_row(form, p, cx));
            }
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
                                .bg(rgb(p.raised))
                                .h(px(34.))
                                .fs_md()
                                .track_focus(&focus)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .focus(|el| el.border_color(rgb(p.accent)))
                                .cursor_text(),
                        )
                        .on_click(move |_, window, cx| window.focus(&focus, cx))
                    })
                    .on_key_down(cx.listener(
                        move |view, event: &gpui::KeyDownEvent, window, cx| {
                            let Some(form) = &mut view.caldav else { return };
                            if event.keystroke.key == "tab" {
                                let step = if event.keystroke.modifiers.shift {
                                    shown - 1
                                } else {
                                    1
                                };
                                window.focus(&form.fields[(i + step) % shown], cx);
                                cx.stop_propagation();
                            } else if event.keystroke.key == "enter" {
                                view.submit_caldav(true, cx);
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
        if shown == 3 {
            panel = panel.children(self.reuse_password_row(form, p, cx));
        }
        let ready = form.ready();
        let buttons =
            [(false, StringKey::CalTest), (true, StringKey::Connect)].map(|(connect, key)| {
                let id = if connect {
                    "caldav-connect"
                } else {
                    "caldav-test"
                };
                div()
                    .id(id)
                    .debug_selector(|| id.into())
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
                            .on_click(cx.listener(move |v, _, _, cx| v.submit_caldav(connect, cx)))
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
                Ok(found) => {
                    let mut text = i18n::fmt(
                        lang,
                        StringKey::CalFound,
                        &[("n", &found.count.to_string()), ("host", &found.host)],
                    );
                    if found.sends_invitations {
                        text = format!("{text} · {}", t(lang, StringKey::CalScheduling));
                    }
                    div()
                        .debug_selector(|| "caldav-feedback-ok".into())
                        .text_color(rgb(p.text))
                        .child(text)
                        .child(
                            div()
                                .text_color(rgb(p.text2))
                                .child(found.names.join(" · ")),
                        )
                }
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
                            .child(div().flex_1().min_w_0().text_color(rgb(p.text3)).child(
                                match provider_name(account.provider) {
                                    Some(_) => account.username.clone(),
                                    None => format!("{} · {}", account.username, account.host),
                                },
                            )),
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
                    .map(|text| match provider_name(account.provider) {
                        Some(_) if account.state == "needs-reauth" => {
                            t(lang, StringKey::DavErrSignInAgain)
                        }
                        _ => text,
                    })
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

        let password = if provider_name(account.provider).is_some() {
            let waiting = self.cal_sign_in.as_ref().is_some_and(|(of, _)| *of == id);
            let color = if failed { p.text } else { p.accent };
            let key = if waiting {
                StringKey::CredCancel
            } else {
                StringKey::CredSignInAgain
            };
            let link = button("cal-sign-in", key, color, true).on_click(cx.listener(
                move |v, _, _, cx| {
                    // Dropping the task ends the wait for the browser.
                    v.cal_sign_in = None;
                    if !waiting {
                        cx.emit(SettingsAction::Calendar(CalendarAction::SignInAgain {
                            account_id: id,
                        }));
                    }
                    cx.notify();
                },
            ));
            let wait = t(lang, StringKey::WaitingForBrowser);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .when(waiting, |el| {
                    el.child(div().text_color(rgb(p.text2)).child(wait))
                })
                .child(link)
                .into_any_element()
        } else if self.cal_pw_editing == Some(id) {
            let ready = idle && !self.cal_pw_draft.is_empty();
            let shown = "•".repeat(self.cal_pw_draft.chars().count());
            let hint = t(lang, StringKey::CredNewPassword);
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    input_div(&shown, hint, p)
                        .bg(rgb(p.raised))
                        .id(("cal-pw-in", id as u64))
                        .debug_selector(move || format!("cal-pw-in-{id}"))
                        .w(px(180.))
                        .overflow_hidden()
                        .track_focus(&self.cal_pw_focus)
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, cx| window.focus(&v.cal_pw_focus, cx)))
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
                    window.focus(&v.cal_pw_focus, cx);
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
