//! Reaches the server of a calendar account: with its password, or with the
//! token of a sign-in in the browser. Only this file knows which service
//! speaks which language.

use std::collections::HashMap;
use std::sync::Arc;

use ferripost_core::AppError;
use ferripost_dav::calendar::repo::{CalAccountRow, CalProvider};
use ferripost_dav::calendar::sync::{
    CalendarListOutcome, CalendarServer as _, SyncFailure, sync_account,
};
use ferripost_dav::contacts_sync::{
    ContactsSource, ContactsSyncError, find_address_books, sync_contacts,
};
use ferripost_dav::dav::{DavError, SignIn};
use ferripost_dav::google::{self, GoogleClient};
use ferripost_dav::itip;
use ferripost_dav::microsoft::{GraphClient, Myself};
use ferripost_mail::oauth::{PkceOAuthClient, ReqwestTokenExchange};
use rusqlite::Connection;
use zeroize::Zeroizing;

use super::services::LiveAppServices;

/// Vault label of the password of a calendar account.
pub(super) fn password_label(account_id: i64) -> String {
    format!("cal-account:{account_id}:password")
}

/// Names the browser sign-in of a calendar account.
pub(super) fn token_key(account_id: i64) -> String {
    format!("cal-account:{account_id}")
}

/// Vault label of whatever opens a calendar account.
pub(super) fn secret_label(provider: CalProvider, account_id: i64) -> String {
    match provider {
        CalProvider::CalDav => password_label(account_id),
        _ => PkceOAuthClient::refresh_key(&token_key(account_id)),
    }
}

/// A calendar account and what opens its server.
pub(super) struct Access {
    pub account: CalAccountRow,
    pub secret: Zeroizing<String>,
    /// Every address of the user, whichever account it belongs to.
    pub my_addresses: Vec<String>,
}

impl Access {
    /// [`DavError::Auth`] when the user has to sign in first.
    pub(super) async fn open(
        services: &LiveAppServices,
        account_id: i64,
    ) -> Result<Self, DavError> {
        let account =
            super::caldav::stored_account(services, account_id).map_err(|_| DavError::NoService)?;
        let secret = match account.provider {
            CalProvider::CalDav => {
                let label = password_label(account_id);
                let password = super::background::vault_string(services, &label);
                Zeroizing::new(password.map_err(|_| DavError::Auth)?)
            }
            provider => {
                let client = services.oauth.for_calendars(provider);
                let client = client.ok_or(DavError::Auth)?;
                let unreachable = |_| DavError::Transport("no answer to the sign-in".to_owned());
                let exchange = Arc::new(ReqwestTokenExchange::new().map_err(unreachable)?);
                let token = client.access_token(&token_key(account_id), exchange).await;
                token.map_err(|error| match error {
                    AppError::PolicyDenied => DavError::Auth,
                    error => unreachable(error),
                })?
            }
        };
        let my_addresses = services
            .db()
            .read(|conn| Ok(itip::my_addresses(conn)?))
            .map_err(|_| DavError::NoService)?;
        Ok(Self {
            account,
            secret,
            my_addresses: my_addresses.into_iter().collect(),
        })
    }

    pub(super) fn sign_in(&self) -> SignIn<'_> {
        match self.account.provider {
            CalProvider::CalDav => SignIn::Password {
                username: &self.account.username,
                password: &self.secret,
            },
            _ => SignIn::Token(&self.secret),
        }
    }

    fn graph(&self) -> Result<GraphClient, DavError> {
        let me = Myself {
            address: self.account.username.to_lowercase(),
            others: self.my_addresses.clone(),
        };
        GraphClient::new(&self.secret, &self.account.home_url, me)
    }

    pub(super) async fn calendars(&self) -> Result<CalendarListOutcome, DavError> {
        let home = &self.account.home_url;
        match self.account.provider {
            CalProvider::Microsoft => self.graph()?.calendars(home).await,
            _ => self.sign_in().client(home)?.calendars(home).await,
        }
    }

    /// Sends what is waiting and fetches what is new.
    pub(super) async fn sync(&self, db: &Connection, now_ms: i64) -> Result<(), SyncFailure> {
        let account = &self.account;
        match account.provider {
            CalProvider::Microsoft => {
                sync_account(db, &self.graph()?, account, false, now_ms).await
            }
            _ => {
                let client = self.sign_in().client(&account.home_url)?;
                sync_account(db, &client, account, false, now_ms).await
            }
        }
        .map(|_| ())
    }

    pub(super) async fn sync_contacts(
        &self,
        db: &Connection,
        now_ms: i64,
    ) -> Result<(), ContactsSyncError> {
        let id = self.account.id;
        match self.account.provider {
            CalProvider::CalDav => {
                sync_contacts(db, id, ContactsSource::CardDav(self.sign_in()), now_ms).await
            }
            CalProvider::Google => {
                let google = GoogleClient::new(&self.secret);
                sync_contacts(db, id, ContactsSource::Google(&google), now_ms).await
            }
            CalProvider::Microsoft => {
                let graph = self.graph()?;
                sync_contacts(db, id, ContactsSource::Microsoft(&graph), now_ms).await
            }
        }
    }

    /// Where the address books of the account are.
    pub(super) async fn contacts_home(&self) -> Result<String, DavError> {
        let account = &self.account;
        let (server, principal) = match account.provider {
            CalProvider::CalDav => (
                account.server_url.as_str(),
                account.principal_url.as_deref(),
            ),
            CalProvider::Google => (google::CONTACTS_URL, None),
            CalProvider::Microsoft => return Ok(account.home_url.clone()),
        };
        let found = find_address_books(server, principal, self.sign_in()).await?;
        Ok(found.home)
    }

    /// When people are busy. `None` when the server cannot be asked.
    pub(super) async fn free_busy(
        &self,
        request: &itip::FreeBusyRequestOptions,
    ) -> Result<Option<HashMap<String, Vec<itip::BusyInterval>>>, DavError> {
        let (people, start, end) = (&request.attendees, request.range_start, request.range_end);
        let busy = match self.account.provider {
            CalProvider::CalDav => {
                let Some(outbox) = &self.account.schedule_outbox_url else {
                    return Ok(None);
                };
                let client = self.sign_in().client(outbox)?;
                itip::ask_free_busy(&client, outbox, request).await?
            }
            CalProvider::Google => {
                let google = GoogleClient::new(&self.secret);
                google.free_busy(people, start, end).await?
            }
            CalProvider::Microsoft => self.graph()?.free_busy(people, start, end).await?,
        };
        Ok(Some(busy))
    }
}
