//! Steps 1 and 2 of the onboarding wizard: the welcome with Ferris and the
//! mail accounts with their inline forms and live sync counts.

use std::time::Duration;

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{EmailAddress, is_loopback_host};
use ferripost_mail::server_lookup::{MailServer, MailServers};
use gpui::{
    Animation, AnimationExt as _, Context, Div, FontWeight, KeyDownEvent, Window, div, ease_in_out,
    prelude::*, px, relative, rgb,
};
use zeroize::Zeroizing;

use super::super::onboarding::ObStep;
use super::{
    AccountProvider, Field, FormKind, OAuthProvider, OnboardingAccount, OnboardingEvent,
    OnboardingWizard, ServerLookup, SyncProgress,
};
use crate::icons::{FerrisPose, ferris_animated};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;

impl FormKind {
    fn matches(self, provider: AccountProvider) -> bool {
        match self {
            Self::Gmail => provider == AccountProvider::Gmail,
            Self::Microsoft => provider == AccountProvider::Microsoft,
            Self::Imap => matches!(provider, AccountProvider::Imap | AccountProvider::Proton),
        }
    }
}

/// How the steps look.
impl OnboardingWizard {
    pub(super) fn render_welcome(&self, cx: &Context<Self>) -> (Div, Div) {
        let p = self.env.palette();
        let body = div()
            .debug_selector(|| "ob-welcome".into())
            .flex()
            .flex_col()
            .flex_none()
            .child(div().flex().justify_center().child(ferris_animated(
                "ob-ferris",
                FerrisPose::Awake,
                96.,
                rgb(p.ferris),
            )))
            .child(
                div()
                    .mt(px(36.))
                    .text_size(gpui::rems(34. / 16.))
                    .line_tight()
                    .italic()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Ferripost"),
            )
            .child(
                div()
                    .mt(px(6.))
                    .fs_sm()
                    .line_tight()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ObTagline)),
            )
            .child(
                div()
                    .mt(px(22.))
                    .max_w(px(460.))
                    .fs_lg()
                    .line_height(relative(1.7))
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ObIntro)),
            );
        let connect = self
            .next_button("ob-connect-cta", self.env.t(StringKey::ObConnectCta), true)
            .on_click(cx.listener(|this, _, _, cx| this.go_step(ObStep::Connect, cx)));
        let skip = self
            .link("ob-skip", self.env.t(StringKey::ObSkip), p.text3)
            .on_click(cx.listener(|this, _, _, cx| this.finish(cx)));
        (body, div().pt(px(30.)).child(connect).child(skip))
    }

    pub(super) fn render_connect(&self, cx: &Context<Self>) -> (Div, Div) {
        let providers = [
            (FormKind::Gmail, "G", "Google Mail"),
            (FormKind::Microsoft, "O", "Outlook / Hotmail"),
            (FormKind::Imap, "I", "IMAP"),
        ];
        let mut list = div()
            .mt(px(22.))
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .gap(px(10.));
        for (kind, glyph, name) in providers {
            list = list.child(self.render_provider(kind, glyph, name, cx));
            if self.form == Some(kind) {
                list = list.child(self.render_form(kind, cx));
            }
        }
        let body = div()
            .debug_selector(|| "ob-connect".into())
            .flex()
            .flex_col()
            .flex_none()
            .child(self.heading(
                StringKey::ObStep2,
                StringKey::ObConnectHead,
                StringKey::ObConnectSub,
            ))
            .child(list);
        let count = self.accounts.len();
        let note = if count == 0 {
            self.env.t(StringKey::ObNothingLeaves).to_owned()
        } else if self.any_syncing() {
            self.env.t(StringKey::ObSyncNote).to_owned()
        } else {
            let n = count.to_string();
            i18n::fmt(self.env.language, StringKey::ObNConnected, &[("n", &n)])
        };
        let next = self
            .next_button("ob-continue", self.env.t(StringKey::ObContinue), count > 0)
            .on_click(cx.listener(|this, _, _, cx| this.continue_from_connect(cx)));
        (
            body,
            div().pt(px(24.)).child(next).child(self.footnote(note)),
        )
    }

    /// The first sync of an account, or its mails.
    fn render_progress(&self, account: &OnboardingAccount) -> Div {
        let p = self.env.palette();
        let count = crate::settings_ui::grouped(self.env.language, account.message_count);
        let line = div().flex().items_center().gap(px(6.));
        let syncing = matches!(
            account.sync,
            SyncProgress::Connecting | SyncProgress::Syncing
        );
        if !syncing {
            let text = i18n::fmt(self.env.language, StringKey::MailCount, &[("n", &count)]);
            return line.child(format!("✓ {text}"));
        }
        let dot = div().flex_none().size(px(7.)).bg(rgb(p.accent));
        let pulse = Animation::new(Duration::from_millis(1150))
            .repeat()
            .with_easing(ease_in_out);
        line.child(dot.with_animation("ob-sync-dot", pulse, |el, at| {
            el.opacity(1. - 0.65 * (1. - (2. * at - 1.).abs()))
        }))
        .child(i18n::fmt(
            self.env.language,
            StringKey::ObSyncingMails,
            &[("n", &count)],
        ))
    }

    fn render_provider(
        &self,
        kind: FormKind,
        glyph: &'static str,
        name: &'static str,
        cx: &Context<Self>,
    ) -> Div {
        let p = self.env.palette();
        let mut accounts = self
            .accounts
            .iter()
            .filter(|a| kind.matches(a.provider))
            .peekable();
        let id = match kind {
            FormKind::Gmail => "ob-open-gmail",
            FormKind::Microsoft => "ob-open-microsoft",
            FormKind::Imap => "ob-open-imap",
        };
        let first = accounts.peek().is_none();
        let label = match (self.busy == Some(kind), first) {
            (true, _) => "···",
            (false, true) => self.env.t(StringKey::ObConnect),
            (false, false) => self.env.t(StringKey::ObAddAnother),
        };
        let button =
            self.button(id, label, first)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_form(kind, cx);
                    window.focus(this.field(Field::AccountName), cx);
                }));
        let header = div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(glyph),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .fs_base()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .child(name),
            )
            .child(button.px(px(12.)).py(px(5.)));
        self.frame(false)
            .debug_selector(move || format!("ob-provider-{glyph}"))
            .gap(px(6.))
            .px(px(14.))
            .py(px(12.))
            .child(header)
            .children(accounts.map(|account| self.render_account(account)))
    }

    /// A connected account below its provider.
    fn render_account(&self, account: &OnboardingAccount) -> Div {
        let p = self.env.palette();
        let id = account.id;
        div()
            .debug_selector(move || format!("ob-account-{id}"))
            .flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            // In line with the name of the provider.
            .pl(px(38.))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .fs_sm()
                    .line_height(relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(one_line(format!("{} · {}", account.name, account.email))),
            )
            .child(
                div()
                    .flex_none()
                    .fs_xs()
                    .text_color(rgb(p.accent))
                    .child(self.render_progress(account)),
            )
    }

    /// The form below a provider: a name for the account, for IMAP also the
    /// server and the password.
    fn render_form(&self, kind: FormKind, cx: &Context<Self>) -> Div {
        let note = self.env.t(match kind {
            FormKind::Microsoft => StringKey::MicrosoftBrowserNote,
            FormKind::Gmail => StringKey::AddGoogleNote,
            FormKind::Imap => StringKey::ImapNote,
        });
        let placeholder = |key| self.env.t(key);
        let name = self.text_box(
            Field::AccountName,
            &self.account_name,
            placeholder(StringKey::AccountNamePh),
            cx,
            |this, text| this.account_name = text.chars().take(40).collect(),
        );
        let imap = (kind == FormKind::Imap).then(|| {
            let address = self.text_box(
                Field::Address,
                &self.addr,
                placeholder(StringKey::ImapAddrPh),
                cx,
                |this, text| this.addr = text.to_owned(),
            );
            let host = self.text_box(
                Field::Host,
                &self.host,
                placeholder(StringKey::ImapHostPh),
                cx,
                |this, text| this.host = text.to_owned(),
            );
            let port = self.text_box(Field::Port, &self.port, "993", cx, |this, text| {
                this.port = text.to_owned();
            });
            let password = self.secret_box(
                Field::Password,
                &self.pass,
                placeholder(StringKey::ImapPassPh),
                cx,
                |this| &mut this.pass,
            );
            [
                address.into_any_element(),
                password.into_any_element(),
                div()
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(host))
                    .child(div().flex_none().w(px(70.)).child(port))
                    .into_any_element(),
            ]
        });
        let submit = if self.busy.is_some() {
            "···"
        } else {
            self.env.t(StringKey::Connect)
        };
        self.frame(true)
            .debug_selector(|| "ob-form".into())
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" {
                    this.cycle_fields(kind, event.keystroke.modifiers.shift, window, cx);
                    cx.stop_propagation();
                }
            }))
            .gap(px(8.))
            .p(px(14.))
            .child(name)
            .children(imap.into_iter().flatten())
            .children(
                (kind == FormKind::Imap)
                    .then(|| self.render_lookup())
                    .flatten(),
            )
            .children(self.connect_error.clone().map(|error| {
                self.note(error)
                    .debug_selector(|| "ob-connect-error".into())
                    .text_color(rgb(self.env.palette().danger))
            }))
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        self.button("ob-connect-submit", submit, true)
                            .px(px(12.))
                            .py(px(5.))
                            .on_click(cx.listener(|this, _, _, cx| this.submit_form(cx))),
                    )
                    .child(
                        self.look()
                            .text_button("ob-connect-close", self.env.t(StringKey::Cancel))
                            .on_click(cx.listener(|this, _, _, cx| this.close_form(cx))),
                    )
                    .child(self.footnote(note).flex_1().line_height(relative(1.4))),
            )
    }
}

impl OnboardingWizard {
    /// What the lookup of the servers found.
    fn render_lookup(&self) -> Option<Div> {
        let p = self.env.palette();
        let (line, warning) = self.lookup.line(self.env.language, &self.host)?;
        let color = if warning { p.warning } else { p.text2 };
        let note = self.note(line).text_color(rgb(color));
        Some(note.debug_selector(|| "ob-servers".into()))
    }

    /// Tab goes through the fields of the open form.
    fn cycle_fields(
        &self,
        kind: FormKind,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields: &[Field] = match kind {
            FormKind::Imap => &[
                Field::AccountName,
                Field::Address,
                Field::Password,
                Field::Host,
                Field::Port,
            ],
            FormKind::Gmail | FormKind::Microsoft => &[Field::AccountName],
        };
        let count = fields.len();
        let current = fields
            .iter()
            .position(|f| self.field(*f).is_focused(window));
        let next = match current {
            Some(i) if backwards => (i + count - 1) % count,
            Some(i) => (i + 1) % count,
            None => 0,
        };
        window.focus(self.field(fields[next]), cx);
        cx.notify();
    }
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
    /// `None` for the usual range, 0 for everything.
    pub sync_days: Option<u32>,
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
            .field("sync_days", &self.sync_days)
            .finish()
    }
}

/// Step 2 logic: the connect forms (owned here with their rendering).
impl OnboardingWizard {
    pub fn open_form(&mut self, kind: FormKind, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.form = Some(kind);
        self.connect_error = None;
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

    /// Looks for the servers of the typed address, unless the user typed a
    /// server already.
    pub(super) fn look_up(&mut self, cx: &mut Context<Self>) {
        if !self.lookup.may_fill(&self.host) {
            return;
        }
        let Some(address) = self.lookup.start(&self.addr) else {
            return;
        };
        self.host.clear();
        self.port.clear();
        cx.emit(OnboardingEvent::FindServers(address));
        cx.notify();
    }

    /// The answer to [`OnboardingEvent::FindServers`]. The user sees the
    /// servers before the password goes there.
    pub fn servers_found(
        &mut self,
        address: &str,
        servers: Option<MailServers>,
        cx: &mut Context<Self>,
    ) {
        if let Some(found) = self.lookup.finish(address, servers)
            && self.host.trim().is_empty()
        {
            self.host = found.imap.host.clone();
            self.port = found.imap.port.to_string();
        }
        cx.notify();
    }

    /// Connect the expanded form: OAuth providers emit their browser flow,
    /// IMAP validates inline and emits the form.
    pub fn submit_form(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.form else { return };
        if self.busy.is_some() {
            return;
        }
        self.connect_error = None;
        let account_name = self.account_name.trim().to_owned();
        if account_name.is_empty() {
            self.notify_user(StringKey::ToastAccountNameRequired, cx);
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
            FormKind::Imap if self.waits_for_servers(cx) => {}
            FormKind::Imap => match self.validate_imap(&account_name) {
                Ok(form) => {
                    self.busy = Some(kind);
                    cx.emit(OnboardingEvent::ConnectImap(form));
                    cx.notify();
                }
                Err(key) => self.notify_user(key, cx),
            },
        }
    }

    /// No server is there yet, but the lookup may still find it.
    fn waits_for_servers(&mut self, cx: &mut Context<Self>) -> bool {
        self.look_up(cx);
        self.host.trim().is_empty() && self.lookup.searching()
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
        let found = self.lookup.found().filter(|found| found.imap.host == host);
        let smtp = if let Some(found) = found {
            found.smtp.clone()
        } else if loopback {
            MailServer {
                host: host.clone(),
                port: 1025,
            }
        } else {
            // smtp.* instead of imap.* — the common provider convention.
            let host = match host.strip_prefix("imap.") {
                Some(rest) => format!("smtp.{rest}"),
                None => host.clone(),
            };
            MailServer { host, port: 587 }
        };
        Ok(ImapConnectForm {
            account_name: account_name.to_owned(),
            email: email.to_owned(),
            password: self.pass.clone(),
            imap_host: host,
            imap_port,
            smtp_host: smtp.host,
            smtp_port: smtp.port,
            sync_days: None,
        })
    }

    /// The host connected an account and listed it: close the form.
    pub fn mark_connected(&mut self, id: i64, cx: &mut Context<Self>) {
        let account = self.accounts.iter().find(|a| a.id == id);
        let email = account.map(|a| a.email.clone()).unwrap_or_default();
        self.busy = None;
        self.form = None;
        self.account_name.clear();
        self.addr.clear();
        self.host.clear();
        self.port.clear();
        self.pass = Zeroizing::new(String::new());
        self.lookup = ServerLookup::default();
        cx.emit(OnboardingEvent::Notice(i18n::fmt(
            self.env.language,
            StringKey::ToastConnected,
            &[("addr", &email)],
        )));
        cx.notify();
    }

    pub fn mark_connect_failed(&mut self, message: &str, cx: &mut Context<Self>) {
        self.busy = None;
        self.connect_error = Some(message.to_owned());
        cx.notify();
    }

    /// Step 2 continue: to the AI step when at least one account is connected.
    pub fn continue_from_connect(&mut self, cx: &mut Context<Self>) {
        if self.accounts.is_empty() {
            self.notify_user(StringKey::ToastConnectOne, cx);
            return;
        }
        self.go_step(ObStep::Ai, cx);
    }
}
