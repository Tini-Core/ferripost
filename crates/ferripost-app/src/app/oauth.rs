//! Interactive browser sign-in. Only commit the account after IMAP accepts
//! the provider's token for the suggested mailbox. Access tokens stay in RAM.
use super::{
    accounts::{publish_account_changed, reload_accounts},
    services::LiveAppServices,
};
use crate::{
    shell::Shell,
    views::{AccountProvider, OAuthProvider, OnboardingAccount, SyncProgress},
};
use ferripost_core::{AppError, ORG_CONFIG, SecurityService};
use ferripost_db::{
    repos::{self, CredentialType, NewAccount},
    vault::SecretVault,
};
use ferripost_mail::{
    imap::{
        IMAP_CONNECT_TIMEOUT, IMAP_IO_TIMEOUT, ImapAuth, ImapSession, ImapTlsMode, WireImapConfig,
        WireImapSession,
    },
    oauth::{self, LoopbackCallbackServer, OAuthEndpoints, PkceOAuthClient, ReqwestTokenExchange},
};
use gpui::Context;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub(super) struct Clients {
    google: Option<Arc<PkceOAuthClient>>,
    microsoft: Option<Arc<PkceOAuthClient>>,
}

impl Clients {
    pub(super) fn new(vault: &Arc<dyn SecretVault>) -> Self {
        let config = ORG_CONFIG.oauth.as_ref();
        let create = |endpoints, id: String| {
            Arc::new(PkceOAuthClient::new(
                endpoints,
                id,
                String::new(),
                vault.clone(),
            ))
        };
        Self {
            google: config
                .and_then(|c| c.google.as_ref())
                .map(|c| create(OAuthEndpoints::google(), c.client_id.clone())),
            microsoft: config.and_then(|c| c.microsoft.as_ref()).map(|c| {
                let mut endpoints = OAuthEndpoints::microsoft();
                endpoints.scope.push_str(" openid email profile");
                create(endpoints, c.client_id.clone())
            }),
        }
    }

    pub(super) fn for_type(&self, kind: CredentialType) -> Option<&Arc<PkceOAuthClient>> {
        match kind {
            CredentialType::OauthGoogle => self.google.as_ref(),
            CredentialType::OauthMs => self.microsoft.as_ref(),
            _ => None,
        }
    }

    pub(super) async fn refresh(&self, account: &repos::AccountRecord) -> Result<(), AppError> {
        if let Some(client) = self.for_type(account.credential_type) {
            client
                .access_token(
                    &format!("account:{}", account.id),
                    Arc::new(ReqwestTokenExchange::new()?),
                )
                .await?;
        }
        Ok(())
    }
}

fn account(provider: OAuthProvider, name: String, days: Option<u32>) -> NewAccount {
    let (provider, credential_type, imap, smtp, smtp_port) = match provider {
        OAuthProvider::Gmail => (
            repos::Provider::Gmail,
            CredentialType::OauthGoogle,
            "imap.gmail.com",
            "smtp.gmail.com",
            465,
        ),
        OAuthProvider::Microsoft => (
            repos::Provider::Microsoft,
            CredentialType::OauthMs,
            "outlook.office365.com",
            "smtp.office365.com",
            587,
        ),
    };
    NewAccount {
        email: String::new(),
        account_name: name,
        display_name: None,
        provider,
        credential_type,
        imap_host: imap.into(),
        imap_port: 993,
        smtp_host: smtp.into(),
        smtp_port,
        tls_fingerprint256: None,
        ai_enabled: true,
        color: None,
        signature: None,
        sync_days: days.map(i64::from),
        created_at: chrono::Local::now().timestamp_millis(),
    }
}

async fn authorize(
    client: Arc<PkceOAuthClient>,
    host: String,
    ready: tokio::sync::oneshot::Sender<String>,
) -> Result<(String, Zeroizing<String>), AppError> {
    let state = oauth::random_state();
    let pair = oauth::pkce_pair();
    let (server, redirect) = LoopbackCallbackServer::bind("/", state.clone()).await?;
    ready
        .send(client.auth_url(&redirect, &pair.challenge, &state))
        .map_err(|_| AppError::Cancelled)?;
    let response = server.wait_for_code("/").await?;
    let code = Zeroizing::new(response.code.ok_or(AppError::Cancelled)?);
    let tokens = client
        .exchange_code(
            &code,
            &pair.verifier,
            &redirect,
            Arc::new(ReqwestTokenExchange::new()?),
        )
        .await?;
    let email = tokens
        .id_token
        .as_deref()
        .and_then(oauth::email_from_id_token_unverified_hint)
        .filter(|s| {
            s.len() <= 254
                && s.matches('@').count() == 1
                && !s.contains(char::is_whitespace)
                && !s.contains(char::is_control)
        })
        .ok_or(AppError::InvalidInput)?;
    let refresh = tokens
        .refresh_token
        .filter(|s| !s.is_empty())
        .ok_or(AppError::Unavailable)?;
    let session = WireImapSession::new(WireImapConfig {
        host,
        port: 993,
        tls_mode: ImapTlsMode::ImplicitTls,
        auth: ImapAuth::XOAuth2 {
            user: email.clone(),
            access_token: tokens.access_token.ok_or(AppError::Unavailable)?,
        },
        loopback_pinning: None,
        connect_timeout: IMAP_CONNECT_TIMEOUT,
        io_timeout: IMAP_IO_TIMEOUT,
        max_literal_bytes: 64 * 1024 * 1024,
    });
    session.list_folders(&CancellationToken::new()).await?;
    Ok((email, refresh))
}

fn save(services: &LiveAppServices, record: &NewAccount, refresh: &str) -> Result<i64, AppError> {
    if services.lock_manager().is_locked() {
        return Err(AppError::Cancelled);
    }
    let client = services
        .oauth
        .for_type(record.credential_type)
        .ok_or(AppError::Unavailable)?;
    let mut stored = None;
    let result = services.db().write(|tx| {
        let id = repos::insert_account(tx, record).map_err(ferripost_db::DbError::into_rusqlite)?;
        let key = format!("account:{id}");
        client
            .store_refresh_token(&key, refresh)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        stored = Some(key);
        Ok(id)
    });
    if result.is_err()
        && let Some(key) = stored
    {
        client.forget(&key)?;
    }
    result.map_err(|_| AppError::Unavailable)
}

impl Shell {
    pub(super) fn login(
        &mut self,
        provider: OAuthProvider,
        name: String,
        days: Option<u32>,
        wizard: bool,
        cx: &mut Context<Self>,
    ) {
        let mut record = account(provider, name, days);
        let Some((client, runtime)) = self
            .services
            .oauth
            .for_type(record.credential_type)
            .cloned()
            .zip(self.services.tokio())
        else {
            self.login_failed(wizard, true, cx);
            return;
        };
        let (ready, url) = tokio::sync::oneshot::channel();
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let host = record.imap_host.clone();
        let result = runtime.spawn(async move {
            tokio::select! {
                _=cancel.cancelled()=>Err(AppError::Cancelled),
                r=authorize(client,host,ready)=>r,
            }
        });
        self.oauth_task = Some(cx.spawn(async move |shell, cx| {
            let _guard = guard;
            if let Ok(url) = url.await {
                let _ = shell.update(cx, |_, cx| cx.open_url(&url));
            }
            let auth = result.await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(id) = auth.ok().and_then(Result::ok).and_then(|(email, refresh)| {
                    record.email = email;
                    save(&shell.services, &record, &refresh).ok()
                }) else {
                    shell.login_failed(wizard, false, cx);
                    return;
                };
                if wizard {
                    shell.onboarding.update(cx, |w, cx| {
                        w.mark_connected(
                            OnboardingAccount {
                                id,
                                name: record.account_name,
                                email: record.email,
                                provider: match provider {
                                    OAuthProvider::Gmail => AccountProvider::Gmail,
                                    OAuthProvider::Microsoft => AccountProvider::Microsoft,
                                },
                                sync: SyncProgress::Ready,
                                message_count: 0,
                            },
                            cx,
                        )
                    });
                } else {
                    shell.add_account.update(cx, |d, cx| d.mark_connected(cx));
                }
                reload_accounts(shell, cx);
                publish_account_changed(shell, id);
                shell.load_mailbox(cx);
                shell.sync_overlay_active(cx);
            });
        }));
    }

    pub(super) fn start_oauth_reauth(
        &mut self,
        account_id: i64,
        provider: OAuthProvider,
        cx: &mut Context<Self>,
    ) {
        let (credential_type, imap_host) = match provider {
            OAuthProvider::Gmail => (CredentialType::OauthGoogle, "imap.gmail.com".to_owned()),
            OAuthProvider::Microsoft => {
                (CredentialType::OauthMs, "outlook.office365.com".to_owned())
            }
        };
        let Some((client, runtime)) = self
            .services
            .oauth
            .for_type(credential_type)
            .cloned()
            .zip(self.services.tokio())
        else {
            self.read_failed(cx);
            return;
        };
        let (ready, url) = tokio::sync::oneshot::channel();
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let result = runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => Err(AppError::Cancelled),
                r = authorize(client.clone(), imap_host, ready) => r.map(|(email, refresh)| (client, email, refresh)),
            }
        });
        self.oauth_task = Some(cx.spawn(async move |shell, cx| {
            let _guard = guard;
            if let Ok(url) = url.await {
                let _ = shell.update(cx, |_, cx| cx.open_url(&url));
            }
            let auth = result.await;
            let _ = shell.update(cx, |shell, cx| {
                let now_ms = chrono::Local::now().timestamp_millis();
                if let Ok(Ok((client, _email, refresh))) = auth {
                    let key = format!("account:{account_id}");
                    if client.store_refresh_token(&key, &refresh).is_ok() {
                        let msg = ferripost_core::i18n::t(
                            shell.state.read(cx).language,
                            ferripost_core::i18n::StringKey::ToastReauthorized,
                        )
                        .to_owned();
                        shell.push_info_toast(msg, now_ms, cx);
                        publish_account_changed(shell, account_id);
                        reload_accounts(shell, cx);
                    } else {
                        shell.read_failed(cx);
                    }
                } else {
                    shell.read_failed(cx);
                }
                shell.settings.update(cx, |v, cx| {
                    v.reauth_oauth_account = None;
                    cx.notify();
                });
            });
        }));
    }

    fn login_failed(&self, wizard: bool, missing: bool, cx: &mut Context<Self>) {
        let env = self.onboarding.read(cx).env();
        let msg = if missing {
            env.label(
                "OAuth ist in diesem Build nicht eingerichtet. IMAP verwenden.",
                "OAuth isn’t configured in this build. Use IMAP.",
            )
        } else {
            env.label(
                "Anmeldung fehlgeschlagen. Berechtigungen und IMAP-Zugriff prüfen.",
                "Sign-in failed. Check permissions and IMAP access.",
            )
        };
        if wizard {
            self.onboarding
                .update(cx, |w, cx| w.mark_connect_failed(msg, cx));
        } else {
            self.add_account.update(cx, |d, cx| {
                d.set_busy(false, cx);
                d.set_error(Some(msg.into()), cx);
            });
        }
    }
}
