//! The add-account dialog: a standalone
//! modal reusable from Settings → Accounts for Gmail/Microsoft (browser
//! OAuth — Ferripost never sees the password) and generic IMAP account addition
//! with host/port/SMTP/password, sync range, validation and a cancel-OAuth
//! button.
//!
//! The dialog emits events; the host performs the IPC and pushes results
//! back. Passwords travel as [`Zeroizing`]`<String>` and every `Debug` impl
//! redacts them. The native GPUI rendering lives in the [`render`] child
//! module (split out to keep every file well under the crate's 800-line
//! limit).

use ferripost_core::EmailAddress;
use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, actions};
use zeroize::Zeroizing;

use crate::composer::ComposerEnv;

actions!(ferripost, [AddAccountSubmit, AddAccountClose]);

mod render;

/// The account provider tabs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountKind {
    Gmail,
    Microsoft,
    Imap,
}

/// How far back the account syncs. `Default` lets the backend pick
/// (90 days list / 183 days search), `All` syncs everything.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncRange {
    Default,
    Days30,
    Days90,
    Days365,
    All,
}

impl SyncRange {
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Days30,
        Self::Days90,
        Self::Days365,
        Self::All,
    ];

    /// `None` = backend default, `Some(0)` = everything, otherwise days.
    pub fn days(self) -> Option<u32> {
        match self {
            Self::Default => None,
            Self::Days30 => Some(30),
            Self::Days90 => Some(90),
            Self::Days365 => Some(365),
            Self::All => Some(0),
        }
    }

    pub fn label_key(self) -> StringKey {
        match self {
            Self::Default => StringKey::AddSyncDefault,
            Self::Days30 => StringKey::AddSync30,
            Self::Days90 => StringKey::AddSync90,
            Self::Days365 => StringKey::AddSync365,
            Self::All => StringKey::AddSyncAll,
        }
    }
}

/// Validation failures of the IMAP form.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddAccountError {
    AccountNameRequired,
    EmailInvalid,
    PasswordRequired,
    HostRequired,
    PortInvalid,
}

impl AddAccountError {
    pub fn label_key(self) -> StringKey {
        match self {
            Self::AccountNameRequired => StringKey::ToastAccountNameRequired,
            Self::EmailInvalid
            | Self::PasswordRequired
            | Self::HostRequired
            | Self::PortInvalid => StringKey::ToastImapFields,
        }
    }
}

/// The validated IMAP form emitted to the host. The password travels as
/// [`Zeroizing`]`<String>`; the `Debug` impl redacts it.
#[derive(Clone, Eq, PartialEq)]
pub struct ImapAccountForm {
    pub account_name: String,
    pub email: String,
    pub password: Zeroizing<String>,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub sync_days: Option<u32>,
}

impl std::fmt::Debug for ImapAccountForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapAccountForm")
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

/// Validates the IMAP fields (port of the dialog's submit gating).
#[allow(clippy::too_many_arguments)]
pub fn validate_imap_form(
    account_name: &str,
    email: &str,
    password: &str,
    imap_host: &str,
    imap_port: &str,
    smtp_host: &str,
    smtp_port: &str,
    sync_days: Option<u32>,
) -> Result<ImapAccountForm, AddAccountError> {
    let account_name = account_name.trim();
    if account_name.is_empty() {
        return Err(AddAccountError::AccountNameRequired);
    }
    let email = email.trim();
    if EmailAddress::parse(email).is_err() {
        return Err(AddAccountError::EmailInvalid);
    }
    if password.is_empty() {
        return Err(AddAccountError::PasswordRequired);
    }
    let imap_host = imap_host.trim();
    if imap_host.is_empty() {
        return Err(AddAccountError::HostRequired);
    }
    let smtp_host = smtp_host.trim();
    if smtp_host.is_empty() {
        return Err(AddAccountError::HostRequired);
    }
    let parse_port = |raw: &str| {
        raw.trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or(AddAccountError::PortInvalid)
    };
    Ok(ImapAccountForm {
        account_name: account_name.to_owned(),
        email: email.to_owned(),
        password: Zeroizing::new(password.to_owned()),
        imap_host: imap_host.to_owned(),
        imap_port: parse_port(imap_port)?,
        smtp_host: smtp_host.to_owned(),
        smtp_port: parse_port(smtp_port)?,
        sync_days,
    })
}

/// Events the dialog emits to its host.
#[derive(Clone, Eq, PartialEq)]
pub enum AddAccountEvent {
    /// Gmail/Microsoft: open the browser OAuth flow.
    StartOAuth {
        kind: AccountKind,
        account_name: String,
        sync_days: Option<u32>,
    },
    /// The cancel-OAuth button while the browser flow waits.
    CancelOAuth,
    /// IMAP: connect with the validated form.
    SubmitImap(ImapAccountForm),
    /// Close the dialog.
    Close,
}

impl std::fmt::Debug for AddAccountEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StartOAuth {
                kind,
                account_name,
                sync_days,
            } => f
                .debug_struct("StartOAuth")
                .field("kind", kind)
                .field("account_name", account_name)
                .field("sync_days", sync_days)
                .finish(),
            Self::CancelOAuth => f.write_str("CancelOAuth"),
            Self::SubmitImap(form) => f.debug_tuple("SubmitImap").field(form).finish(),
            Self::Close => f.write_str("Close"),
        }
    }
}

impl gpui::EventEmitter<AddAccountEvent> for AddAccountDialog {}

pub struct AddAccountDialog {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    inputs: [FocusHandle; 7],
    /// The field Tab moves to next (`cycle_focus`).
    tab_index: usize,
    open: bool,
    provider: AccountKind,
    account_name: String,
    email: String,
    password: Zeroizing<String>,
    imap_host: String,
    imap_port: String,
    smtp_host: String,
    smtp_port: String,
    sync_range: SyncRange,
    busy: bool,
    error: Option<String>,
}

impl AddAccountDialog {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        cx.bind_keys([
            gpui::KeyBinding::new("enter", AddAccountSubmit, None),
            gpui::KeyBinding::new("escape", AddAccountClose, None),
        ]);
        Self {
            env,
            focus: cx.focus_handle(),
            inputs: std::array::from_fn(|_| cx.focus_handle()),
            tab_index: 0,
            open: false,
            provider: AccountKind::Gmail,
            account_name: String::new(),
            email: String::new(),
            password: Zeroizing::new(String::new()),
            imap_host: String::new(),
            imap_port: "993".to_owned(),
            smtp_host: String::new(),
            smtp_port: "465".to_owned(),
            sync_range: SyncRange::Default,
            busy: false,
            error: None,
        }
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn provider(&self) -> AccountKind {
        self.provider
    }
    pub fn busy(&self) -> bool {
        self.busy
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn sync_range(&self) -> SyncRange {
        self.sync_range
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        cx.notify();
    }

    /// Close and reset every field — the password is zeroized on replace.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.account_name.clear();
        self.email.clear();
        self.password = Zeroizing::new(String::new());
        self.imap_host.clear();
        self.imap_port = "993".to_owned();
        self.smtp_host.clear();
        self.smtp_port = "465".to_owned();
        self.sync_range = SyncRange::Default;
        self.busy = false;
        self.error = None;
        cx.emit(AddAccountEvent::Close);
        cx.notify();
    }

    pub fn set_provider(&mut self, provider: AccountKind, cx: &mut Context<Self>) {
        self.provider = provider;
        self.tab_index = 0;
        self.error = None;
        cx.notify();
    }
    pub fn set_account_name(&mut self, name: &str, cx: &mut Context<Self>) {
        self.account_name = name.to_owned();
        cx.notify();
    }
    pub fn set_email(&mut self, email: &str, cx: &mut Context<Self>) {
        self.email = email.to_owned();
        cx.notify();
    }
    pub fn set_password(&mut self, password: &str, cx: &mut Context<Self>) {
        self.password = Zeroizing::new(password.to_owned());
        cx.notify();
    }
    pub fn set_imap_host(&mut self, host: &str, cx: &mut Context<Self>) {
        self.imap_host = host.to_owned();
        cx.notify();
    }
    pub fn set_imap_port(&mut self, port: &str, cx: &mut Context<Self>) {
        self.imap_port = port.to_owned();
        cx.notify();
    }
    pub fn set_smtp_host(&mut self, host: &str, cx: &mut Context<Self>) {
        self.smtp_host = host.to_owned();
        cx.notify();
    }
    pub fn set_smtp_port(&mut self, port: &str, cx: &mut Context<Self>) {
        self.smtp_port = port.to_owned();
        cx.notify();
    }
    pub fn set_sync_range(&mut self, range: SyncRange, cx: &mut Context<Self>) {
        self.sync_range = range;
        cx.notify();
    }

    /// The host started/finished a flow.
    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error;
        cx.notify();
    }

    /// Submit: OAuth providers emit their browser flow, IMAP validates first.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.open || self.busy {
            return;
        }
        let account_name = self.account_name.trim().to_owned();
        match self.provider {
            AccountKind::Gmail | AccountKind::Microsoft => {
                if account_name.is_empty() {
                    self.error = Some(self.env.t(StringKey::ToastAccountNameRequired).to_owned());
                    cx.notify();
                    return;
                }
                self.busy = true;
                cx.emit(AddAccountEvent::StartOAuth {
                    kind: self.provider,
                    account_name,
                    sync_days: self.sync_range.days(),
                });
                cx.notify();
            }
            AccountKind::Imap => {
                match validate_imap_form(
                    &account_name,
                    &self.email,
                    &self.password,
                    &self.imap_host,
                    &self.imap_port,
                    &self.smtp_host,
                    &self.smtp_port,
                    self.sync_range.days(),
                ) {
                    Ok(form) => {
                        self.busy = true;
                        cx.emit(AddAccountEvent::SubmitImap(form));
                        cx.notify();
                    }
                    Err(error) => {
                        self.error = Some(self.env.t(error.label_key()).to_owned());
                        cx.notify();
                    }
                }
            }
        }
    }

    /// The cancel-OAuth button while the browser flow waits.
    pub fn cancel_oauth(&mut self, cx: &mut Context<Self>) {
        self.busy = false;
        cx.emit(AddAccountEvent::CancelOAuth);
        cx.notify();
    }

    /// Tab cycles the focus through the visible form fields (Shift+Tab runs
    /// backwards). OAuth providers show only the account-name field; the
    /// IMAP form shows all seven.
    pub(crate) fn cycle_focus(
        &mut self,
        backwards: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let count = match self.provider {
            AccountKind::Imap => self.inputs.len(),
            _ => 1,
        };
        self.tab_index = if backwards {
            (self.tab_index + count - 1) % count
        } else {
            (self.tab_index + 1) % count
        };
        window.focus(&self.inputs[self.tab_index]);
        cx.notify();
    }

    /// The host connected the account: close the dialog.
    pub fn mark_connected(&mut self, cx: &mut Context<Self>) {
        self.close(cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::{TestAppContext, VisualTestContext};

    fn collect(
        view: &gpui::Entity<AddAccountDialog>,
        cx: &mut VisualTestContext,
    ) -> (Rc<RefCell<Vec<AddAccountEvent>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &AddAccountEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    #[test]
    fn validation_rejects_bad_fields() {
        assert_eq!(
            validate_imap_form("", "a@b.c", "pw", "h", "993", "s", "465", None),
            Err(AddAccountError::AccountNameRequired)
        );
        assert_eq!(
            validate_imap_form("n", "not-an-email", "pw", "h", "993", "s", "465", None),
            Err(AddAccountError::EmailInvalid)
        );
        assert_eq!(
            validate_imap_form("n", "a@b.c", "", "h", "993", "s", "465", None),
            Err(AddAccountError::PasswordRequired)
        );
        assert_eq!(
            validate_imap_form("n", "a@b.c", "pw", "", "993", "s", "465", None),
            Err(AddAccountError::HostRequired)
        );
        assert_eq!(
            validate_imap_form("n", "a@b.c", "pw", "h", "abc", "s", "465", None),
            Err(AddAccountError::PortInvalid)
        );
        assert_eq!(
            validate_imap_form("n", "a@b.c", "pw", "h", "0", "s", "465", None),
            Err(AddAccountError::PortInvalid)
        );
        let form = validate_imap_form("n", "a@b.c", "pw", "h", "993", "s", "465", Some(30))
            .expect("valid form");
        assert_eq!(form.imap_port, 993);
        assert_eq!(form.smtp_port, 465);
        assert_eq!(form.sync_days, Some(30));
        assert_eq!(form.password.as_str(), "pw");
        // The Debug impl never prints the password.
        assert!(!format!("{form:?}").contains("pw"));
        assert_eq!(SyncRange::All.days(), Some(0));
        assert_eq!(SyncRange::Default.days(), None);
    }

    #[gpui::test]
    fn scrim_click_closes_and_tab_cycles_the_fields(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| AddAccountDialog::new(env, cx));
        let (events, _subscription) = collect(&view, cx);
        cx.run_until_parked();
        view.update(cx, |d, cx| {
            d.open(cx);
            d.set_provider(AccountKind::Imap, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("add-account-scrim").is_some());

        // Tab cycles through the IMAP fields, Shift+Tab runs backwards.
        let first = view.read_with(cx, |d, _| d.inputs[0].clone());
        let second = view.read_with(cx, |d, _| d.inputs[1].clone());
        cx.update(|window, _| window.focus(&first));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(second.is_focused(window)));
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(first.is_focused(window)));

        // Click outside the card closes the dialog.
        let scrim = cx.debug_bounds("add-account-scrim").expect("scrim");
        let corner = scrim.origin + gpui::point(gpui::px(8.), gpui::px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |d, _| d.is_open()));
        assert_eq!(events.borrow().last(), Some(&AddAccountEvent::Close));
    }

    #[gpui::test]
    fn dialog_validates_and_emits_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| AddAccountDialog::new(env, cx));
            let (events, _subscription) = collect(&view, cx);
            cx.run_until_parked();

            // Closed: no card.
            assert!(!view.read_with(cx, |d, _| d.is_open()));
            view.update(cx, |d, cx| d.open(cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("add-account-card").is_some());
            assert!(cx.debug_bounds("add-account-providers").is_some());
            assert!(cx.debug_bounds("add-account-sync").is_some());

            // OAuth: empty account name refuses; a name starts the flow.
            view.update(cx, |d, cx| d.submit(cx));
            cx.run_until_parked();
            assert!(events.borrow().is_empty());
            assert!(view.read_with(cx, |d, _| d.error().is_some()));
            view.update(cx, |d, cx| {
                d.set_account_name("Privat", cx);
                d.set_sync_range(SyncRange::Days30, cx);
                d.submit(cx);
            });
            cx.run_until_parked();
            assert_eq!(
                events.borrow().as_slice(),
                [AddAccountEvent::StartOAuth {
                    kind: AccountKind::Gmail,
                    account_name: "Privat".to_owned(),
                    sync_days: Some(30),
                }]
            );
            assert!(view.read_with(cx, |d, _| d.busy()));
            assert!(cx.debug_bounds("add-account-cancel-oauth").is_some());
            // Cancel OAuth stops the wait.
            view.update(cx, |d, cx| d.cancel_oauth(cx));
            cx.run_until_parked();
            assert_eq!(events.borrow().last(), Some(&AddAccountEvent::CancelOAuth));
            assert!(!view.read_with(cx, |d, _| d.busy()));

            // IMAP: invalid then valid.
            view.update(cx, |d, cx| {
                d.set_provider(AccountKind::Imap, cx);
                d.set_account_name("Arbeit", cx);
                d.set_email("user@example.com", cx);
                d.set_password("secret", cx);
                d.set_imap_host("imap.example.com", cx);
                d.set_smtp_host("smtp.example.com", cx);
                d.submit(cx);
            });
            cx.run_until_parked();
            {
                let captured = events.borrow();
                let Some(AddAccountEvent::SubmitImap(form)) = captured.last() else {
                    panic!("expected SubmitImap");
                };
                assert_eq!(form.imap_port, 993);
                assert_eq!(form.smtp_port, 465);
                assert_eq!(form.password.as_str(), "secret");
            }
            // Close resets every field including the password.
            view.update(cx, |d, cx| d.close(cx));
            cx.run_until_parked();
            assert!(!view.read_with(cx, |d, _| d.is_open()));
            assert_eq!(events.borrow().last(), Some(&AddAccountEvent::Close));
            view.update(cx, |d, cx| {
                d.open(cx);
                d.set_provider(AccountKind::Imap, cx);
                d.submit(cx);
            });
            cx.run_until_parked();
            // After the reset the IMAP form is invalid again (empty fields).
            assert!(view.read_with(cx, |d, _| d.error().is_some()));
        }
    }
}
