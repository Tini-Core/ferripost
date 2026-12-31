//! Calendars, contacts, tasks and invitations in the settings.

use ferripost_core::i18n::{self, StringKey, t};
use ferripost_dav::calendar::repo as cal_repo;
use ferripost_dav::contacts as card_repo;
use ferripost_dav::vtodo;
use ferripost_db::repos;
use gpui::Context;
use zeroize::Zeroizing;

use super::calendar_access::{password_label, secret_label, token_key};
use crate::settings_ui::CalendarAction;
use crate::shell::Shell;

impl Shell {
    pub(super) fn handle_calendar_action(
        &mut self,
        action: CalendarAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            CalendarAction::SetVisible {
                calendar_id,
                visible,
            } => {
                self.save_switch(cx, |tx| {
                    Ok(cal_repo::set_calendar_visible(tx, calendar_id, visible)?)
                });
                self.reload_calendars(cx);
            }

            CalendarAction::Refresh { account_id } => {
                let services = self.services.clone();
                // Shows when it ended through `CalendarsRefreshed`.
                super::background::spawn_dedicated(
                    "ferripost-caldav-refresh",
                    move || async move {
                        let _ = super::caldav::sync_account_now(&services, account_id).await;
                    },
                );
                self.settings.update(cx, |view, cx| {
                    for account in &mut view.cal_account_cards {
                        if account.id == account_id {
                            account.state = "syncing".into();
                        }
                    }
                    cx.notify();
                });
            }

            CalendarAction::Test { account_id } => {
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let services = self.services.clone();
                let provider = super::caldav::stored_account(&services, account_id)
                    .map(|account| account.provider)
                    .unwrap_or_default();
                let work = runtime
                    .spawn(async move { super::caldav::test_account(&services, account_id).await });
                cx.spawn(async move |shell, cx| {
                    let result = work.await;
                    let _ = shell.update(cx, |shell, cx| {
                        let lang = shell.state.read(cx).language;
                        let problem = match result {
                            Ok(Ok(count)) => {
                                let n = count.to_string();
                                let text = i18n::fmt(lang, StringKey::CalTestOk, &[("n", &n)]);
                                let now = chrono::Local::now().timestamp_millis();
                                shell.push_info_toast(text, now, cx);
                                None
                            }
                            Ok(Err(error)) => {
                                Some(super::caldav::describe_dav_error(lang, provider, &error))
                            }
                            Err(_) => Some(t(lang, StringKey::SyncFailed).to_owned()),
                        };
                        shell.settings.update(cx, |view, cx| {
                            let account = view
                                .cal_account_cards
                                .iter_mut()
                                .find(|account| account.id == account_id);
                            if let Some(account) = account {
                                account.busy = false;
                                account.problem = problem;
                            }
                            cx.notify();
                        });
                    });
                })
                .detach();
            }

            CalendarAction::UpdatePassword {
                account_id,
                password,
            } => {
                let label = password_label(account_id);
                let password = super::accounts::without_spaces(&password);
                let secret = Zeroizing::new(password.as_bytes().to_vec());
                let saved = self.services.vault().put(&label, secret).is_ok()
                    && self
                        .services
                        .db()
                        .write(|tx| Ok(cal_repo::set_account_state(tx, account_id, "idle", None)?))
                        .is_ok();
                if !saved {
                    self.save_failed(cx);
                    return;
                }
                self.toast_key(StringKey::ToastCredUpdated, cx);
                self.hydrate_settings_panels(cx);
                self.handle_calendar_action(CalendarAction::Refresh { account_id }, cx);
            }

            CalendarAction::SignInAgain { account_id } => {
                self.calendar_sign_in_again(account_id, cx);
            }

            CalendarAction::Remove { account_id } => {
                // The password goes last, and is queued for that: an account
                // that could not be removed still needs it.
                let provider = super::caldav::stored_account(&self.services, account_id)
                    .map(|account| account.provider)
                    .unwrap_or_default();
                let label = secret_label(provider, account_id);
                let removed = self.save_setting(cx, |tx| {
                    cal_repo::delete_cal_account(tx, account_id)?;
                    repos::record_pending_vault_delete(tx, &label)
                });
                if removed {
                    // A token in memory would open the account a little longer.
                    if let Some(client) = self.services.oauth.for_calendars(provider)
                        && let Err(error) = client.forget(&token_key(account_id))
                    {
                        self.services.report("old calendar sign-in", &error);
                    }
                    let vault = self.services.vault().clone();
                    let swept = self
                        .services
                        .db()
                        .write_err(|tx| repos::sweep_pending_vault_deletes(tx, vault.as_ref()));
                    if let Err(error) = swept {
                        self.services.report("old password in the Keychain", &error);
                    }
                }
                self.reload_calendars(cx);
                self.hydrate_settings_panels(cx);
            }

            CalendarAction::SetContactsSync {
                account_id,
                enabled,
            } => self.set_contacts_sync(account_id, enabled, cx),

            CalendarAction::SetAddressBookEnabled {
                addressbook_id,
                enabled,
            } => {
                let saved = self.services.db().write(|tx| {
                    Ok(card_repo::set_addressbook_enabled(
                        tx,
                        addressbook_id,
                        enabled,
                    )?)
                });
                match saved {
                    Ok(()) => self.services.calendar_sync.request(),
                    Err(_) => self.save_failed(cx),
                }
                self.hydrate_settings_panels(cx);
            }

            CalendarAction::SetTasksCalendar { calendar_id } => {
                self.save_switch(cx, |tx| vtodo::set_tasks_calendar(tx, calendar_id));
                super::caldav::sync_tasks_soon(&self.services);
                self.load_tasks(cx);
            }

            CalendarAction::SetInvitationSender { account_id, sender } => {
                self.save_switch(cx, |tx| {
                    Ok(cal_repo::set_invitation_sender(
                        tx,
                        account_id,
                        Some(&sender),
                    )?)
                });
                self.reload_calendars(cx);
            }

            CalendarAction::SaveInvitePrefs {
                guest_updates,
                jitsi_server,
                rooms_json,
            } => {
                self.save_setting(cx, |tx| {
                    repos::set_setting(tx, "calendar.guestUpdates", &guest_updates)?;
                    for (key, value) in [
                        ("meetings.jitsiServer", &jitsi_server),
                        ("meetings.rooms", &rooms_json),
                    ] {
                        if let Some(value) = value {
                            repos::set_setting(tx, key, value)?;
                        }
                    }
                    Ok(())
                });
            }
        }
    }
}
