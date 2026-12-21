//! Steps 1 and 2 of the onboarding wizard (welcome + connect account), split
//! from `onboarding_wizard.rs` to keep every file well under the 800-line
//! limit. A child module: it sees the wizard's private fields.
//!
//! : the welcome card with Ferris and the connect
//! step with the Gmail / Microsoft / IMAP provider rows, the inline forms and
//! the live sync counts.

use std::cell::Cell;

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{EmailAddress, is_loopback_host};
use gpui::{Context, ElementId, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use super::super::input_box;
use super::super::onboarding::ObStep;
use super::{
    AccountProvider, FormKind, OAuthProvider, OnboardingAccount, OnboardingEvent, OnboardingWizard,
    SyncProgress,
};

/// Step 1: the welcome card.
pub(super) fn render_welcome(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let connect_id = ids.get();
    ids.set(connect_id + 1);
    let skip_id = ids.get();
    ids.set(skip_id + 1);
    div()
        .debug_selector(|| "ob-welcome".into())
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .mt_4()
                .text_2xl()
                .italic()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child("Ferripost"),
        )
        .child(
            div()
                .mt_2()
                .text_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObTagline)),
        )
        .child(
            div()
                .mt_4()
                .text_sm()
                .text_color(rgb(p.text2))
                .child(wiz.env.t(StringKey::ObIntro)),
        )
        .child(
            div()
                .debug_selector(|| "ob-actions".into())
                .mt_4()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .debug_selector(|| "ob-connect-cta".into())
                        .id(ElementId::Integer(connect_id))
                        .cursor_pointer()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(rgb(p.accent))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(p.on_accent))
                        .hover(|el| el.bg(rgb(p.accent_hover)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.go_step(ObStep::Connect, cx);
                        }))
                        .child(wiz.env.t(StringKey::ObConnectCta)),
                )
                .child(
                    div()
                        .debug_selector(|| "ob-skip".into())
                        .id(ElementId::Integer(skip_id))
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .hover(|el| el.underline())
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx)))
                        .child(wiz.env.t(StringKey::ObSkip)),
                ),
        )
}

/// Step 2: the connect step with the provider rows.
pub(super) fn render_connect(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let providers = [
        (FormKind::Gmail, "G", "Google Mail"),
        (FormKind::Microsoft, "O", "Outlook / Hotmail"),
        (FormKind::Imap, "I", "IMAP"),
    ];
    let continue_id = ids.get();
    ids.set(continue_id + 1);
    let connected = !wiz.accounts.is_empty();
    div()
        .debug_selector(|| "ob-connect".into())
        .flex()
        .flex_col()
        .child(
            div()
                .text_xs()
                .text_color(rgb(p.accent))
                .child(wiz.env.t(StringKey::ObStep2)),
        )
        .child(
            div()
                .mt_2()
                .text_2xl()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(wiz.env.t(StringKey::ObConnectHead)),
        )
        .child(
            div()
                .mt_1()
                .text_sm()
                .italic()
                .text_color(rgb(p.text2))
                .child(wiz.env.t(StringKey::ObConnectSub)),
        )
        .child(
            div().mt_4().flex().flex_col().gap_2().children(
                providers.iter().map(|(kind, glyph, name)| {
                    render_provider_row(wiz, *kind, glyph, name, cx, ids)
                }),
            ),
        )
        .when_some(wiz.notice.clone(), |el, notice| {
            el.child(
                div()
                    .debug_selector(|| "ob-notice".into())
                    .mt_2()
                    .text_xs()
                    .text_color(rgb(p.warning))
                    .child(notice),
            )
        })
        .child(
            div()
                .debug_selector(|| "ob-actions".into())
                .mt_4()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .debug_selector(|| "ob-continue".into())
                        .id(ElementId::Integer(continue_id))
                        .cursor_pointer()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .when(connected, |el| {
                            el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                        })
                        .when(!connected, |el| {
                            el.border_1()
                                .border_color(rgb(p.border))
                                .text_color(rgb(p.text3))
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.continue_from_connect(cx);
                        }))
                        .child(wiz.env.t(StringKey::ObContinue)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(if connected {
                            if wiz.any_syncing() {
                                wiz.env.t(StringKey::ObSyncNote).to_owned()
                            } else {
                                i18n::fmt(
                                    wiz.env.language,
                                    StringKey::ObNConnected,
                                    &[("n", &wiz.accounts.len().to_string())],
                                )
                            }
                        } else {
                            wiz.env.t(StringKey::ObNothingLeaves).to_owned()
                        }),
                ),
        )
}

/// One provider row: glyph, name, account info, sync status, connect button,
/// and the expanded form when the row is open.
fn render_provider_row(
    wiz: &OnboardingWizard,
    kind: FormKind,
    glyph: &str,
    name: &str,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let done = wiz.provider_connected(kind);
    let account = wiz.accounts.iter().find(|a| match kind {
        FormKind::Gmail => a.provider == AccountProvider::Gmail,
        FormKind::Microsoft => a.provider == AccountProvider::Microsoft,
        FormKind::Imap => matches!(a.provider, AccountProvider::Imap | AccountProvider::Proton),
    });
    let button_id = ids.get();
    ids.set(button_id + 1);
    let busy = wiz.busy == Some(kind);
    let status = match account {
        Some(a) if matches!(a.sync, SyncProgress::Connecting | SyncProgress::Syncing) => {
            format!(
                "● {}",
                i18n::fmt(
                    wiz.env.language,
                    StringKey::ObSyncingMails,
                    &[("n", &a.message_count.to_string())],
                )
            )
        }
        Some(a) => format!(
            "✓ {}",
            i18n::fmt(
                wiz.env.language,
                StringKey::MailCount,
                &[("n", &a.message_count.to_string())],
            )
        ),
        None if busy => "···".to_owned(),
        None => String::new(),
    };
    let mut row = div()
        .debug_selector(move || format!("ob-provider-{glyph}"))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.pane))
                .child(
                    div()
                        .flex_none()
                        .w(px(26.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(glyph.to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(name.to_owned()),
                        )
                        .when_some(
                            account.map(|a| format!("{} · {}", a.name, a.email)),
                            |el, info| {
                                el.child(div().text_xs().text_color(rgb(p.text3)).child(info))
                            },
                        ),
                )
                .child(div().text_xs().text_color(rgb(p.accent)).child(status))
                .child(
                    div()
                        .id(ElementId::Integer(button_id))
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .when(done, |el| {
                            el.border_1()
                                .border_color(rgb(p.border))
                                .text_color(rgb(p.text3))
                        })
                        .when(!done, |el| {
                            el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_form(kind, cx);
                        }))
                        .child(if done {
                            wiz.env.t(StringKey::ObConnected).to_owned()
                        } else if busy {
                            "···".to_owned()
                        } else {
                            wiz.env.t(StringKey::ObConnect).to_owned()
                        }),
                ),
        );
    if wiz.form == Some(kind) {
        row = row.child(render_connect_form(wiz, kind, cx, ids));
    }
    row
}

/// The expanded provider form (account name, IMAP host/port/password).
fn render_connect_form(
    wiz: &OnboardingWizard,
    kind: FormKind,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let submit_id = ids.get();
    ids.set(submit_id + 1);
    let note = match kind {
        FormKind::Microsoft => wiz.env.t(StringKey::MicrosoftBrowserNote),
        FormKind::Gmail => wiz.env.t(StringKey::AddGoogleNote),
        FormKind::Imap => wiz.env.t(StringKey::ImapNote),
    };
    let mut form = div()
        .debug_selector(|| "ob-form".into())
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .child(super::super::editable(
            input_box(
                &wiz.env,
                wiz.env.t(StringKey::AccountNamePh),
                &wiz.account_name,
                false,
                ids,
            ),
            &wiz.inputs[0],
            cx,
            |v| &mut v.account_name,
        ));
    if kind == FormKind::Imap {
        form = form
            .child(super::super::editable(
                input_box(
                    &wiz.env,
                    wiz.env.t(StringKey::ImapAddrPh),
                    &wiz.addr,
                    false,
                    ids,
                ),
                &wiz.inputs[1],
                cx,
                |v| &mut v.addr,
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(super::super::editable(
                        input_box(
                            &wiz.env,
                            wiz.env.t(StringKey::ImapHostPh),
                            &wiz.host,
                            false,
                            ids,
                        ),
                        &wiz.inputs[2],
                        cx,
                        |v| &mut v.host,
                    )))
                    .child(div().w(px(70.)).child(super::super::editable(
                        input_box(&wiz.env, "993", &wiz.port, false, ids),
                        &wiz.inputs[3],
                        cx,
                        |v| &mut v.port,
                    ))),
            )
            .child(super::super::editable(
                input_box(
                    &wiz.env,
                    wiz.env.t(StringKey::ImapPassPh),
                    &wiz.pass,
                    true,
                    ids,
                ),
                &wiz.inputs[4],
                cx,
                |v| &mut v.pass,
            ));
    }
    form = form
        .when_some(wiz.form_error.clone(), |el, error| {
            el.child(
                div()
                    .debug_selector(|| "ob-form-error".into())
                    .text_xs()
                    .text_color(rgb(p.danger))
                    .child(error),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .debug_selector(|| "ob-connect-submit".into())
                        .id(ElementId::Integer(submit_id))
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(p.accent))
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(p.on_accent))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_form(cx)))
                        .child(if wiz.busy.is_some() {
                            "···".to_owned()
                        } else {
                            wiz.env.t(StringKey::Connect).to_owned()
                        }),
                )
                .child(
                    div()
                        .id("ob-connect-close")
                        .debug_selector(|| "ob-connect-close".into())
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(rgb(p.text2))
                        .on_click(cx.listener(|this, _, _, cx| this.close_form(cx)))
                        .child(wiz.env.t(StringKey::Cancel)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(note.to_owned()),
                ),
        );
    form
}

/// The validated IMAP form emitted to the host. The password travels as
/// [`Zeroizing`]`<String>` and is zeroized on drop; the `Debug` impl redacts it.
#[derive(Clone, Eq, PartialEq)]
pub struct ImapConnectForm {
    pub account_name: String,
    pub email: String,
    pub password: Zeroizing<String>,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
}

impl std::fmt::Debug for ImapConnectForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapConnectForm")
            .field("account_name", &self.account_name)
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("imap_host", &self.imap_host)
            .field("imap_port", &self.imap_port)
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .finish()
    }
}

/// Step 2 logic: the connect forms (owned here with their rendering).
impl OnboardingWizard {
    pub fn open_form(&mut self, kind: FormKind, cx: &mut Context<Self>) {
        if self.provider_connected(kind) {
            return;
        }
        self.form = Some(kind);
        self.form_error = None;
        cx.notify();
    }

    pub fn has_open_form(&self) -> bool {
        self.form.is_some()
    }

    pub fn close_form(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.busy.take(),
            Some(FormKind::Gmail | FormKind::Microsoft)
        ) {
            cx.emit(OnboardingEvent::CancelOAuth);
        }
        self.form = None;
        self.form_error = None;
        cx.notify();
    }

    pub fn set_account_name(&mut self, name: &str, cx: &mut Context<Self>) {
        self.account_name = name.to_owned();
        cx.notify();
    }
    pub fn set_addr(&mut self, addr: &str, cx: &mut Context<Self>) {
        self.addr = addr.to_owned();
        cx.notify();
    }
    pub fn set_host(&mut self, host: &str, cx: &mut Context<Self>) {
        self.host = host.to_owned();
        cx.notify();
    }
    pub fn set_port(&mut self, port: &str, cx: &mut Context<Self>) {
        self.port = port.to_owned();
        cx.notify();
    }
    pub fn set_pass(&mut self, pass: &str, cx: &mut Context<Self>) {
        self.pass = Zeroizing::new(pass.to_owned());
        cx.notify();
    }

    /// Connect the expanded form: OAuth providers emit their browser flow,
    /// IMAP validates inline and emits the form.
    pub fn submit_form(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.form else { return };
        if self.busy.is_some() {
            return;
        }
        let account_name = self.account_name.trim().to_owned();
        if account_name.is_empty() {
            self.notice = Some(self.env.t(StringKey::ToastAccountNameRequired).to_owned());
            cx.notify();
            return;
        }
        match kind {
            FormKind::Gmail | FormKind::Microsoft => {
                let provider = match kind {
                    FormKind::Gmail => OAuthProvider::Gmail,
                    _ => OAuthProvider::Microsoft,
                };
                self.busy = Some(kind);
                cx.emit(OnboardingEvent::ConnectOAuth {
                    provider,
                    account_name,
                });
                cx.notify();
            }
            FormKind::Imap => match self.validate_imap(&account_name) {
                Ok(form) => {
                    self.busy = Some(kind);
                    cx.emit(OnboardingEvent::ConnectImap(form));
                    cx.notify();
                }
                Err(key) => {
                    self.notice = Some(self.env.t(key).to_owned());
                    cx.notify();
                }
            },
        }
    }

    /// Validates the IMAP fields (port of `connectForm`): address, host and
    /// password are required; loopback hosts (Proton Bridge) get their own
    /// port defaults instead of rigidly 993/587.
    fn validate_imap(&self, account_name: &str) -> Result<ImapConnectForm, StringKey> {
        let email = self.addr.trim();
        if EmailAddress::parse(email).is_err()
            || self.pass.is_empty()
            || self.host.trim().is_empty()
        {
            return Err(StringKey::ToastImapFields);
        }
        let host = self.host.trim().to_owned();
        let loopback = is_loopback_host(&host);
        let imap_port = self
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .unwrap_or(if loopback { 1143 } else { 993 });
        let smtp_host = if loopback {
            host.clone()
        } else {
            // smtp.* instead of imap.* — the common provider convention.
            match host.strip_prefix("imap.") {
                Some(rest) => format!("smtp.{rest}"),
                None => host.clone(),
            }
        };
        let smtp_port = if loopback { 1025 } else { 587 };
        Ok(ImapConnectForm {
            account_name: account_name.to_owned(),
            email: email.to_owned(),
            password: self.pass.clone(),
            imap_host: host,
            imap_port,
            smtp_host,
            smtp_port,
        })
    }

    /// The host connected an account: close the form and show the toast line.
    pub fn mark_connected(&mut self, account: OnboardingAccount, cx: &mut Context<Self>) {
        let email = account.email.clone();
        self.accounts.retain(|a| a.id != account.id);
        self.accounts.push(account);
        self.busy = None;
        self.form = None;
        self.account_name.clear();
        self.addr.clear();
        self.host.clear();
        self.port.clear();
        self.pass = Zeroizing::new(String::new());
        self.notice = Some(i18n::fmt(
            self.env.language,
            StringKey::ToastConnected,
            &[("addr", &email)],
        ));
        cx.notify();
    }

    pub fn mark_connect_failed(&mut self, message: &str, cx: &mut Context<Self>) {
        self.busy = None;
        self.form_error = Some(message.to_owned());
        cx.notify();
    }

    /// Step 2 continue: to the AI step when at least one account is connected.
    pub fn continue_from_connect(&mut self, cx: &mut Context<Self>) {
        if self.accounts.is_empty() {
            self.notice = Some(self.env.t(StringKey::ToastConnectOne).to_owned());
            cx.notify();
            return;
        }
        self.go_step(ObStep::Ai, cx);
    }
}
