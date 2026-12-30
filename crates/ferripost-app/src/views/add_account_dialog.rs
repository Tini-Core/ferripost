//! The add-account dialog: a standalone
//! modal reusable from Settings → Accounts for Gmail/Microsoft (browser
//! OAuth — Ferripost never sees the password) and generic IMAP account addition
//! with host/port/SMTP/password, sync range and validation.
//!
//! The dialog emits events; the host performs the IPC and pushes results
//! back. Passwords travel as [`Zeroizing`]`<String>` and every `Debug` impl
//! redacts them. The native GPUI rendering lives in the [`render`] child
//! module (split out to keep every file well under the crate's 800-line
//! limit).

use ferripost_core::EmailAddress;
use ferripost_core::i18n::StringKey;
use ferripost_mail::server_lookup::MailServers;
use gpui::{Context, FocusHandle, actions};
use zeroize::Zeroizing;

use super::onboarding_wizard::ImapConnectForm;
use super::server_lookup::ServerLookup;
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
) -> Result<ImapConnectForm, AddAccountError> {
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
    Ok(ImapConnectForm {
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
    /// IMAP: connect with the validated form.
    SubmitImap(ImapConnectForm),
    /// IMAP: look for the servers of this address.
    FindServers(String),
    /// The dialog closed. A login that still waits for the browser ends.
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
            Self::SubmitImap(form) => f.debug_tuple("SubmitImap").field(form).finish(),
            Self::FindServers(_) => f.write_str("FindServers"),
            Self::Close => f.write_str("Close"),
        }
    }
}

impl gpui::EventEmitter<AddAccountEvent> for AddAccountDialog {}

pub struct AddAccountDialog {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    inputs: [FocusHandle; 7],
    open: bool,
    provider: AccountKind,
    account_name: String,
    email: String,
    password: Zeroizing<String>,
    imap_host: String,
    imap_port: String,
    smtp_host: String,
    smtp_port: String,
    lookup: ServerLookup,
    /// Looks for the servers when the address is typed.
    address_left: crate::ui_kit::BlurWatch,
    sync_range: SyncRange,
    /// The list of ranges is open.
    sync_open: bool,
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
            open: false,
            provider: AccountKind::Gmail,
            account_name: String::new(),
            email: String::new(),
            password: Zeroizing::new(String::new()),
            imap_host: String::new(),
            imap_port: "993".to_owned(),
            smtp_host: String::new(),
            smtp_port: "465".to_owned(),
            lookup: ServerLookup::default(),
            address_left: Default::default(),
            sync_range: SyncRange::Default,
            sync_open: false,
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
        self.clear_servers();
        self.lookup = ServerLookup::default();
        self.sync_range = SyncRange::Default;
        self.sync_open = false;
        self.busy = false;
        self.error = None;
        cx.emit(AddAccountEvent::Close);
        cx.notify();
    }

    fn clear_servers(&mut self) {
        self.imap_host.clear();
        self.imap_port = "993".to_owned();
        self.smtp_host.clear();
        self.smtp_port = "465".to_owned();
    }

    /// Looks for the servers of the typed address, unless the user typed a
    /// server already.
    fn look_up(&mut self, cx: &mut Context<Self>) {
        if !self.lookup.may_fill(&self.imap_host) {
            return;
        }
        let Some(address) = self.lookup.start(&self.email) else {
            return;
        };
        self.clear_servers();
        cx.emit(AddAccountEvent::FindServers(address));
        cx.notify();
    }

    /// The answer to [`AddAccountEvent::FindServers`]. The user sees the
    /// servers before the password goes there.
    pub fn servers_found(
        &mut self,
        address: &str,
        servers: Option<MailServers>,
        cx: &mut Context<Self>,
    ) {
        if let Some(found) = self.lookup.finish(address, servers)
            && self.imap_host.trim().is_empty()
            && self.smtp_host.trim().is_empty()
        {
            self.imap_host = found.imap.host.clone();
            self.imap_port = found.imap.port.to_string();
            self.smtp_host = found.smtp.host.clone();
            self.smtp_port = found.smtp.port.to_string();
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_provider(&mut self, provider: AccountKind, cx: &mut Context<Self>) {
        self.provider = provider;
        self.sync_open = false;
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
    pub fn set_smtp_host(&mut self, host: &str, cx: &mut Context<Self>) {
        self.smtp_host = host.to_owned();
        cx.notify();
    }
    pub fn set_sync_range(&mut self, range: SyncRange, cx: &mut Context<Self>) {
        self.sync_range = range;
        self.sync_open = false;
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
                self.look_up(cx);
                if self.imap_host.trim().is_empty() && self.lookup.searching() {
                    return;
                }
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
        let fields = &self.inputs[..count];
        let next = match fields.iter().position(|field| field.is_focused(window)) {
            Some(i) if backwards => (i + count - 1) % count,
            Some(i) => (i + 1) % count,
            None => 0,
        };
        window.focus(&fields[next], cx);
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
        cx.update(|window, cx| window.focus(&first, cx));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(second.is_focused(window)));
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        cx.update(|window, _| assert!(first.is_focused(window)));

        // Tab goes on from the field that was clicked.
        let host = cx.debug_bounds("add-account-field-3").expect("server");
        cx.simulate_click(host.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let port = view.read_with(cx, |d, _| d.inputs[4].clone());
        cx.update(|window, _| assert!(port.is_focused(window)));

        // The range is picked from the list.
        for selector in ["add-account-sync", "add-account-sync-3"] {
            let area = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(area.center(), gpui::Modifiers::default());
            cx.run_until_parked();
        }
        assert_eq!(
            view.read_with(cx, |d, _| d.sync_range()),
            SyncRange::Days365
        );

        // Click outside the card closes the dialog.
        let scrim = cx.debug_bounds("add-account-scrim").expect("scrim");
        let corner = scrim.origin + gpui::point(gpui::px(8.), gpui::px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |d, _| d.is_open()));
        assert_eq!(events.borrow().last(), Some(&AddAccountEvent::Close));
    }

    #[gpui::test]
    fn the_address_fills_in_all_servers(cx: &mut TestAppContext) {
        use ferripost_mail::server_lookup::MailServer;
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| AddAccountDialog::new(env, cx));
        let (events, _subscription) = collect(&view, cx);
        view.update(cx, |d, cx| {
            d.open(cx);
            d.set_provider(AccountKind::Imap, cx);
        });
        cx.run_until_parked();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let address = cx.debug_bounds("add-account-field-1").expect("address");
        cx.simulate_click(address.center(), gpui::Modifiers::default());
        cx.simulate_input("lena@example.com");
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let asked = AddAccountEvent::FindServers("lena@example.com".to_owned());
        assert_eq!(events.borrow().as_slice(), [asked]);

        let server = |host: &str, port| MailServer {
            host: host.to_owned(),
            port,
        };
        let found = MailServers {
            imap: server("imap.example.com", 143),
            smtp: server("smtp.example.com", 587),
            check_domain: None,
        };
        view.update(cx, |d, cx| {
            d.servers_found("lena@example.com", Some(found), cx);
            d.set_account_name("Arbeit", cx);
            d.set_password("secret", cx);
            d.submit(cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("add-account-servers").is_some());
        let events = events.borrow();
        let Some(AddAccountEvent::SubmitImap(form)) = events.last() else {
            panic!("expected SubmitImap");
        };
        assert_eq!(
            (form.imap_host.as_str(), form.imap_port),
            ("imap.example.com", 143)
        );
        assert_eq!(
            (form.smtp_host.as_str(), form.smtp_port),
            ("smtp.example.com", 587)
        );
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
            // Cancel stops the wait and closes the dialog.
            let cancel = cx.debug_bounds("add-account-cancel").expect("cancel");
            cx.simulate_click(cancel.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(events.borrow().last(), Some(&AddAccountEvent::Close));
            assert!(!view.read_with(cx, |d, _| d.busy() || d.is_open()));
            view.update(cx, |d, cx| d.open(cx));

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
