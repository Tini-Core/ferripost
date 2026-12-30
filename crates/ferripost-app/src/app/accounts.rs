//! Account provisioning wiring: the onboarding wizard and the add-account
//! dialog create real accounts in the shared SQLCipher database (password in
//! the vault, never in the DB), and Settings → Accounts disconnects one
//! atomically (vault secrets removed, FTS5/vec0 cleaned explicitly).
//!
//! Vault labels:
//! `account:<id>:password` for the IMAP/SMTP password; the OAuth labels are
//! removed on disconnect so no token survives the account row.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent, SettingsKey, UserFacingError};
use ferripost_db::DbError;
use ferripost_db::repos::{self, CredentialType, NewAccount, Provider};
use ferripost_mail::server_lookup::MailServers;
use gpui::Context;
use zeroize::Zeroizing;

use super::services::LiveAppServices;
use crate::settings_ui::{AccountEntry, SyncState};
use crate::shell::Shell;
use crate::views::{
    AccountProvider, AddAccountEvent, ImapConnectForm, OnboardingAccount, OnboardingEvent,
    SyncProgress,
};

/// Vault label of an account's IMAP/SMTP password (`accountSecretKey`).
pub(crate) fn password_label(account_id: i64) -> String {
    format!("account:{account_id}:password")
}

/// Vault label of an account's OAuth refresh token (removed on disconnect).
pub(crate) fn oauth_refresh_label(account_id: i64) -> String {
    format!("account:{account_id}:oauth_refresh")
}

/// Vault label of an account's OAuth access token (removed on disconnect).
pub(crate) fn oauth_access_label(account_id: i64) -> String {
    format!("account:{account_id}:oauth_access")
}
/// Creates the account row and stores the password in the vault. A vault
/// failure after the insert removes the row again — no account without its
/// credential.
pub(crate) fn create_imap_account(
    services: &crate::app::services::LiveAppServices,
    form: &ImapConnectForm,
) -> Result<i64, DbError> {
    let new = NewAccount {
        email: form.email.clone(),
        account_name: form.account_name.clone(),
        display_name: None,
        provider: Provider::Imap,
        credential_type: CredentialType::Password,
        imap_host: form.imap_host.clone(),
        imap_port: i64::from(form.imap_port),
        smtp_host: form.smtp_host.clone(),
        smtp_port: i64::from(form.smtp_port),
        tls_fingerprint256: None,
        ai_enabled: true,
        color: None,
        signature: None,
        sync_days: form.sync_days.map(i64::from),
        created_at: chrono::Local::now().timestamp_millis(),
    };
    let account_id = services.db().write(|tx| repos::insert_account(tx, &new))?;
    let secret = Zeroizing::new(form.password.as_bytes().to_vec());
    if let Err(refused) = services.vault().put(&password_label(account_id), secret) {
        let _ = services
            .db()
            .write(|tx| repos::delete_account(tx, account_id));
        return Err(refused.into());
    }
    Ok(account_id)
}

/// Reloads the shell's account list from the DB and pushes it into the
/// onboarding wizard, compose picker and settings accounts page.
pub(crate) fn reload_accounts(shell: &mut Shell, cx: &mut Context<Shell>) {
    // Unknown is not the same as none: the accounts on screen stay.
    let read = shell.services.db().read(|conn| {
        Ok((
            repos::list_accounts(conn)?,
            repos::list_sender_addresses(conn)?,
        ))
    });
    let Ok((accounts, sender_addresses)) = read else {
        shell.read_failed(cx);
        return;
    };
    let language = shell.state.read(cx).language;
    let entries = account_entries(&shell.services, &accounts, &sender_addresses, language);
    let onboarding: Vec<OnboardingAccount> = accounts
        .iter()
        .zip(&entries)
        .map(|(a, entry)| OnboardingAccount {
            id: a.id,
            name: a.account_name.clone(),
            email: a.email.clone(),
            provider: match a.provider {
                Provider::Gmail => AccountProvider::Gmail,
                Provider::Microsoft => AccountProvider::Microsoft,
                Provider::Proton => AccountProvider::Proton,
                Provider::Imap => AccountProvider::Imap,
            },
            sync: if entry.sync_state == SyncState::Syncing {
                SyncProgress::Syncing
            } else {
                SyncProgress::Ready
            },
            message_count: entry.message_count,
        })
        .collect();
    let senders = super::senders::composer_senders(&accounts, &sender_addresses);
    shell
        .compose_sheet
        .read(cx)
        .from_picker()
        .update(cx, |picker, cx| picker.set_accounts(senders, cx));
    shell.accounts = accounts;
    shell.sender_addresses = sender_addresses;
    shell.update_reply_senders(cx);
    shell
        .onboarding
        .update(cx, |w, cx| w.set_accounts(onboarding, cx));
    shell.settings.update(cx, |s, cx| {
        s.state.accounts = entries;
        cx.notify();
    });
    cx.notify();
}

/// The accounts as the settings page shows them.
pub(super) fn account_entries(
    services: &LiveAppServices,
    accounts: &[repos::AccountRecord],
    sender_addresses: &[repos::SenderAddress],
    language: ferripost_core::Language,
) -> Vec<AccountEntry> {
    let counts = services
        .db()
        .read(repos::message_counts_by_account)
        .unwrap_or_default();
    accounts
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let (sync_state, error) = services.mail_sync.shown(a.id, language);
            AccountEntry {
                id: a.id.unsigned_abs(),
                name: a.account_name.clone(),
                email: a.email.clone(),
                color: crate::calendar_ui::calendar_color(a.color.as_deref(), i),
                sync_state,
                error,
                message_count: counts.get(&a.id).copied().unwrap_or(0),
                signature: a.signature.clone().unwrap_or_default(),
                sync_days: a.sync_days.and_then(|d| d.try_into().ok()),
                oauth: matches!(
                    a.credential_type,
                    CredentialType::OauthGoogle | CredentialType::OauthMs
                ),
                sender_name: a.display_name.clone().unwrap_or_default(),
                senders: sender_addresses
                    .iter()
                    .filter(|sender| sender.account_id == a.id)
                    .cloned()
                    .collect(),
                login: accounts
                    .iter()
                    .find(|login| a.shared.is_some() && login.id == a.login_id())
                    .map(|login| login.email.clone()),
                shared_offer: super::shared_mailboxes::offer(a),
                opens: accounts
                    .iter()
                    .filter(|other| other.shared.is_some() && other.login_id() == a.id)
                    .map(|other| other.email.clone())
                    .collect(),
                away: super::away::offer(a),
                away_days: super::away::stored_days(services, a),
            }
        })
        .collect()
}

/// Publishes `AccountChanged` for the account id when it is a valid row id.
pub(super) fn publish_account_changed(shell: &Shell, account_id: i64) {
    if let Ok(id) = ferripost_core::AccountId::try_from(account_id) {
        shell
            .services
            .events()
            .publish(AppEvent::AccountChanged(id));
    }
}

/// Providers show app passwords in groups of four letters, and copying them
/// brings the spaces along.
pub(super) fn without_spaces(password: &str) -> Zeroizing<String> {
    let joined: Zeroizing<String> = Zeroizing::new(password.split_whitespace().collect());
    let app_password = joined.len() == 16 && joined.chars().all(|c| c.is_ascii_lowercase());
    if app_password {
        joined
    } else {
        Zeroizing::new(password.to_owned())
    }
}

/// Signs in once, so that a wrong password shows up before the account exists.
async fn check_login(form: &ImapConnectForm) -> Result<(), UserFacingError> {
    use ferripost_mail::imap::{
        IMAP_CONNECT_TIMEOUT, IMAP_IO_TIMEOUT, ImapAuth, ImapSession as _, LoopbackPinning,
        WireImapConfig, WireImapSession, probe_loopback_tls_mode, sign_in_rejected,
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let (host, port) = (form.imap_host.as_str(), form.imap_port);
    // A bridge on this machine has its own certificate. The account pins it
    // with its first sync.
    let loopback_pinning = ferripost_core::is_loopback_host(host).then(|| LoopbackPinning {
        pin_store: std::sync::Arc::new(ferripost_mail::loopback_tls::MemoryPinStore::default()),
        account_id: 0,
    });
    let session = WireImapSession::new(WireImapConfig {
        host: host.to_owned(),
        port,
        tls_mode: probe_loopback_tls_mode(host, port, IMAP_CONNECT_TIMEOUT, &cancel).await,
        auth: ImapAuth::Password {
            user: form.email.clone(),
            password: form.password.clone(),
        },
        loopback_pinning,
        connect_timeout: IMAP_CONNECT_TIMEOUT,
        io_timeout: IMAP_IO_TIMEOUT,
        max_literal_bytes: 64 * 1024 * 1024,
    });
    match session.list_folders(&cancel).await {
        Ok(_) => Ok(()),
        Err(error) if error == sign_in_rejected() => Err(both(StringKey::AccountSignInFailed)),
        Err(_) => Err(both(StringKey::AccountServerFailed)),
    }
}

pub(super) fn both(key: StringKey) -> UserFacingError {
    use ferripost_core::Language;
    UserFacingError {
        de: t(Language::De, key).to_owned(),
        en: t(Language::En, key).to_owned(),
    }
}

/// Why the database did not take a new account.
pub(super) fn not_added(error: &DbError) -> UserFacingError {
    both(match error {
        DbError::NameTaken => StringKey::AccountNameTaken,
        DbError::EmailTaken => StringKey::AccountEmailTaken,
        _ => StringKey::ToastNotSaved,
    })
}

/// Where an account is added from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddedFrom {
    Onboarding,
    Dialog,
}

impl Shell {
    /// Another account already has this name.
    pub(super) fn account_name_taken(&self, name: &str) -> bool {
        self.services
            .db()
            .read_err(|conn| repos::account_name_taken(conn, name, None))
            .unwrap_or(false)
    }

    /// Checks the password with the server and adds the account then.
    fn add_imap_account(&self, form: &ImapConnectForm, from: AddedFrom, cx: &mut Context<Self>) {
        if self.account_name_taken(&form.account_name) {
            self.account_failed(from, &both(StringKey::AccountNameTaken), cx);
            return;
        }
        let Some(runtime) = self.services.tokio() else {
            self.account_failed(from, &both(StringKey::AccountServerFailed), cx);
            return;
        };
        let mut form = form.clone();
        form.password = without_spaces(&form.password);
        let checked = runtime.spawn(async move { (check_login(&form).await, form) });
        cx.spawn(async move |shell, cx| {
            let checked = checked.await;
            let _ = shell.update(cx, |shell, cx| match checked {
                Ok((Ok(()), form)) => shell.save_imap_account(&form, from, cx),
                Ok((Err(error), _)) => shell.account_failed(from, &error, cx),
                Err(_) => shell.account_failed(from, &both(StringKey::AccountServerFailed), cx),
            });
        })
        .detach();
    }

    /// Looks for the servers behind a mail address and tells the form.
    fn find_servers(&self, address: String, from: AddedFrom, cx: &mut Context<Self>) {
        use ferripost_mail::server_lookup::{LiveNetwork, find_mail_servers};
        let Some(runtime) = self.services.tokio() else {
            self.servers_found(&address, None, from, cx);
            return;
        };
        // "Local only" keeps the question away from Thunderbird's directory.
        let directory = !self.services.ai_registry().local_only();
        let typed = address.clone();
        let search = runtime.spawn(async move {
            let network = LiveNetwork::new().ok()?;
            find_mail_servers(&typed, directory, &network).await
        });
        cx.spawn(async move |shell, cx| {
            let servers = search.await.ok().flatten();
            let _ = shell.update(cx, |shell, cx| {
                shell.servers_found(&address, servers, from, cx);
            });
        })
        .detach();
    }

    fn servers_found(
        &self,
        address: &str,
        servers: Option<MailServers>,
        from: AddedFrom,
        cx: &mut Context<Self>,
    ) {
        match from {
            AddedFrom::Onboarding => self
                .onboarding
                .update(cx, |w, cx| w.servers_found(address, servers, cx)),
            AddedFrom::Dialog => self
                .add_account
                .update(cx, |d, cx| d.servers_found(address, servers, cx)),
        }
    }

    /// Checks a new password for an account with the server. Until it is
    /// accepted, the old one stays.
    pub(super) fn change_password(
        &mut self,
        account_id: i64,
        password: &str,
        cx: &mut Context<Self>,
    ) {
        let account = self.accounts.iter().find(|a| a.id == account_id);
        let Some((account, runtime)) = account.zip(self.services.tokio()) else {
            self.password_checked(account_id, Err(both(StringKey::AccountServerFailed)), cx);
            return;
        };
        let port = |port: i64| u16::try_from(port).unwrap_or_default();
        let form = ImapConnectForm {
            account_name: account.account_name.clone(),
            email: account.email.clone(),
            password: without_spaces(password),
            imap_host: account.imap_host.clone(),
            imap_port: port(account.imap_port),
            smtp_host: account.smtp_host.clone(),
            smtp_port: port(account.smtp_port),
            sync_days: None,
        };
        let checked =
            runtime.spawn(async move { check_login(&form).await.map(|()| form.password) });
        cx.spawn(async move |shell, cx| {
            let result = checked.await;
            let result = result.unwrap_or_else(|_| Err(both(StringKey::AccountServerFailed)));
            let _ = shell.update(cx, |shell, cx| {
                shell.password_checked(account_id, result, cx);
            });
        })
        .detach();
    }

    /// The server's answer to a new password.
    pub(super) fn password_checked(
        &mut self,
        account_id: i64,
        result: Result<Zeroizing<String>, UserFacingError>,
        cx: &mut Context<Self>,
    ) {
        let stored = result.and_then(|password| {
            let secret = Zeroizing::new(password.as_bytes().to_vec());
            let vault = self.services.vault();
            vault
                .put(&password_label(account_id), secret)
                .map_err(|_| both(StringKey::ToastNotSaved))
        });
        let error = stored.err();
        if error.is_none() {
            self.toast_key(StringKey::ToastCredUpdated, cx);
            publish_account_changed(self, account_id);
        }
        let language = self.state.read(cx).language;
        let error = error.map(|error| error.localized(language).to_owned());
        self.settings.update(cx, |view, cx| {
            view.reauth_finished(account_id.unsigned_abs(), error, cx);
        });
    }

    /// The server accepted the password.
    pub(crate) fn save_imap_account(
        &mut self,
        form: &ImapConnectForm,
        from: AddedFrom,
        cx: &mut Context<Self>,
    ) {
        match create_imap_account(&self.services, form) {
            Ok(id) => self.account_added(id, from, cx),
            Err(error) => self.account_failed(from, &not_added(&error), cx),
        }
    }

    pub(super) fn account_added(&mut self, id: i64, from: AddedFrom, cx: &mut Context<Self>) {
        reload_accounts(self, cx);
        publish_account_changed(self, id);
        match from {
            AddedFrom::Onboarding => self.onboarding.update(cx, |w, cx| w.mark_connected(id, cx)),
            AddedFrom::Dialog => self.add_account.update(cx, |d, cx| d.mark_connected(cx)),
        }
        self.load_mailbox(cx);
    }

    pub(super) fn account_failed(
        &self,
        from: AddedFrom,
        error: &UserFacingError,
        cx: &mut Context<Self>,
    ) {
        let text = error.localized(self.state.read(cx).language).to_owned();
        match from {
            AddedFrom::Onboarding => self
                .onboarding
                .update(cx, |w, cx| w.mark_connect_failed(&text, cx)),
            AddedFrom::Dialog => self.add_account.update(cx, |d, cx| {
                d.set_busy(false, cx);
                d.set_error(Some(text), cx);
            }),
        }
    }

    /// Stores whether the AI and the network stay on this machine.
    fn set_local_only(&mut self, on: bool, cx: &mut Context<Self>) {
        let value = if on { "1" } else { "0" };
        let stored = self
            .services
            .db()
            .write_err(|tx| repos::set_setting(tx, "privacy.localOnly", value));
        if stored.is_err() {
            self.save_failed(cx);
            return;
        }
        self.reload_settings(cx);
        self.services
            .events()
            .publish(AppEvent::SettingsChanged(SettingsKey::LocalOnly));
    }

    /// Asks the Mac whether its own model can be used.
    fn check_apple_model(&self, cx: &mut Context<Self>) {
        let Some((apple, runtime)) = self.services.apple.clone().zip(self.services.tokio()) else {
            return;
        };
        let status = runtime.spawn(async move { apple.check().await });
        cx.spawn(async move |shell, cx| {
            let usable = status.await.is_ok_and(|status| {
                status.state == ferripost_ai::apple_fm::AppleFmState::Available
            });
            let _ = shell.update(cx, |shell, cx| {
                shell
                    .onboarding
                    .update(cx, |w, cx| w.set_apple_available(usable, cx));
                shell.settings.update(cx, |settings, cx| {
                    settings.apple_available = usable;
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Applies the persisted onboarding boot decision (port of
    /// `onboardingBootDecision`): `ferripost.onboarded` wins, an interrupted
    /// flow (`ferripost.onboardingStarted`) resumes with the accounts, accounts
    /// that exist without any onboarding mark it done silently, and a real
    /// first start shows the wizard and records that it started.
    fn apply_onboarding_boot(&mut self, cx: &mut Context<Self>) {
        use crate::views::{OnboardingBootDecision, onboarding_boot_decision};
        let db = self.services.db();
        let read = |key: &str| db.read(|conn| repos::get_setting(conn, key)).ok().flatten();
        let write = |key: &str, value: &str| {
            let _ = db.write(|tx| repos::set_setting(tx, key, value));
        };
        let onboarded = read("ferripost.onboarded").as_deref() == Some("1");
        let started = read("ferripost.onboardingStarted").as_deref() == Some("1");
        let account_count = self.accounts.len();
        match onboarding_boot_decision(onboarded, started, account_count) {
            OnboardingBootDecision::None => {
                self.show_onboarding = false;
            }
            OnboardingBootDecision::Show => {
                self.show_onboarding = true;
                write("ferripost.onboardingStarted", "1");
            }
            OnboardingBootDecision::Resume => {
                self.show_onboarding = true;
                let step = crate::views::ObStep::Connect;
                self.onboarding
                    .update(cx, |wizard, cx| wizard.go_step(step, cx));
            }
            OnboardingBootDecision::LegacyMarkOnboarded => {
                self.show_onboarding = false;
                write("ferripost.onboarded", "1");
                write("ferripost.onboardingStarted", "1");
            }
        }
    }

    /// Subscribes to the onboarding wizard and the add-account dialog.
    pub(crate) fn connect_accounts(&mut self, cx: &mut Context<Self>) {
        self.apply_onboarding_boot(cx);
        // Org-managed AI profiles + Apple FM availability detection for Onboarding.
        if crate::views::org_mode_from_config(&ferripost_core::ORG_CONFIG)
            && let Some(reg) = self.settings.read(cx).registry.clone()
            && let Ok(list) = reg.list_profiles()
        {
            let managed: Vec<crate::views::OrgAiProfile> = list
                .into_iter()
                .filter(|p| p.managed)
                .map(|p| {
                    let has_key = reg.api_key_for(&p.id).ok().flatten().is_some();
                    crate::views::OrgAiProfile {
                        id: p.id,
                        name: p.name,
                        base_url: p.base_url,
                        is_local: p.is_local,
                        has_key,
                    }
                })
                .collect();
            self.onboarding
                .update(cx, |w, cx| w.set_org_profiles(Some(managed), cx));
        }
        self.check_apple_model(cx);
        let registry = self.settings.read(cx).registry.clone();
        let has_key = registry
            .and_then(|registry| registry.api_key_for("openrouter").ok())
            .is_some_and(|key| key.is_some());
        self.onboarding
            .update(cx, |w, cx| w.set_openrouter_key_saved(has_key, cx));
        cx.subscribe(&self.onboarding, |shell, wizard, event, cx| match event {
            OnboardingEvent::ConnectImap(form) => {
                shell.add_imap_account(form, AddedFrom::Onboarding, cx);
            }
            OnboardingEvent::FindServers(address) => {
                shell.find_servers(address.clone(), AddedFrom::Onboarding, cx);
            }
            OnboardingEvent::Notice(text) => {
                let now = chrono::Local::now().timestamp_millis();
                shell.push_info_toast(text.clone(), now, cx);
            }
            OnboardingEvent::SaveOpenRouterKey { key } => {
                let saved = save_openrouter_key(&shell.services, key);
                let failed = wizard
                    .read(cx)
                    .env()
                    .t(StringKey::KeyActionFailed)
                    .to_owned();
                wizard.update(cx, |w, cx| {
                    w.mark_key_saved(saved.is_ok(), saved.err().map(|_| failed.clone()), cx);
                });
            }
            OnboardingEvent::SaveOrgProfileKey { profile_id, key } => {
                let saved = shell
                    .settings
                    .read(cx)
                    .registry
                    .as_ref()
                    .is_some_and(|r| r.set_profile_key(profile_id, key).is_ok());
                wizard.update(cx, |w, cx| w.mark_org_key_saved(profile_id, saved, cx));
            }
            OnboardingEvent::LocalOnly(on) => shell.set_local_only(*on, cx),
            OnboardingEvent::CommitAi => {
                let result = super::ai_setup::commit_ai(
                    wizard.read(cx),
                    shell.settings.read(cx).registry.as_deref(),
                    shell.services.db(),
                );
                if result.is_ok() {
                    shell.reload_settings(cx);
                }
                wizard.update(cx, |w, cx| {
                    let language = w.env().language;
                    let error = result.map_err(|error| match error {
                        AppError::User(error) => error.localized(language).to_owned(),
                        _ => t(language, StringKey::KeyActionFailed).to_owned(),
                    });
                    w.mark_ai_committed(error, cx);
                });
            }
            OnboardingEvent::Finish => {
                // The wizard is done (Finish or Skip): persist
                // `ferripost.onboarded` so the next boot skips onboarding.
                let db = shell.services.db();
                let stored = db.write(|tx| {
                    repos::set_setting(tx, "ferripost.onboarded", "1")?;
                    repos::set_setting(tx, "ferripost.onboardingStarted", "1")
                });
                shell.show_onboarding = false;
                match stored {
                    Ok(()) => shell.toast_key(StringKey::ToastWelcome, cx),
                    Err(_) => shell.save_failed(cx),
                }
                shell.load_mailbox(cx);
                shell.load_calendar(cx);
                shell.open_waiting_mail_links(cx);
                cx.notify();
            }
            OnboardingEvent::DetectLocal => shell.detect_local_ai(cx),
            OnboardingEvent::TestEndpoint { kind, url, key } => {
                shell.test_endpoint(*kind, url.clone(), key.clone(), cx)
            }
            OnboardingEvent::TrainRequested { account_id } => shell.train_style(*account_id, cx),
            OnboardingEvent::ConnectOAuth {
                provider,
                account_name,
            } => shell.login(
                *provider,
                account_name.clone(),
                None,
                AddedFrom::Onboarding,
                cx,
            ),
            OnboardingEvent::CancelOAuth => shell.oauth_task = None,
        })
        .detach();
        cx.subscribe(&self.add_account, |shell, _, event, cx| match event {
            AddAccountEvent::SubmitImap(form) => {
                shell.add_imap_account(form, AddedFrom::Dialog, cx);
            }
            AddAccountEvent::FindServers(address) => {
                shell.find_servers(address.clone(), AddedFrom::Dialog, cx);
            }
            AddAccountEvent::Close => {
                shell.oauth_task = None;
            }
            AddAccountEvent::StartOAuth {
                kind,
                account_name,
                sync_days,
            } => {
                use crate::views::{AccountKind, OAuthProvider};
                let provider = match kind {
                    AccountKind::Gmail => OAuthProvider::Gmail,
                    AccountKind::Microsoft => OAuthProvider::Microsoft,
                    AccountKind::Imap => return,
                };
                shell.login(
                    provider,
                    account_name.clone(),
                    *sync_days,
                    AddedFrom::Dialog,
                    cx,
                );
            }
        })
        .detach();
    }

    /// Disconnects an account: removes its vault secrets, deletes the row
    /// via the repo's `delete_account_tx`, reloads every account view and returns to
    /// onboarding when no account remains.
    ///
    /// Vault removal is checked BEFORE the transaction commits: a vault
    /// failure aborts the disconnect so no orphaned Keychain password or
    /// half-deleted account can result.
    pub(crate) fn disconnect_account(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let account = self.accounts.iter().find(|r| r.id == account_id);
        let address = account.map(|r| r.email.clone()).unwrap_or_default();
        let client = account.and_then(|r| self.services.oauth.for_type(r.credential_type));
        let vault = self.services.vault();
        let revoked = match client {
            Some(client) => client.forget(&format!("account:{account_id}")).is_ok(),
            None => vault.remove(&oauth_refresh_label(account_id)).is_ok(),
        };
        if !revoked
            || vault.remove(&password_label(account_id)).is_err()
            || vault.remove(&oauth_access_label(account_id)).is_err()
        {
            self.save_failed(cx);
            return;
        }
        let deleted = self.services.db().write(|tx| {
            let now = chrono::Local::now().timestamp_millis();
            let mut kept = super::planned_mail::keep_waiting_as_drafts(tx, account_id, now)?;
            // The shared mailboxes it opens go with it.
            for shared in repos::shared_mailboxes_of(tx, account_id)? {
                kept.extend(super::planned_mail::keep_waiting_as_drafts(
                    tx, shared, now,
                )?);
            }
            Ok(repos::delete_account_tx(tx, account_id)?.then_some(kept))
        });
        let Ok(Some(kept)) = deleted else {
            self.save_failed(cx);
            return;
        };
        for outbox_id in kept {
            self.forget_outgoing(outbox_id, cx);
        }
        super::storage::renew_copies(&self.services);
        let text = fmt(
            self.state.read(cx).language,
            StringKey::ToastDisconnected,
            &[("addr", &address)],
        );
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
        publish_account_changed(self, account_id);
        reload_accounts(self, cx);
        self.settings.update(cx, |s, cx| {
            s.state.disconnect_armed.clear();
            cx.notify();
        });
        if self.accounts.is_empty() {
            self.show_onboarding = true;
        }
        self.load_mailbox(cx);
        self.load_calendar(cx);
        cx.notify();
    }
}

/// Saves the OpenRouter key under the same vault label the settings UI uses
/// (`openrouter.g<generation>.apiKey`, bound to the default endpoint).
fn save_openrouter_key(
    services: &crate::app::services::LiveAppServices,
    key: &Zeroizing<String>,
) -> Result<(), AppError> {
    if key.trim().is_empty() {
        return Err(AppError::InvalidInput);
    }
    let generation = ferripost_ai::providers::registry::endpoint_generation(
        ferripost_ai::providers::OPENROUTER_BASE_URL,
    );
    services
        .vault()
        .put(
            &format!("openrouter.g{generation}.apiKey"),
            Zeroizing::new(key.as_bytes().to_vec()),
        )
        .map_err(|_| AppError::Unavailable)
}
