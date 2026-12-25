//! Snoozing a thread: it leaves the inbox and comes back when the user chose.
//!
//! The change is stored at once, so nothing depends on the undo time or on the
//! app staying open.

use chrono::Local;
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt};
use ferripost_db::repos::{self, SnoozeBefore};
use gpui::Context;

use super::mail_actions::{Step, counted};
use crate::calendar_ui::day_and_time;
use crate::lists::Mbox;
use crate::shell::Shell;

/// What the row of a thread says about its snooze. In the inbox only a mail
/// that is back has something to say.
pub(super) fn wake_chip(lang: Language, mbox: Mbox, wake_at: i64, now: i64) -> Option<String> {
    let back = wake_at <= now;
    let key = match mbox {
        Mbox::Snoozed if !back => StringKey::SnoozedUntil,
        Mbox::Inbox if back => StringKey::SnoozedSince,
        _ => return None,
    };
    Some(fmt(lang, key, &[("when", &day_and_time(lang, wake_at))]))
}

impl Shell {
    /// Asks when the threads should come back.
    pub(crate) fn choose_snooze_time(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        let list = self.inbox_list.read(cx);
        if !list.mbox.holds_inbox_mail() {
            return;
        }
        let subject = match thread_keys {
            [] => return,
            [thread] => {
                let row = list.rows.iter().find(|row| row.thread_key == *thread);
                row.map(|row| row.subject.clone()).unwrap_or_default()
            }
            group => fmt(
                self.state.read(cx).language,
                StringKey::GroupCount,
                &[("n", &group.len().to_string())],
            ),
        };
        let threads = thread_keys.to_vec();
        self.ask_time(
            StringKey::SnoozeTitle,
            None,
            subject,
            cx,
            move |shell, wake_at, cx| {
                shell.snooze_threads(&threads, wake_at, cx);
            },
        );
    }

    /// Hides the threads from the inbox until `wake_at`.
    pub(crate) fn snooze_threads(
        &mut self,
        thread_keys: &[String],
        wake_at: i64,
        cx: &mut Context<Self>,
    ) {
        if wake_at <= Local::now().timestamp_millis() {
            self.toast_key(StringKey::ToastSnoozePast, cx);
            return;
        }
        let ids = self.message_ids(thread_keys, cx);
        let stored = self
            .services
            .db()
            .write_err(|tx| repos::snooze_messages(tx, &ids, wake_at));
        let before = match stored {
            Ok(before) if before.is_empty() => {
                self.toast_key(StringKey::ToastSnoozeOnlyInbox, cx);
                return;
            }
            Ok(before) => before,
            Err(_) => {
                self.save_failed(cx);
                return;
            }
        };
        // Only the latest action can be taken back.
        self.commit_removal(cx);
        if self.inbox_list.read(cx).mbox == Mbox::Inbox {
            self.select_neighbor_of(thread_keys, cx);
        }
        self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
        let lang = self.state.read(cx).language;
        let text = if thread_keys.len() > 1 {
            StringKey::ToastGroupSnoozed
        } else {
            StringKey::ToastSnoozed
        };
        let count = thread_keys.len().to_string();
        let when = day_and_time(lang, wake_at);
        let text = fmt(lang, text, &[("n", &count), ("when", &when)]);
        self.offer_undo(thread_keys, Step::Snoozed(before), text, cx);
        self.load_mailbox(cx);
    }

    /// Puts back what was stored before a snooze. Returns whether it worked.
    pub(super) fn restore_snoozes(
        &mut self,
        before: &[SnoozeBefore],
        cx: &mut Context<Self>,
    ) -> bool {
        let restored = self
            .services
            .db()
            .write_err(|tx| repos::restore_snoozes(tx, before));
        if restored.is_err() {
            self.save_failed(cx);
            return false;
        }
        let text = if self.inbox_list.read(cx).mbox == Mbox::Inbox {
            StringKey::ToastBackInbox
        } else {
            StringKey::ToastUndone
        };
        self.confirm_action(text, cx);
        true
    }

    /// Brings snoozed threads back to the inbox before their time.
    pub(crate) fn wake_threads(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        let ids = self.message_ids(thread_keys, cx);
        let now = Local::now().timestamp_millis();
        let woken = self
            .services
            .db()
            .write_err(|tx| repos::wake_messages(tx, &ids, now));
        match woken {
            Ok(0) => {}
            Ok(_) => {
                // Taking back an older snooze would undo this too.
                self.commit_removal(cx);
                self.select_neighbor_of(thread_keys, cx);
                self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
                let lang = self.state.read(cx).language;
                let text = counted(
                    lang,
                    thread_keys.len(),
                    StringKey::ToastBackInbox,
                    StringKey::ToastGroupNotJunk,
                );
                self.push_info_toast(text, now, cx);
            }
            Err(_) => {
                self.save_failed(cx);
                return;
            }
        }
        self.load_mailbox(cx);
    }

    /// Whether the thread is hidden from the inbox right now.
    pub(super) fn is_snoozed(&self, thread_key: &str) -> bool {
        let now = Local::now().timestamp_millis();
        self.services
            .db()
            .read_err(|conn| repos::snoozed_threads(conn, None, now))
            .is_ok_and(|threads| threads.iter().any(|(key, _)| key == thread_key))
    }
}
