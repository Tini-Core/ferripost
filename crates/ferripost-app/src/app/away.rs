//! Out-of-office replies, from the settings page to the mail server and back.

use std::sync::Arc;

use chrono::NaiveDate;
use ferripost_core::UserFacingError;
use ferripost_core::i18n::StringKey;
use ferripost_db::repos::{self, AccountRecord, Provider};
use ferripost_mail::away::{self, AwayError, AwayState};
use gpui::Context;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::accounts::{both, reload_accounts};
use super::background::network::resolve_imap_config;
use super::services::LiveAppServices;
use crate::settings_ui::{AwayOffer, AwayRequest};
use crate::shell::Shell;

/// Where the reply of an account is set. The sign-ins of the large providers
/// don't cover it, but their websites have it.
pub(super) fn offer(account: &AccountRecord) -> AwayOffer {
    match account.provider {
        _ if account.shared.is_some() => AwayOffer::None,
        Provider::Imap => AwayOffer::Server,
        Provider::Gmail => AwayOffer::Website("https://support.google.com/mail/answer/25922"),
        Provider::Microsoft => AwayOffer::Website(
            "https://support.microsoft.com/topic/0c193ab0-b9e1-4058-84be-a5b014242290",
        ),
        Provider::Proton => AwayOffer::Website("https://proton.me/support/auto-reply"),
    }
}

/// The days of a reply that is on, as far as this computer knows. It only
/// saves asking the server, which has the last word.
#[derive(Serialize, Deserialize)]
struct StoredDays {
    /// An account that is added later can get the same number.
    email: String,
    first: NaiveDate,
    last: NaiveDate,
}

fn days_key(account_id: i64) -> String {
    format!("away.{account_id}")
}

pub(super) fn stored_days(
    services: &LiveAppServices,
    account: &AccountRecord,
) -> Option<(NaiveDate, NaiveDate)> {
    let key = days_key(account.id);
    let stored = services.db().read(|conn| repos::get_setting(conn, &key));
    let days: StoredDays = serde_json::from_str(&stored.ok()??).ok()?;
    (days.email == account.email).then_some((days.first, days.last))
}

/// Why it did not work. `changing` tells whether something was to be changed.
fn explain(error: &AwayError, changing: bool) -> UserFacingError {
    both(match error {
        AwayError::NoAnswer => StringKey::SetAwayNoAnswer,
        AwayError::NotOffered => StringKey::SetAwayNotOffered,
        AwayError::SignIn => StringKey::SetAwaySignIn,
        AwayError::Refused | AwayError::Clash(_) => StringKey::SetAwayRefused,
        AwayError::Connection(_) if changing => StringKey::SetAwayUnsure,
        AwayError::Connection(_) => StringKey::SetAwayReadFailed,
    })
}

async fn ask(
    services: &LiveAppServices,
    account: &AccountRecord,
    request: &AwayRequest,
) -> Result<AwayState, UserFacingError> {
    let failed = |_| both(StringKey::SetAwayReadFailed);
    let mut config = resolve_imap_config(services, account, None).map_err(failed)?;
    let imap_port = std::mem::replace(&mut config.port, away::SIEVE_PORT);
    let cancel = CancellationToken::new();
    let answer = match request {
        AwayRequest::Read => away::read(&config, &cancel).await,
        AwayRequest::TurnOff => away::turn_off(&config, &cancel).await,
        AwayRequest::TurnOn(reply) => {
            let addresses = services
                .db()
                .read(|conn| repos::addresses_of_account(conn, account.id))
                .map_err(|_| both(StringKey::SetAwayRefused))?;
            away::turn_on(&config, reply, &addresses, &chrono::Local, &cancel).await
        }
    };
    match answer {
        Err(AwayError::NoAnswer)
            if !ferripost_mail::smtp::can_reach(&config.host, imap_port, &cancel).await =>
        {
            Err(both(StringKey::SetAwayReadFailed))
        }
        answer => answer.map_err(|error| explain(&error, *request != AwayRequest::Read)),
    }
}

impl Shell {
    pub(super) fn ask_for_away(
        &mut self,
        account_id: i64,
        request: AwayRequest,
        cx: &mut Context<Self>,
    ) {
        let account = self.accounts.iter().find(|a| a.id == account_id).cloned();
        let Some((account, runtime)) = account.zip(self.services.tokio()) else {
            let failed = Err(both(StringKey::SetAwayReadFailed));
            self.away_answered(account_id, failed, cx);
            return;
        };
        let changing = request != AwayRequest::Read;
        let services = Arc::clone(&self.services);
        let answer = runtime.spawn(async move { ask(&services, &account, &request).await });
        cx.spawn(async move |shell, cx| {
            let answer = answer.await.unwrap_or_else(|_| {
                Err(explain(
                    &AwayError::Connection(ferripost_core::AppError::Unavailable),
                    changing,
                ))
            });
            let _ = shell.update(cx, |shell, cx| {
                shell.away_answered(account_id, answer, cx);
            });
        })
        .detach();
    }

    pub(super) fn away_answered(
        &mut self,
        account_id: i64,
        answer: Result<AwayState, UserFacingError>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(state) = &answer {
            self.store_away_days(account_id, state, cx);
        }
        let language = self.state.read(cx).language;
        let answer = answer.map_err(|error| error.localized(language).to_owned());
        self.settings.update(cx, |view, cx| {
            view.away_answered(account_id.unsigned_abs(), answer, cx);
        });
    }

    fn store_away_days(&mut self, account_id: i64, state: &AwayState, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
            return;
        };
        let days = state.reply.as_ref().filter(|_| state.on);
        let days = days.and_then(|reply| {
            serde_json::to_string(&StoredDays {
                email: account.email.clone(),
                first: reply.first_day,
                last: reply.last_day,
            })
            .ok()
        });
        let key = days_key(account_id);
        self.save_setting(cx, |tx| match &days {
            Some(days) => repos::set_setting(tx, &key, days),
            None => repos::delete_setting(tx, &key).map(|_| ()),
        });
        reload_accounts(self, cx);
    }
}
