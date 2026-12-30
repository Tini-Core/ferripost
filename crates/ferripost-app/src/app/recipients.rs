//! What happens while addresses are typed: contact suggestions, the matching
//! sender account, and the encryption plan for the current recipients.

use std::time::{Duration, SystemTime};

use ferripost_core::AppError;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_db::repos;
use ferripost_security::pgp::keystore::import_peer_key;
use gpui::{App, AppContext as _, Context, Entity, Subscription};

use super::ferris_writes::Desk;
use crate::composer::encryption_toggle::EncryptionEvent;
use crate::composer::recipient_input::{RecipientEvent, Suggestion};
use crate::composer::{
    Composer as _, EncryptionToggle, FromAccountPicker, RecipientField, RecipientInput,
    RecipientKeyPlan,
};
use crate::shell::Shell;

/// How many contacts the list under an address field shows.
const MAX_SUGGESTIONS: usize = 8;
/// Typing an address must not start a key search with every letter.
const PLAN_DELAY: Duration = Duration::from_millis(600);

/// What an encryption plan depends on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PlanKey {
    desk: Desk,
    account: i64,
    from: String,
    recipients: Vec<String>,
    encrypt: Option<bool>,
}

/// The plan that is shown or being worked out.
#[derive(Default)]
pub(crate) struct EncryptionPlanning {
    key: Option<PlanKey>,
    _task: Option<gpui::Task<()>>,
}

impl Shell {
    /// Connects the address fields and the encryption line of the new-mail
    /// sheet, which lives as long as the window.
    pub(crate) fn connect_new_mail_recipients(&mut self, cx: &mut Context<Self>) {
        let sheet = self.compose_sheet.read(cx);
        let fields = [RecipientField::To, RecipientField::Cc, RecipientField::Bcc]
            .map(|field| sheet.recipient_input(field));
        let toggle = sheet.encryption();
        let picker = sheet.from_picker();
        for subscription in Self::watch_recipients(Desk::NewMail, fields.to_vec(), toggle, cx) {
            subscription.detach();
        }
        self.plan_encryption_soon(Desk::NewMail, cx);
        cx.subscribe(&fields[0], |shell, _, event, cx| {
            if *event == RecipientEvent::Changed {
                shell.match_sender_to_recipient(cx);
            }
        })
        .detach();
        Self::watch_sender(Desk::NewMail, &picker, cx).detach();
    }

    /// Another sender has another key and another signature.
    pub(crate) fn watch_sender(
        desk: Desk,
        picker: &Entity<FromAccountPicker>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let mut shown = picker.read(cx).selected_account().cloned();
        cx.observe(picker, move |shell, picker, cx| {
            let selected = picker.read(cx).selected_account().cloned();
            if selected != shown {
                shown = selected;
                shell.load_signature(desk, cx);
                shell.plan_encryption_soon(desk, cx);
                shell.schedule_draft_save(cx);
            }
        })
    }

    /// Suggestions and the encryption plan for one set of address fields.
    pub(crate) fn watch_recipients(
        desk: Desk,
        fields: Vec<Entity<RecipientInput>>,
        toggle: Entity<EncryptionToggle>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        for field in fields {
            subscriptions.push(cx.subscribe(&field, move |shell, field, event, cx| {
                if let RecipientEvent::Typed(text) = event {
                    shell.suggest_contacts(field, text.clone(), cx);
                }
                shell.plan_encryption_soon(desk, cx);
            }));
        }
        subscriptions.push(
            cx.subscribe(&toggle, move |shell, toggle, event, cx| match event {
                EncryptionEvent::Changed => shell.plan_encryption_soon(desk, cx),
                EncryptionEvent::ImportKey(armored) => {
                    shell.import_recipient_key(desk, toggle, armored, cx);
                }
            }),
        );
        subscriptions
    }

    fn suggest_contacts(
        &mut self,
        field: Entity<RecipientInput>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if text.is_empty() {
            field.update(cx, |field, cx| field.set_suggestions(Vec::new(), cx));
            return;
        }
        let db = self.services.db().clone();
        let query = text.clone();
        let search = cx.background_spawn(async move {
            db.read_err(|conn| repos::suggest_contacts(conn, &query, MAX_SUGGESTIONS))
        });
        cx.spawn(async move |_, cx| {
            let Ok(found) = search.await else {
                return;
            };
            let contacts = found
                .into_iter()
                .map(|contact| Suggestion {
                    address: contact.addr,
                    name: contact.name.filter(|name| !name.trim().is_empty()),
                })
                .collect();
            let _ = field.update(cx, |field, cx| {
                // A newer letter has its own search.
                if field.text().trim() == text {
                    field.set_suggestions(contacts, cx);
                }
            });
        })
        .detach();
    }

    /// Writes as the account that last wrote to the first recipient.
    fn match_sender_to_recipient(&mut self, cx: &mut Context<Self>) {
        let to = self
            .compose_sheet
            .read(cx)
            .recipient_input(RecipientField::To);
        let Some(address) = to.read(cx).all_addresses().into_iter().next() else {
            return;
        };
        let preferred = self
            .services
            .db()
            .read_err(|conn| repos::preferred_account_for_contact(conn, &address))
            .ok()
            .flatten();
        if preferred.is_some() {
            self.compose_sheet.update(cx, |sheet, cx| {
                sheet.auto_switch_sender(preferred, &address, cx);
            });
        }
    }

    /// The account and the address that a mail is written as.
    pub(crate) fn sender_at(&self, desk: Desk, cx: &App) -> Option<(i64, String)> {
        let picker = match desk {
            Desk::NewMail => self.compose_sheet.read(cx).from_picker(),
            Desk::Reply => self
                .email_sheet
                .read(cx)
                .reply_card()?
                .read(cx)
                .sender_picker(),
            Desk::FollowUp => return None,
        };
        let sender = picker.read(cx).selected_account()?.clone();
        Some((sender.id, sender.email))
    }

    fn encryption_desk(
        &self,
        desk: Desk,
        cx: &App,
    ) -> Option<(Entity<EncryptionToggle>, Vec<String>)> {
        match desk {
            Desk::NewMail => {
                let sheet = self.compose_sheet.read(cx);
                Some((sheet.encryption(), sheet.recipient_addresses(cx)))
            }
            Desk::Reply => {
                let card = self.email_sheet.read(cx).reply_card()?;
                let card = card.read(cx);
                Some((card.encryption(), card.recipient_addresses(cx)))
            }
            Desk::FollowUp => None,
        }
    }

    /// Works out whether the mail can be encrypted, shortly after the last
    /// change.
    pub(crate) fn plan_encryption_soon(&mut self, desk: Desk, cx: &mut Context<Self>) {
        let Some(((toggle, mut recipients), (account, from))) =
            self.encryption_desk(desk, cx).zip(self.sender_at(desk, cx))
        else {
            return;
        };
        for address in &mut recipients {
            *address = address.trim().to_lowercase();
        }
        recipients.sort();
        recipients.dedup();
        let key = PlanKey {
            desk,
            account,
            from,
            recipients,
            encrypt: toggle.read(cx).encrypt(),
        };
        if self.encryption_planning.key.as_ref() == Some(&key) {
            return;
        }
        if key.recipients.is_empty() {
            self.encryption_planning = EncryptionPlanning {
                key: Some(key),
                _task: None,
            };
            toggle.update(cx, |toggle, cx| toggle.set_plan(None, cx));
            return;
        }
        let services = self.services.clone();
        let wanted = key.clone();
        let task = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(PLAN_DELAY).await;
            let plan = cx
                .background_spawn(async move {
                    services.plan_encryption(
                        wanted.account,
                        wanted.from,
                        wanted.recipients,
                        wanted.encrypt,
                    )
                })
                .await;
            let _ = shell.update(cx, |shell, cx| match plan {
                Ok(plan) => {
                    let mut shown = RecipientKeyPlan::from_summary(&plan.summary);
                    shown.post_quantum = plan.post_quantum;
                    toggle.update(cx, |toggle, cx| toggle.set_plan(Some(shown), cx));
                }
                // The next change tries again.
                Err(_) => shell.encryption_planning.key = None,
            });
        });
        self.encryption_planning = EncryptionPlanning {
            key: Some(key),
            _task: Some(task),
        };
    }

    /// Stores a pasted recipient key and checks the mail again.
    fn import_recipient_key(
        &mut self,
        desk: Desk,
        toggle: Entity<EncryptionToggle>,
        armored: &str,
        cx: &mut Context<Self>,
    ) {
        let language = self.state.read(cx).language;
        let store = self.services.pgp_key_store().as_ref();
        let result = import_peer_key(store, armored, SystemTime::now());
        toggle.update(cx, |toggle, cx| match result {
            Ok(addresses) if toggle.is_missing_any(&addresses) => toggle.close_add_key(cx),
            Ok(addresses) => {
                let list = addresses.join(", ");
                let note = fmt(
                    language,
                    StringKey::PgpComposeKeyOther,
                    &[("addrs", list.as_str())],
                );
                toggle.set_import_note(Some(note), cx);
            }
            Err(error) => {
                toggle.set_import_note(
                    Some(match error {
                        AppError::User(message) => message.localized(language).to_owned(),
                        _ => t(language, StringKey::SyncFailed).to_owned(),
                    }),
                    cx,
                );
            }
        });
        self.encryption_planning.key = None;
        self.plan_encryption_soon(desk, cx);
    }
}
