//! Snoozing a thread: it leaves the inbox and comes back when the user chose.
//!
//! The change is stored at once, so nothing depends on the undo time or on the
//! app staying open.

use chrono::{DateTime, Local};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, format_wake_time};
use ferripost_db::repos::{self, SnoozeBefore};
use gpui::Context;

use super::mail_actions::REMOVAL_UNDO;
use crate::lists::Mbox;
use crate::shell::Shell;

/// A snooze that can still be taken back.
pub(crate) struct LastSnooze {
    thread_key: String,
    before: Vec<SnoozeBefore>,
    toast_id: u64,
    /// Forgets the snooze when the time is up.
    _timer: gpui::Task<()>,
}

/// What the row of a thread says about its snooze. In the inbox only a mail
/// that is back has something to say.
pub(super) fn wake_chip(
    lang: Language,
    mbox: Mbox,
    wake_at: i64,
    now: DateTime<Local>,
) -> Option<String> {
    let back = wake_at <= now.timestamp_millis();
    let key = match mbox {
        Mbox::Snoozed if !back => StringKey::SnoozedUntil,
        Mbox::Inbox if back => StringKey::SnoozedSince,
        _ => return None,
    };
    Some(fmt(
        lang,
        key,
        &[("when", &format_wake_time(lang, wake_at, now))],
    ))
}

impl Shell {
    /// Asks when the thread should come back.
    pub(crate) fn choose_snooze_time(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let list = self.inbox_list.read(cx);
        if !list.mbox.holds_inbox_mail() {
            return;
        }
        let row = list.rows.iter().find(|row| row.thread_key == thread_key);
        let subject = row.map(|row| row.subject.clone()).unwrap_or_default();
        let thread = thread_key.to_owned();
        self.ask_time(StringKey::SnoozeTitle, None, subject, cx, move |shell, wake_at, cx| {
            shell.snooze_thread(&thread, wake_at, cx);
        });
    }

    /// Hides the thread from the inbox until `wake_at`.
    pub(crate) fn snooze_thread(&mut self, thread_key: &str, wake_at: i64, cx: &mut Context<Self>) {
        let now = Local::now();
        if wake_at <= now.timestamp_millis() {
            self.toast_key(StringKey::ToastSnoozePast, cx);
            return;
        }
        let ids = self.thread_marks(thread_key, cx).ids;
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
        // Only the latest change can be taken back.
        self.commit_removal(cx);
        self.forget_snooze(cx);
        if self.inbox_list.read(cx).mbox == Mbox::Inbox {
            self.select_neighbor_of(thread_key, cx);
        }
        let lang = self.state.read(cx).language;
        let when = format_wake_time(lang, wake_at, now);
        let text = fmt(lang, StringKey::ToastSnoozed, &[("when", &when)]);
        let toast_id = self.push_undo_toast(text, cx);
        let timer = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(REMOVAL_UNDO).await;
            let _ = shell.update(cx, |shell, _| shell.mailbox.last_snooze = None);
        });
        self.mailbox.last_snooze = Some(LastSnooze {
            thread_key: thread_key.to_owned(),
            before,
            toast_id,
            _timer: timer,
        });
        self.load_mailbox(cx);
    }

    fn forget_snooze(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.mailbox.last_snooze.take() {
            self.dismiss_toast(last.toast_id, cx);
        }
    }

    /// Takes the last snooze back. Returns whether there was one.
    pub(super) fn undo_snooze(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(last) = self.mailbox.last_snooze.take() else {
            return false;
        };
        self.dismiss_toast(last.toast_id, cx);
        let restored = self
            .services
            .db()
            .write_err(|tx| repos::restore_snoozes(tx, &last.before));
        if restored.is_err() {
            self.save_failed(cx);
            return true;
        }
        if self.inbox_list.read(cx).mbox == Mbox::Inbox {
            self.confirm_action(StringKey::ToastBackInbox, cx);
        }
        self.open_from_list(last.thread_key, cx);
        self.load_mailbox(cx);
        true
    }

    /// Brings a snoozed thread back to the inbox before its time.
    pub(crate) fn wake_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let ids = self.thread_marks(thread_key, cx).ids;
        let now = Local::now().timestamp_millis();
        let woken = self
            .services
            .db()
            .write_err(|tx| repos::wake_messages(tx, &ids, now));
        match woken {
            Ok(0) => {}
            Ok(_) => {
                self.forget_snooze(cx);
                self.select_neighbor_of(thread_key, cx);
                self.confirm_action(StringKey::ToastBackInbox, cx);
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
