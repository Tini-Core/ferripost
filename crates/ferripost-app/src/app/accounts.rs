//! Account provisioning wiring: the onboarding wizard and the add-account
//! dialog create real accounts in the shared SQLCipher database (password in
//! the vault, never in the DB), and Settings → Accounts disconnects one
//! atomically (vault secrets removed, FTS5/vec0 cleaned explicitly).
//!
//! Vault labels:
//! `account:<id>:password` for the IMAP/SMTP password; the OAuth labels are
//! removed on disconnect so no token survives the account row.

use ferripost_core::{AppError, AppEvent, SettingsKey};
use ferripost_db::repos::{self, CredentialType, NewAccount, Provider};
use gpui::Context;
use zeroize::Zeroizing;

use super::services::LiveAppServices;
use crate::settings_ui::AccountEntry;
use crate::shell::Shell;
use crate::views::{
    AccountProvider, AddAccountEvent, OnboardingAccount, OnboardingEvent, SyncProgress,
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
/// The validated IMAP fields shared by the onboarding wizard and the
/// add-account dialog (groups the `create_imap_account` parameters).
pub(crate) struct ImapForm<'a> {
    pub account_name: &'a str,
    pub email: &'a str,
    pub password: &'a Zeroizing<String>,
    pub imap_host: &'a str,
    pub imap_port: u16,
    pub smtp_host: &'a str,
    pub smtp_port: u16,
    pub sync_days: Option<u32>,
}

/// Creates the account row and stores the password in the vault. A vault
/// failure after the insert removes the row again — no account without its
/// credential.
pub(crate) fn create_imap_account(
    services: &crate::app::services::LiveAppServices,
    form: &ImapForm<'_>,
) -> Result<i64, AppError> {
    let new = NewAccount {
        email: form.email.to_owned(),
        account_name: form.account_name.to_owned(),
        display_name: None,
        provider: Provider::Imap,
        credential_type: CredentialType::Password,
        imap_host: form.imap_host.to_owned(),
        imap_port: i64::from(form.imap_port),
        smtp_host: form.smtp_host.to_owned(),
        smtp_port: i64::from(form.smtp_port),
        tls_fingerprint256: None,
        ai_enabled: true,
        color: None,
        signature: None,
        sync_days: form.sync_days.map(i64::from),
        created_at: chrono::Local::now().timestamp_millis(),
    };
    let account_id = services
        .db()
        .write(|tx| repos::insert_account(tx, &new).map_err(ferripost_db::DbError::into_rusqlite))
        .map_err(|_| AppError::Unavailable)?;
    let secret = Zeroizing::new(form.password.as_bytes().to_vec());
    if services
        .vault()
        .put(&password_label(account_id), secret)
        .is_err()
    {
        let _ = services.db().write(|tx| {
            repos::delete_account(tx, account_id).map_err(ferripost_db::DbError::into_rusqlite)
        });
        return Err(AppError::Unavailable);
    }
    Ok(account_id)
}

/// Reloads the shell's account list from the DB and pushes it into the
/// onboarding wizard, compose picker and settings accounts page.
pub(crate) fn reload_accounts(shell: &mut Shell, cx: &mut Context<Shell>) {
    let accounts = shell.services.account_records().unwrap_or_default();
    let language = shell.state.read(cx).language;
    let entries = account_entries(&shell.services, &accounts, language);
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
            sync: SyncProgress::Ready,
            message_count: entry.message_count,
        })
        .collect();
    let senders = accounts
        .iter()
        .map(|a| crate::composer::AccountSummary {
            id: a.id,
            name: a.account_name.clone(),
            email: a.email.clone(),
        })
        .collect();
    shell
        .compose_sheet
        .read(cx)
        .from_picker()
        .update(cx, |picker, cx| picker.set_accounts(senders, cx));
    shell.accounts = accounts;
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
    language: ferripost_core::Language,
) -> Vec<AccountEntry> {
    let counts = services
        .db()
        .read(|conn| {
            repos::message_counts_by_account(conn).map_err(ferripost_db::DbError::into_rusqlite)
        })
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

/// The shared IMAP-submit result: on success reloads accounts, publishes the
/// event and returns the new account record; on failure returns `None`.
fn handle_imap_submit(
    shell: &mut Shell,
    form: &ImapForm<'_>,
    cx: &mut Context<Shell>,
) -> Option<repos::AccountRecord> {
    let account_id = create_imap_account(&shell.services, form).ok()?;
    reload_accounts(shell, cx);
    publish_account_changed(shell, account_id);
    shell
        .services
        .db()
        .read(|conn| {
            repos::get_account(conn, account_id).map_err(ferripost_db::DbError::into_rusqlite)
        })
        .ok()
        .flatten()
}

impl Shell {
    /// Applies the persisted onboarding boot decision (port of
    /// `onboardingBootDecision`): `ferripost.onboarded` wins, an interrupted
    /// flow (`ferripost.onboardingStarted`) resumes at the right step, accounts
    /// that exist without any onboarding mark it done silently, and a real
    /// first start shows the wizard and records that it started.
    fn apply_onboarding_boot(&mut self, cx: &mut Context<Self>) {
        use crate::views::{OnboardingBootDecision, onboarding_boot_decision};
        let db = self.services.db();
        let read = |key: &str| {
            db.read(|conn| {
                repos::get_setting(conn, key).map_err(ferripost_db::DbError::into_rusqlite)
            })
            .ok()
            .flatten()
        };
        let write = |key: &str, value: &str| {
            let _ = db.write(|tx| {
                repos::set_setting(tx, key, value).map_err(ferripost_db::DbError::into_rusqlite)
            });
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
                // Resume at the right step: without an account the connect
                // step, with one the AI step.
                let step = if account_count == 0 {
                    crate::views::ObStep::Connect
                } else {
                    crate::views::ObStep::Ai
                };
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
        let apple_ok = ferripost_ai::apple_fm::AppleFmSidecar::default_binary_path().is_some();
        self.onboarding
            .update(cx, |w, cx| w.set_apple_available(apple_ok, cx));
        if self.show_onboarding && !crate::views::org_mode_from_config(&ferripost_core::ORG_CONFIG)
        {
            self.detect_local_ai(cx);
        }
        cx.subscribe(&self.onboarding, |shell, wizard, event, cx| match event {
            OnboardingEvent::ConnectImap(form) => {
                let form = form.clone();
                let imap = ImapForm {
                    account_name: &form.account_name,
                    email: &form.email,
                    password: &form.password,
                    imap_host: &form.imap_host,
                    imap_port: form.imap_port,
                    smtp_host: &form.smtp_host,
                    smtp_port: form.smtp_port,
                    sync_days: None,
                };
                match handle_imap_submit(shell, &imap, cx) {
                    Some(record) => wizard.update(cx, |w, cx| {
                        w.mark_connected(
                            OnboardingAccount {
                                id: record.id,
                                name: record.account_name.clone(),
                                email: record.email.clone(),
                                provider: AccountProvider::Imap,
                                sync: SyncProgress::Ready,
                                message_count: 0,
                            },
                            cx,
                        );
                    }),
                    None => {
                        let msg = wizard
                            .read(cx)
                            .env()
                            .t(ferripost_core::i18n::StringKey::SyncFailed)
                            .to_owned();
                        wizard.update(cx, |w, cx| w.mark_connect_failed(&msg, cx));
                        shell.read_failed(cx);
                    }
                }
            }
            OnboardingEvent::SaveOpenRouterKey { key } => {
                let saved = save_openrouter_key(&shell.services, key);
                wizard.update(cx, |w, cx| {
                    w.mark_key_saved(saved.is_ok(), saved.err().map(|_| "save failed".into()), cx);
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
            OnboardingEvent::CommitAi { local_only, .. } => {
                let stored = if *local_only { "1" } else { "0" };
                let ok = super::ai_setup::commit_ai(
                    wizard.read(cx),
                    shell.settings.read(cx).registry.as_deref(),
                    shell.services.db(),
                    stored,
                )
                .is_ok();
                if ok {
                    shell
                        .services
                        .events()
                        .publish(AppEvent::SettingsChanged(SettingsKey::LocalOnly));
                    shell.settings.update(cx, |s, cx| {
                        s.state.local_only = *local_only;
                        if let Some(r) = &s.registry {
                            r.set_local_only(*local_only);
                        }
                        cx.notify();
                    });
                }
                wizard.update(cx, |w, cx| {
                    w.mark_ai_committed(ok, (!ok).then(|| "save failed".into()), cx);
                });
            }
            OnboardingEvent::Finish => {
                // The wizard is done (Finish or Skip): persist
                // `ferripost.onboarded` so the next boot skips onboarding.
                let db = shell.services.db();
                let _ = db.write(|tx| {
                    repos::set_setting(tx, "ferripost.onboarded", "1")
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    repos::set_setting(tx, "ferripost.onboardingStarted", "1")
                        .map_err(ferripost_db::DbError::into_rusqlite)
                });
                shell.show_onboarding = false;
                shell.load_mailbox(cx);
                shell.load_calendar(cx);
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
            } => shell.login(*provider, account_name.clone(), None, true, cx),
            OnboardingEvent::CancelOAuth => shell.oauth_task = None,
        })
        .detach();
        cx.subscribe(&self.add_account, |shell, dialog, event, cx| match event {
            AddAccountEvent::SubmitImap(form) => {
                let form = form.clone();
                let imap = ImapForm {
                    account_name: &form.account_name,
                    email: &form.email,
                    password: &form.password,
                    imap_host: &form.imap_host,
                    imap_port: form.imap_port,
                    smtp_host: &form.smtp_host,
                    smtp_port: form.smtp_port,
                    sync_days: form.sync_days,
                };
                match handle_imap_submit(shell, &imap, cx) {
                    Some(_) => {
                        dialog.update(cx, |d, cx| d.mark_connected(cx));
                        shell.load_mailbox(cx);
                    }
                    None => {
                        let msg = dialog
                            .read(cx)
                            .env()
                            .t(ferripost_core::i18n::StringKey::SyncFailed)
                            .to_owned();
                        dialog.update(cx, |d, cx| {
                            d.set_busy(false, cx);
                            d.set_error(Some(msg), cx);
                        });
                        shell.read_failed(cx);
                    }
                }
            }
            AddAccountEvent::Close | AddAccountEvent::CancelOAuth => {
                shell.oauth_task = None;
                dialog.update(cx, |d, cx| d.set_busy(false, cx));
                shell.sync_overlay_active(cx);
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
                shell.login(provider, account_name.clone(), *sync_days, false, cx);
            }
        })
        .detach();
    }

    /// Disconnects an account: removes its vault secrets, deletes the row
    /// via the repo's `delete_account_tx` (P2 #15 — no more duplicated SQL
    /// in the app layer), reloads every account view and returns to
    /// onboarding when no account remains.
    ///
    /// Vault removal is checked BEFORE the transaction commits: a vault
    /// failure aborts the disconnect so no orphaned Keychain password or
    /// half-deleted account can result.
    ///
    /// Called from the Settings accounts page (wired in Wave 5D) and
    /// exercised by the wiring tests.
    pub(crate) fn disconnect_account(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let client = self
            .accounts
            .iter()
            .find(|r| r.id == account_id)
            .and_then(|r| self.services.oauth.for_type(r.credential_type));
        let vault = self.services.vault();
        let revoked = match client {
            Some(client) => client.forget(&format!("account:{account_id}")).is_ok(),
            None => vault.remove(&oauth_refresh_label(account_id)).is_ok(),
        };
        if !revoked
            || vault.remove(&password_label(account_id)).is_err()
            || vault.remove(&oauth_access_label(account_id)).is_err()
        {
            self.read_failed(cx);
            return;
        }
        let deleted = self
            .services
            .db()
            .write(|tx| {
                repos::delete_account_tx(tx, account_id)
                    .map_err(ferripost_db::DbError::into_rusqlite)
            })
            .unwrap_or(false);
        if !deleted {
            self.read_failed(cx);
            return;
        }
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
