//! Stores removals that can no longer be undone, away from the UI thread.
//!
//! Thousands of mails take a second to delete, so they go in parts. Between
//! two parts the UI thread gets its turn, so a click that stores something
//! waits for one part at most. A part and its order to the server are one
//! transaction: whenever it stops, each mail is either moved or untouched.

use std::sync::{Arc, Mutex, PoisonError};

use ferripost_core::{AppEvent, MessageId, work};
use ferripost_db::repos::{self, MailAction};
use ferripost_db::{DbError, DbHandle};
use gpui::Context;

use crate::shell::Shell;

/// How many mails one transaction moves.
const PART: usize = 250;

/// Threads that stay hidden until their removal is stored.
pub(crate) struct Leaving {
    pub(super) thread_keys: Vec<String>,
    removal: Arc<Removal>,
}

struct Removal {
    action: MailAction,
    /// Locked while a part is stored, so that no part is stored twice: SQLite
    /// may give the id of a deleted mail to a new one.
    ids: Mutex<Vec<i64>>,
}

impl Removal {
    /// Stores the next part. Returns whether there is more.
    fn store_part(&self, db: &DbHandle) -> Result<bool, DbError> {
        let _work = work("mail.remove");
        let mut ids = self.ids.lock().unwrap_or_else(PoisonError::into_inner);
        let rest = ids.len().saturating_sub(PART);
        db.write(|tx| repos::apply_mail_action(tx, &ids[rest..], self.action))?;
        ids.truncate(rest);
        Ok(rest > 0)
    }
}

impl Shell {
    /// Moves the messages for good. Their threads show again if that fails.
    pub(super) fn store_removal(
        &mut self,
        thread_keys: Vec<String>,
        ids: Vec<i64>,
        action: MailAction,
        cx: &mut Context<Self>,
    ) {
        let first = ids.first().and_then(|id| MessageId::try_from(*id).ok());
        let removal = Arc::new(Removal {
            action,
            ids: Mutex::new(ids),
        });
        self.mailbox.leaving.push(Leaving {
            thread_keys,
            removal: removal.clone(),
        });
        let services = self.services.clone();
        cx.spawn(async move |shell, cx| {
            let stored = loop {
                let (db, removal) = (services.db().clone(), removal.clone());
                let part = cx
                    .background_executor()
                    .spawn(async move { removal.store_part(&db) });
                match part.await {
                    Ok(true) => {}
                    Ok(false) => break true,
                    Err(_) => break false,
                }
            };
            // Wakes the sync. Before a failure some parts may have been stored.
            if let Some(id) = first {
                services.events().publish(AppEvent::MessageChanged(id));
            }
            let _ = shell.update(cx, |shell, cx| {
                shell
                    .mailbox
                    .leaving
                    .retain(|leaving| !Arc::ptr_eq(&leaving.removal, &removal));
                if !stored {
                    shell.save_failed(cx);
                }
                shell.load_mailbox(cx);
            });
        })
        .detach();
    }

    /// Stores what is left of every removal before the app quits.
    pub(crate) fn finish_removals(&mut self, cx: &mut Context<Self>) {
        self.commit_removal(cx);
        for leaving in std::mem::take(&mut self.mailbox.leaving) {
            loop {
                match leaving.removal.store_part(self.services.db()) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => {
                        self.save_failed(cx);
                        break;
                    }
                }
            }
        }
    }
}
