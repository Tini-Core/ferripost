//! Connects the calendars of Google and Microsoft with a sign-in in the browser.

use std::future::Future;
use std::sync::Arc;

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent, Language, UserFacingError};
use ferripost_dav::calendar::repo::{self, CalAccountRow, CalProvider};
use ferripost_dav::dav::{DavError, DavLocation, SignIn};
use ferripost_dav::{google, microsoft};
use ferripost_mail::oauth::PkceOAuthClient;
use gpui::{Context, Task};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::accounts::both;
use super::caldav::{
    Discovery, NewSecret, describe_dav_error, discover_at, first_sync, store, stored_account,
};
use super::calendar_access::{Access, token_key};
use super::oauth::{SignedIn, same_account, sign_in};
use super::services::LiveAppServices;
use crate::settings_ui::provider_name;
use crate::shell::Shell;

/// Why the calendars were not connected.
#[derive(Debug)]
enum Problem {
    /// Also when the user closes the page or says no.
    SignIn,
    /// The user did not allow the calendars.
    NotAllowed,
    Server(DavError),
}

impl From<AppError> for Problem {
    fn from(_: AppError) -> Self {
        Self::SignIn
    }
}

impl From<DavError> for Problem {
    fn from(error: DavError) -> Self {
        Self::Server(error)
    }
}

impl Problem {
    fn describe(&self, lang: Language, provider: CalProvider) -> String {
        match self {
            Self::SignIn => t(lang, StringKey::CalSignInFailed).to_owned(),
            Self::NotAllowed => t(lang, StringKey::CalNotAllowed).to_owned(),
            Self::Server(error) => describe_dav_error(lang, provider, error),
        }
    }
}

/// The calendars of a new sign-in and the address books beside them.
struct Found {
    signed_in: SignedIn,
    calendars: Discovery,
    contacts_home: Option<String>,
}

/// `microsoft_home` is [`microsoft::HOME_URL`] outside of tests.
async fn find(
    provider: CalProvider,
    signed_in: SignedIn,
    microsoft_home: &str,
) -> Result<Found, Problem> {
    let mut account = CalAccountRow {
        provider,
        username: signed_in.email.clone(),
        ..Default::default()
    };
    let known = if provider == CalProvider::Google {
        let server = google::principal_url(&signed_in.email);
        Some(discover_at(&server, SignIn::Token(&signed_in.access)).await?)
    } else {
        account.home_url = microsoft_home.to_owned();
        None
    };
    let access = Access {
        account,
        secret: signed_in.access.clone(),
        my_addresses: Vec::new(),
    };
    let mut calendars = match known {
        Some(found) => found,
        None => Discovery {
            location: DavLocation {
                server: microsoft_home.to_owned(),
                principal: None,
                home: microsoft_home.to_owned(),
                schedule_outbox: None,
                addresses: Vec::new(),
            },
            auto_schedule: true,
            calendars: access.calendars().await?,
        },
    };
    // Both tell the guests themselves, also when the server doesn't say so.
    calendars.auto_schedule = true;
    // Calendars are worth having without the contacts.
    let contacts_home = access.contacts_home().await.ok();
    Ok(Found {
        signed_in,
        calendars,
        contacts_home,
    })
}

/// Two accounts of one provider are told apart by their addresses.
fn name_of(services: &LiveAppServices, provider: CalProvider, email: &str) -> String {
    let name = provider_name(provider).unwrap_or(email);
    let taken = services
        .calendar_accounts()
        .is_ok_and(|accounts| accounts.iter().any(|(_, other)| other == name));
    if taken { email } else { name }.to_owned()
}

/// Keeps the sign-in of an account that is known already.
fn keep_again(
    services: &LiveAppServices,
    account_id: i64,
    client: &PkceOAuthClient,
    signed_in: &SignedIn,
) -> Result<(), UserFacingError> {
    let not_saved = |_| both(StringKey::ToastNotSaved);
    let account = stored_account(services, account_id).map_err(not_saved)?;
    same_account(&account.username, &signed_in.email)?;
    client
        .store_refresh_token(&token_key(account_id), &signed_in.refresh)
        .map_err(not_saved)?;
    services
        .db()
        .write(|tx| Ok(repo::set_account_state(tx, account_id, "idle", None)?))
        .map_err(|_| both(StringKey::ToastNotSaved))
}

impl Shell {
    /// What the sign-in needs, or why it can't start.
    fn calendar_client(
        &self,
        provider: CalProvider,
        lang: Language,
    ) -> Result<(Arc<PkceOAuthClient>, tokio::runtime::Handle), String> {
        let name = provider_name(provider).unwrap_or_default();
        let client = self.services.oauth.for_calendars(provider);
        let client =
            client.ok_or_else(|| fmt(lang, StringKey::CalNotInBuild, &[("provider", name)]))?;
        let runtime = self.services.tokio();
        let runtime = runtime.ok_or_else(|| t(lang, StringKey::SyncFailed).to_owned())?;
        Ok((client.clone(), runtime))
    }

    /// Opens the browser and runs `work` until it ends or the task is dropped.
    fn in_browser<T: Send + 'static, F>(
        runtime: &tokio::runtime::Handle,
        work: impl FnOnce(oneshot::Sender<String>) -> F,
        done: impl FnOnce(&mut Self, Result<T, Problem>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()>
    where
        F: Future<Output = Result<T, Problem>> + Send + 'static,
    {
        let (ready, url) = oneshot::channel();
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let work = work(ready);
        let result = runtime.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => Err(Problem::SignIn),
                result = work => result,
            }
        });
        cx.spawn(async move |shell, cx| {
            let _guard = guard;
            if let Ok(url) = url.await {
                let _ = shell.update(cx, |_, cx| cx.open_url(&url));
            }
            let result = result.await.unwrap_or(Err(Problem::SignIn));
            let _ = shell.update(cx, |shell, cx| {
                let result = match shell.services.lock_manager().is_locked() {
                    true => Err(Problem::SignIn),
                    false => result,
                };
                done(shell, result, cx);
            });
        })
    }

    /// The form of the settings waits for the browser until it is closed.
    pub(super) fn sign_in_to_calendars(&mut self, provider: CalProvider, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let started = self
            .calendar_client(provider, lang)
            .map(|(client, runtime)| {
                let signing_in = client.clone();
                let work = |ready| async move {
                    let signed_in = sign_in(signing_in, ready).await?;
                    if signed_in.no_calendars {
                        return Err(Problem::NotAllowed);
                    }
                    find(provider, signed_in, microsoft::HOME_URL).await
                };
                Self::in_browser(
                    &runtime,
                    work,
                    move |shell, found, cx| shell.calendars_signed_in(provider, &client, found, cx),
                    cx,
                )
            });
        self.settings.update(cx, |view, cx| {
            if let Some(form) = &mut view.caldav {
                form.waits_for_browser(started);
            }
            cx.notify();
        });
    }

    fn calendars_signed_in(
        &mut self,
        provider: CalProvider,
        client: &PkceOAuthClient,
        found: Result<Found, Problem>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.state.read(cx).language;
        let kept = found
            .map_err(|problem| {
                if let Problem::Server(error) = &problem {
                    self.services.report("calendar sign-in", error);
                }
                problem.describe(lang, provider)
            })
            .and_then(|found| {
                let count = found.calendars.calendars.calendars().len();
                let email = &found.signed_in.email;
                store(
                    &self.services,
                    &name_of(&self.services, provider, email),
                    email,
                    &found.calendars,
                    &NewSecret::Refresh(provider, client, &found.signed_in.refresh),
                    found.contacts_home.as_deref(),
                )
                .map(|id| (id, count))
                .map_err(|error| error.localized(lang).to_owned())
            });
        let problem = match kept {
            Ok((id, count)) => {
                self.services.events().publish(AppEvent::CalendarsRefreshed);
                first_sync(&self.services, id);
                let text = fmt(lang, StringKey::CalConnected, &[("n", &count.to_string())]);
                self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
                None
            }
            Err(problem) => Some(problem),
        };
        self.settings.update(cx, |view, cx| {
            match (problem, &mut view.caldav) {
                (Some(problem), Some(form)) => form.waits_for_browser(Err(problem)),
                (_, form) => *form = None,
            }
            cx.notify();
        });
    }

    /// Signs in again after the provider ended the sign-in. The waiting events
    /// stay and go out afterwards.
    pub(super) fn calendar_sign_in_again(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let Ok(account) = stored_account(&self.services, account_id) else {
            self.read_failed(cx);
            return;
        };
        let provider = account.provider;
        let started = self
            .calendar_client(provider, lang)
            .map(|(client, runtime)| {
                let signing_in = client.clone();
                let work = |ready| async move {
                    let signed_in = sign_in(signing_in, ready).await?;
                    if signed_in.no_calendars {
                        return Err(Problem::NotAllowed);
                    }
                    Ok(signed_in)
                };
                let done = move |shell: &mut Self,
                                 signed_in: Result<_, Problem>,
                                 cx: &mut Context<Self>| {
                    let kept = signed_in
                        .map_err(|problem| problem.describe(lang, provider))
                        .and_then(|signed_in| {
                            keep_again(&shell.services, account_id, &client, &signed_in)
                                .map_err(|error| error.localized(lang).to_owned())
                        });
                    let problem = kept.err();
                    if problem.is_none() {
                        shell.toast_key(StringKey::ToastReauthorized, cx);
                        shell.hydrate_settings_panels(cx);
                        first_sync(&shell.services, account_id);
                    }
                    shell.settings.update(cx, |view, cx| {
                        view.calendar_signed_in(account_id, problem, cx);
                    });
                };
                Self::in_browser(&runtime, work, done, cx)
            });
        self.settings.update(cx, |view, cx| match started {
            Ok(task) => {
                view.cal_sign_in = Some((account_id, task));
                cx.notify();
            }
            Err(problem) => view.calendar_signed_in(account_id, Some(problem), cx),
        });
    }
}

#[cfg(test)]
#[path = "calendar_login_tests.rs"]
mod tests;
