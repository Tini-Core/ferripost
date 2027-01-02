//! Interactive browser sign-in. Only commit the account after IMAP accepts
//! the provider's token for the suggested mailbox. Access tokens stay in RAM.
use super::{
    accounts::{AddedFrom, both, not_added, publish_account_changed, reload_accounts},
    services::LiveAppServices,
};
use crate::{shell::Shell, views::OAuthProvider};
use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{AppError, Language, ORG_CONFIG, UserFacingError};
use ferripost_dav::calendar::repo::CalProvider;
use ferripost_db::{
    DbError,
    repos::{self, CredentialType, NewAccount},
    vault::{SecretVault, VaultError},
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
    google_calendars: Option<Arc<PkceOAuthClient>>,
    microsoft_calendars: Option<Arc<PkceOAuthClient>>,
}

impl Clients {
    pub(super) fn new(vault: &Arc<dyn SecretVault>) -> Self {
        let config = ORG_CONFIG.oauth.as_ref();
        let google = |endpoints| {
            let client = config?.google.as_ref()?;
            let secret = client.client_secret.clone().unwrap_or_default();
            let id = client.client_id.clone();
            Some(Arc::new(PkceOAuthClient::new(
                endpoints,
                id,
                secret,
                vault.clone(),
            )))
        };
        let microsoft = |endpoints| {
            let id = config?.microsoft.as_ref()?.client_id.clone();
            Some(Arc::new(PkceOAuthClient::new(
                endpoints,
                id,
                String::new(),
                vault.clone(),
            )))
        };
        let mut microsoft_mail = OAuthEndpoints::microsoft();
        microsoft_mail.scope.push_str(" openid email profile");
        Self {
            google: google(OAuthEndpoints::google()),
            microsoft: microsoft(microsoft_mail),
            google_calendars: google(OAuthEndpoints::google_calendars()),
            microsoft_calendars: microsoft(OAuthEndpoints::microsoft_calendars()),
        }
    }

    /// `None` for CalDAV, and when this build knows no client of the provider.
    pub(super) fn for_calendars(&self, provider: CalProvider) -> Option<&Arc<PkceOAuthClient>> {
        match provider {
            CalProvider::CalDav => None,
            CalProvider::Google => self.google_calendars.as_ref(),
            CalProvider::Microsoft => self.microsoft_calendars.as_ref(),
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
                    &format!("account:{}", account.login_id()),
                    Arc::new(ReqwestTokenExchange::new()?),
                )
                .await?;
        }
        Ok(())
    }
}

/// Microsoft sends the mail of private accounts through a server of its own.
const PRIVATE_MICROSOFT_SMTP: &str = "smtp-mail.outlook.com";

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

/// The account as the browser named it.
fn signed_in_as(mut record: NewAccount, signed_in: &SignedIn) -> NewAccount {
    record.email.clone_from(&signed_in.email);
    if signed_in.private_microsoft {
        record.smtp_host = PRIVATE_MICROSOFT_SMTP.into();
    }
    record
}

/// What the browser brought back.
pub(super) struct SignedIn {
    pub email: String,
    pub refresh: Zeroizing<String>,
    pub access: Zeroizing<String>,
    /// The user did not allow the calendars.
    pub no_calendars: bool,
    /// Outlook.com, Hotmail or Live, and no account of a company.
    pub private_microsoft: bool,
}

/// Waits for the user in the browser, which opens at the address that goes to
/// `ready`.
pub(super) async fn sign_in(
    client: Arc<PkceOAuthClient>,
    ready: tokio::sync::oneshot::Sender<String>,
) -> Result<SignedIn, AppError> {
    let state = oauth::random_state();
    let pair = oauth::pkce_pair();
    let (server, redirect) =
        LoopbackCallbackServer::bind(client.redirect(), "/", state.clone()).await?;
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
    let no_calendars = tokens.lacks_google_calendars();
    let id_token = tokens.id_token.as_deref();
    let private_microsoft = id_token.is_some_and(oauth::is_private_microsoft_hint);
    let email = id_token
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
    Ok(SignedIn {
        email,
        refresh,
        access: tokens.access_token.ok_or(AppError::Unavailable)?,
        no_calendars,
        private_microsoft,
    })
}

/// Signs in and checks that the mailbox opens.
async fn authorize(
    client: Arc<PkceOAuthClient>,
    host: String,
    ready: tokio::sync::oneshot::Sender<String>,
) -> Result<SignedIn, AppError> {
    let signed_in = sign_in(client, ready).await?;
    let session = WireImapSession::new(WireImapConfig {
        host,
        port: 993,
        tls_mode: ImapTlsMode::ImplicitTls,
        auth: ImapAuth::XOAuth2 {
            user: signed_in.email.clone(),
            access_token: signed_in.access.clone(),
        },
        loopback_pinning: None,
        connect_timeout: IMAP_CONNECT_TIMEOUT,
        io_timeout: IMAP_IO_TIMEOUT,
        max_literal_bytes: 64 * 1024 * 1024,
    });
    let opened = session.list_folders(&CancellationToken::new()).await;
    opened.map_err(|error| not_opened(signed_in.private_microsoft, error))?;
    Ok(signed_in)
}

/// Why the mailbox stays closed although the browser said yes. Outlook.com has
/// IMAP switched off until the user allows it.
fn not_opened(private_microsoft: bool, error: AppError) -> AppError {
    if private_microsoft {
        both(StringKey::OauthOutlookImapOff).into()
    } else {
        error
    }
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
        let id = repos::insert_account(tx, record)?;
        let key = format!("account:{id}");
        client
            .store_refresh_token(&key, refresh)
            .map_err(|_| DbError::Vault(VaultError))?;
        stored = Some(key);
        Ok(id)
    });
    if result.is_err()
        && let Some(key) = stored
    {
        client.forget(&key)?;
    }
    result.map_err(|error| not_added(&error).into())
}

/// The browser may be signed in to another account.
pub(super) fn same_account(expected: &str, email: &str) -> Result<(), UserFacingError> {
    if expected.eq_ignore_ascii_case(email) {
        return Ok(());
    }
    let text = |lang| {
        let values = [("addr", email), ("expected", expected)];
        fmt(lang, StringKey::ReauthWrongAccount, &values)
    };
    Err(UserFacingError {
        de: text(Language::De),
        en: text(Language::En),
    })
}

impl Shell {
    pub(super) fn login(
        &mut self,
        provider: OAuthProvider,
        name: String,
        days: Option<u32>,
        from: AddedFrom,
        cx: &mut Context<Self>,
    ) {
        if self.account_name_taken(&name) {
            self.account_failed(from, &both(StringKey::AccountNameTaken), cx);
            return;
        }
        let record = account(provider, name, days);
        let Some((client, runtime)) = self
            .services
            .oauth
            .for_type(record.credential_type)
            .cloned()
            .zip(self.services.tokio())
        else {
            let missing = match provider {
                OAuthProvider::Gmail => StringKey::OauthNoGoogle,
                OAuthProvider::Microsoft => StringKey::OauthNoMicrosoft,
            };
            self.account_failed(from, &both(missing), cx);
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
                let saved = auth
                    .unwrap_or(Err(AppError::Unavailable))
                    .and_then(|signed_in| {
                        let record = signed_in_as(record, &signed_in);
                        save(&shell.services, &record, &signed_in.refresh)
                    });
                match saved {
                    Ok(id) => shell.account_added(id, from, cx),
                    Err(AppError::User(reason)) => shell.account_failed(from, &reason, cx),
                    Err(_) => {
                        shell.account_failed(from, &both(StringKey::OauthSignInFailed), cx);
                    }
                }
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
            self.settings.update(cx, |view, cx| {
                view.reauth_finished(account_id.unsigned_abs(), None, cx);
            });
            return;
        };
        let (ready, url) = tokio::sync::oneshot::channel();
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let result = runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => Err(AppError::Cancelled),
                r = authorize(client.clone(), imap_host, ready) => r.map(|signed_in| (client, signed_in)),
            }
        });
        self.oauth_task = Some(cx.spawn(async move |shell, cx| {
            let _guard = guard;
            if let Ok(url) = url.await {
                let _ = shell.update(cx, |_, cx| cx.open_url(&url));
            }
            let auth = result.await;
            let _ = shell.update(cx, |shell, cx| {
                let kept = match auth {
                    Ok(Ok((client, SignedIn { email, refresh, .. }))) => {
                        shell.signed_in_again(account_id, &client, &email, &refresh)
                    }
                    Ok(Err(AppError::User(reason))) => Err(reason),
                    _ => Err(both(StringKey::AddLoginFailed)),
                };
                let language = shell.state.read(cx).language;
                let error = kept.err().map(|error| error.localized(language).to_owned());
                if error.is_none() {
                    shell.toast_key(StringKey::ToastReauthorized, cx);
                    publish_account_changed(shell, account_id);
                    reload_accounts(shell, cx);
                }
                shell.settings.update(cx, |view, cx| {
                    view.reauth_finished(account_id.unsigned_abs(), error, cx);
                });
            });
        }));
    }

    /// Keeps the new sign-in, or says why not. The browser may be signed in
    /// to another account, whose mail does not belong here.
    pub(super) fn signed_in_again(
        &self,
        account_id: i64,
        client: &PkceOAuthClient,
        email: &str,
        refresh: &Zeroizing<String>,
    ) -> Result<(), UserFacingError> {
        let account = self.accounts.iter().find(|a| a.id == account_id);
        let Some(account) = account else {
            return Err(both(StringKey::AddLoginFailed));
        };
        same_account(&account.email, email)?;
        client
            .store_refresh_token(&format!("account:{account_id}"), refresh)
            .map_err(|_| both(StringKey::ToastNotSaved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_microsoft_accounts_get_their_server_and_a_hint() {
        let signed_in = |private_microsoft| SignedIn {
            email: "ann@example.com".to_owned(),
            refresh: Zeroizing::default(),
            access: Zeroizing::default(),
            no_calendars: false,
            private_microsoft,
        };
        let record = |private| {
            let record = account(OAuthProvider::Microsoft, "Ann".to_owned(), None);
            signed_in_as(record, &signed_in(private))
        };
        assert_eq!(record(true).smtp_host, PRIVATE_MICROSOFT_SMTP);
        assert_eq!(record(true).email, "ann@example.com");
        assert_eq!(record(false).smtp_host, "smtp.office365.com");

        let AppError::User(hint) = not_opened(true, AppError::Unavailable) else {
            panic!("no hint");
        };
        assert!(hint.en.contains("IMAP"));
        let company = not_opened(false, AppError::Unavailable);
        assert!(matches!(company, AppError::Unavailable));
    }
}
