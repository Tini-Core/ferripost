//! Which outgoing mail is encrypted: user settings, own keys, and the search
//! for recipient keys. The composer shows the same plan that sending uses.
//!
//! Everything here may read the network, so it runs off the UI thread.

use std::sync::Arc;
use std::time::SystemTime;

use ferripost_core::policy_locked;
use ferripost_core::{AccountId, AppError, KeyLookup, ORG_CONFIG, OrgPolicy};
use ferripost_db::repos::{self, AccountRecord};
use ferripost_security::mail_security::{
    EnvelopeOptions, OutgoingRecipients, OutgoingSecuritySummary, PlanInput, ProtectedWireMessage,
    RecipientKeyState, preview_outgoing_security, protect_envelope_with_policy,
};
use ferripost_security::pgp::keystore::{self, PgpKeyStore};
#[cfg(not(test))]
use ferripost_security::pgp::lookup::HttpsKeyLookupFetch;
use ferripost_security::pgp::lookup::{KeyLookupClient, KeyLookupFetch, MissCache};

use super::services::LiveAppServices;

const DEFAULT_KEYSERVER: &str = "keys.openpgp.org";

/// The network side of the key search.
#[derive(Default)]
pub(crate) struct KeyDiscovery {
    misses: MissCache,
    /// Tests stay offline unless they bring their own answers.
    #[cfg(test)]
    pub(crate) answers: std::sync::Mutex<Option<Arc<dyn KeyLookupFetch>>>,
}

impl KeyDiscovery {
    #[cfg(not(test))]
    fn fetch(&self) -> Option<Arc<dyn KeyLookupFetch>> {
        Some(Arc::new(HttpsKeyLookupFetch::new().ok()?))
    }

    #[cfg(test)]
    fn fetch(&self) -> Option<Arc<dyn KeyLookupFetch>> {
        self.answers.lock().ok()?.clone()
    }
}

/// The plan of one mail, with what the composer shows beyond it.
#[derive(Clone, Debug)]
pub struct EncryptionPlan {
    pub summary: OutgoingSecuritySummary,
    /// Every recipient key can also be used with the post-quantum algorithm.
    pub post_quantum: bool,
}

impl LiveAppServices {
    fn user_switch(&self, key: &str) -> Option<bool> {
        let value = self
            .db()
            .read_err(|conn| repos::get_setting(conn, key))
            .ok()
            .flatten()?;
        Some(value != "0")
    }

    /// The organization's policy with the user's own choices filled in where
    /// the organization leaves them open.
    fn encryption_policy(&self) -> OrgPolicy {
        let mut policy = ORG_CONFIG.encryption.clone();
        if !policy_locked("pgp.encryptDefault") {
            policy.encrypt_by_default = self
                .user_switch("pgp.encryptDefault")
                .or(policy.encrypt_by_default);
        }
        if !policy_locked("pgp.autocrypt") {
            policy.autocrypt = self.user_switch("pgp.autocrypt").or(policy.autocrypt);
        }
        if !policy_locked("pgp.keyLookup") {
            let chosen = self
                .db()
                .read_err(|conn| repos::get_setting(conn, "pgp.keyLookup"))
                .ok()
                .flatten();
            policy.key_lookup = chosen
                .as_deref()
                .and_then(KeyLookup::from_stored)
                .or(policy.key_lookup);
        }
        policy
    }

    /// Creates the account's own key when Autocrypt is on and there is none.
    /// An expired key is for the user to extend or replace: a second identity
    /// next to it would only confuse the recipients. A shared mailbox gets none:
    /// answers encrypted for it would be closed to everyone else who reads it.
    fn ensure_own_key(&self, account: &AccountRecord, policy: &OrgPolicy) {
        if policy.autocrypt == Some(false) || account.shared.is_some() {
            return;
        }
        let Ok(id) = AccountId::try_from(account.id) else {
            return;
        };
        let store = self.pgp_key_store().as_ref();
        // Unknown is not the same as none: a second key would be made.
        let Ok(own) = store.list_own() else {
            return;
        };
        let known = own.iter().any(|key| {
            let mut user_ids = key.user_ids.iter();
            key.account_id == Some(id)
                || user_ids.any(|user| user.to_lowercase().contains(&account.email.to_lowercase()))
        });
        if known {
            return;
        }
        let made = keystore::generate_own_key(
            store,
            self.vault().as_ref(),
            Some(id),
            account.display_name.as_deref(),
            &account.email,
            SystemTime::now(),
        );
        if let Err(error) = made {
            // The mail still goes out, just without a key.
            self.report("new encryption key", &error);
        }
    }

    /// Looks up missing recipient keys with the recipient's provider and the
    /// key server, as the settings allow. Found keys are kept.
    fn look_up_keys(&self, recipients: &[String], policy: &OrgPolicy) {
        let mode = policy.key_lookup.unwrap_or(KeyLookup::WkdAndKeyserver);
        if mode == KeyLookup::Off {
            return;
        }
        // A setting that can't be read counts as "Local only".
        let local_only = self
            .db()
            .read_err(|conn| repos::get_setting(conn, "privacy.localOnly"))
            .map_or(true, |value| value.is_some_and(|value| value != "0"));
        if local_only {
            return;
        }
        let Some(fetch) = self.key_discovery.fetch() else {
            return;
        };
        let host = policy.keyserver.as_deref().unwrap_or(DEFAULT_KEYSERVER);
        let client = KeyLookupClient::new(
            self.pgp_key_store().as_ref(),
            fetch.as_ref(),
            mode,
            local_only,
            host,
        )
        .with_misses(self.key_discovery.misses.clone());
        for address in recipients {
            client.find_recipient_key(address, SystemTime::now());
        }
    }

    /// Plans a mail for the composer. Missing keys are part of the answer,
    /// never an error.
    pub(crate) fn plan_encryption(
        &self,
        account_id: i64,
        from: String,
        recipients: Vec<String>,
        encrypt: Option<bool>,
    ) -> Result<EncryptionPlan, AppError> {
        let account = self.account_for_encryption(account_id)?;
        let policy = self.encryption_policy();
        self.ensure_own_key(&account, &policy);
        self.look_up_keys(&recipients, &policy);
        let mut input = PlanInput::new(AccountId::try_from(account.id)?, from, recipients);
        input.encrypt = encrypt;
        input.smime_sign = self.user_switch("smime.sign") != Some(false);
        let store = self.pgp_key_store().as_ref();
        let now = SystemTime::now();
        let summary = preview_outgoing_security(
            store,
            self.vault().as_ref(),
            self.cert_store().as_ref(),
            &input,
            &policy,
            now,
        )?;
        let post_quantum = !summary.recipients.is_empty()
            && summary.recipients.iter().all(|recipient| {
                recipient.state == RecipientKeyState::Key
                    && keystore::encryption_key_for(store, &recipient.address, now)
                        .ok()
                        .flatten()
                        .and_then(|key| keystore::armor_public_key(&key).ok())
                        .is_some_and(|armored| keystore::has_post_quantum_subkey(&armored))
            });
        Ok(EncryptionPlan {
            summary,
            post_quantum,
        })
    }

    /// Signs and encrypts a finished mail as the composer showed it. A mail
    /// that must be encrypted and cannot be is refused.
    pub(crate) fn protect_outgoing(
        &self,
        account: &AccountRecord,
        recipients: &OutgoingRecipients,
        encrypt: Option<bool>,
        mime: &[u8],
    ) -> Result<ProtectedWireMessage, AppError> {
        let policy = self.encryption_policy();
        self.ensure_own_key(account, &policy);
        if encrypt != Some(false) || policy.require_encryption {
            self.look_up_keys(&recipients.all_addresses(), &policy);
        }
        protect_envelope_with_policy(
            self.pgp_key_store().as_ref(),
            self.vault().as_ref(),
            self.cert_store().as_ref(),
            AccountId::try_from(account.id)?,
            recipients,
            &EnvelopeOptions {
                encrypt,
                smime_sign: self.user_switch("smime.sign") != Some(false),
                ..EnvelopeOptions::default()
            },
            &policy,
            SystemTime::now(),
            mime,
        )
    }

    fn account_for_encryption(&self, account_id: i64) -> Result<AccountRecord, AppError> {
        self.account_records()?
            .into_iter()
            .find(|account| account.id == account_id)
            .ok_or(AppError::Unavailable)
    }
}
