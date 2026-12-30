//! Changes in the settings to the addresses an account writes from, and to the
//! mailboxes of others that its sign-in opens.

use std::sync::Arc;

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{EmailAddress, UserFacingError};
use ferripost_db::DbError;
use ferripost_db::repos::{
    self, AccountRecord, AccountUpdate, NewSharedMailbox, Provider, SharedMailbox, SharedRoot,
};
use ferripost_mail::imap::{find_shared_mailboxes, sign_in_rejected};
use gpui::Context;
use tokio_util::sync::CancellationToken;

use super::accounts::{both, not_added, publish_account_changed, reload_accounts};
use super::services::LiveAppServices;
use crate::settings_ui::{MailboxChoice, SharedOffer};
use crate::shell::Shell;

/// How the mailboxes that others share with an account can be found.
pub(super) fn offer(account: &AccountRecord) -> SharedOffer {
    match account.provider {
        _ if account.shared.is_some() => SharedOffer::None,
        Provider::Imap => SharedOffer::Search,
        // It opens them under their address, but lists them nowhere.
        Provider::Microsoft => SharedOffer::ByAddress,
        Provider::Gmail | Provider::Proton => SharedOffer::None,
    }
}

/// What the server shares with the account, without what is added already.
async fn search(
    services: &LiveAppServices,
    account: &AccountRecord,
    known: &[SharedRoot],
) -> Result<Vec<MailboxChoice>, UserFacingError> {
    let cancel = CancellationToken::new();
    let found = async {
        let sessions = services.mail_sessions();
        let session = sessions.connect(services, account, &cancel).await?;
        find_shared_mailboxes(session.as_ref(), &cancel).await
    };
    let found = found.await.map_err(|error| {
        both(if error == sign_in_rejected() {
            StringKey::AccountSignInFailed
        } else {
            StringKey::AccountServerFailed
        })
    })?;
    Ok(found
        .into_iter()
        .filter(|mailbox| !known.iter().any(|root| root.path == mailbox.root))
        .map(|mailbox| {
            let root = SharedRoot {
                path: mailbox.root,
                delimiter: mailbox.delimiter,
            };
            MailboxChoice::found(mailbox.name, root)
        })
        .collect())
}

/// Whether the sign-in of the account opens a mailbox that has no folder of
/// its own there.
async fn opens(
    services: &LiveAppServices,
    account: &AccountRecord,
    email: &str,
) -> Result<(), UserFacingError> {
    let cancel = CancellationToken::new();
    let mailbox = AccountRecord {
        email: email.to_owned(),
        shared: Some(SharedMailbox {
            login_id: account.id,
            login_email: account.email.clone(),
            root: None,
        }),
        ..account.clone()
    };
    let opened = async {
        let sessions = services.mail_sessions();
        let session = sessions.connect(services, &mailbox, &cancel).await?;
        session.list_folders(&cancel).await
    };
    match opened.await {
        Ok(folders) if !folders.is_empty() => Ok(()),
        Ok(_) => Err(both(StringKey::SetSharedRefused)),
        Err(error) if error == sign_in_rejected() => Err(both(StringKey::SetSharedRefused)),
        Err(_) => Err(both(StringKey::AccountServerFailed)),
    }
}

impl Shell {
    pub(super) fn name_sender(
        &mut self,
        account_id: i64,
        sender_id: Option<i64>,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let name = name.trim();
        self.save_setting(cx, |tx| match sender_id {
            Some(sender) => repos::rename_sender_address(tx, sender, name),
            None => {
                let update = AccountUpdate {
                    display_name: Some((!name.is_empty()).then(|| name.to_owned())),
                    ..Default::default()
                };
                repos::update_account(tx, account_id, &update).map(|_| ())
            }
        });
        reload_accounts(self, cx);
    }

    pub(super) fn add_sender(
        &mut self,
        account_id: i64,
        email: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let added = self
            .services
            .db()
            .write(|tx| repos::add_sender_address(tx, account_id, email, name));
        let error = added.err().map(|error| match error {
            DbError::InvalidInput(_) => both(StringKey::SetSenderInvalid),
            DbError::EmailTaken => both(StringKey::SetSenderKnown),
            _ => both(StringKey::ToastNotSaved),
        });
        let language = self.state.read(cx).language;
        let error = error.map(|error| error.localized(language).to_owned());
        self.settings
            .update(cx, |view, cx| view.sender_added(error, cx));
        reload_accounts(self, cx);
    }

    pub(super) fn find_shared(&self, account_id: i64, cx: &mut Context<Self>) {
        let account = self.accounts.iter().find(|a| a.id == account_id).cloned();
        let Some((account, runtime)) = account.zip(self.services.tokio()) else {
            self.shared_found(account_id, Err(both(StringKey::AccountServerFailed)), cx);
            return;
        };
        let known: Vec<SharedRoot> = self
            .accounts
            .iter()
            .filter(|other| other.shared.is_some() && other.login_id() == account_id)
            .filter_map(|other| other.shared_root().cloned())
            .collect();
        let services = Arc::clone(&self.services);
        let found = runtime.spawn(async move { search(&services, &account, &known).await });
        cx.spawn(async move |shell, cx| {
            let found = found.await;
            let found = found.unwrap_or_else(|_| Err(both(StringKey::AccountServerFailed)));
            let _ = shell.update(cx, |shell, cx| shell.shared_found(account_id, found, cx));
        })
        .detach();
    }

    fn shared_found(
        &self,
        account_id: i64,
        found: Result<Vec<MailboxChoice>, UserFacingError>,
        cx: &mut Context<Self>,
    ) {
        let language = self.state.read(cx).language;
        let found = found.map_err(|error| error.localized(language).to_owned());
        self.settings.update(cx, |view, cx| {
            view.shared_found(account_id.unsigned_abs(), found, cx);
        });
    }

    /// Adds a mailbox once it is known to open.
    pub(super) fn open_shared(
        &mut self,
        account_id: i64,
        mut mailbox: MailboxChoice,
        cx: &mut Context<Self>,
    ) {
        mailbox.email = mailbox.email.trim().to_owned();
        if EmailAddress::parse(&mailbox.email).is_err() {
            self.shared_added(account_id, Err(both(StringKey::SetSenderInvalid)), cx);
            return;
        }
        if mailbox.root.is_some() {
            // The server just listed it.
            let added = self.store_shared(account_id, &mailbox);
            self.shared_added(account_id, added, cx);
            return;
        }
        let account = self.accounts.iter().find(|a| a.id == account_id).cloned();
        let Some((account, runtime)) = account.zip(self.services.tokio()) else {
            self.shared_added(account_id, Err(both(StringKey::AccountServerFailed)), cx);
            return;
        };
        let services = Arc::clone(&self.services);
        let email = mailbox.email.clone();
        let opened = runtime.spawn(async move { opens(&services, &account, &email).await });
        cx.spawn(async move |shell, cx| {
            let opened = opened.await;
            let opened = opened.unwrap_or_else(|_| Err(both(StringKey::AccountServerFailed)));
            let _ = shell.update(cx, |shell, cx| {
                let added = opened.and_then(|()| shell.store_shared(account_id, &mailbox));
                shell.shared_added(account_id, added, cx);
            });
        })
        .detach();
    }

    fn store_shared(
        &self,
        login_id: i64,
        mailbox: &MailboxChoice,
    ) -> Result<(i64, String), UserFacingError> {
        let mut new = NewSharedMailbox {
            login_id,
            email: mailbox.email.clone(),
            account_name: mailbox
                .email
                .split('@')
                .next()
                .unwrap_or_default()
                .to_owned(),
            root: mailbox.root.clone(),
            created_at: chrono::Local::now().timestamp_millis(),
        };
        // The user can choose a better name afterwards.
        if self.account_name_taken(&new.account_name) {
            new.account_name.clone_from(&new.email);
        }
        let added = self
            .services
            .db()
            .write(|tx| repos::add_shared_mailbox(tx, &new));
        added
            .map(|id| (id, new.email))
            .map_err(|error| not_added(&error))
    }

    fn shared_added(
        &mut self,
        login_id: i64,
        added: Result<(i64, String), UserFacingError>,
        cx: &mut Context<Self>,
    ) {
        let language = self.state.read(cx).language;
        let error = match added {
            Ok((id, email)) => {
                reload_accounts(self, cx);
                publish_account_changed(self, id);
                self.load_mailbox(cx);
                self.refresh_sidebar_folders(cx);
                let text = fmt(language, StringKey::ToastSharedAdded, &[("addr", &email)]);
                self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
                None
            }
            Err(error) => Some(error.localized(language).to_owned()),
        };
        self.settings.update(cx, |view, cx| {
            view.shared_added(login_id.unsigned_abs(), error, cx);
        });
    }
}
