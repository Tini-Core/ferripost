//! What the user does with a thread: read, flag, archive, delete, spam.
//!
//! Archive and delete first hide the thread for [`REMOVAL_UNDO`] so the user
//! can take them back. Everything else applies at once.

use std::time::Duration;

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppEvent, MessageId};
use ferripost_db::repos::{self, MailAction};
use gpui::Context;

use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::lists::Mbox;
use crate::shell::{Shell, ShellView};

/// How long an archived or deleted thread can come back.
pub(crate) const REMOVAL_UNDO: Duration = Duration::from_secs(5);

/// Threads that are hidden but still stored.
pub(crate) struct PendingRemoval {
    pub(crate) thread_keys: Vec<String>,
    ids: Vec<i64>,
    action: MailAction,
    toast_id: u64,
    /// Carries the removal out when the time is up.
    _timer: gpui::Task<()>,
}

/// The messages of some threads with the marks an action depends on.
#[derive(Default)]
struct ThreadMarks {
    ids: Vec<i64>,
    any_unread: bool,
    any_flagged: bool,
}

impl Shell {
    fn thread_marks(&mut self, key: &str, cx: &mut Context<Self>) -> ThreadMarks {
        let marks = self.services.db().read(|conn| {
            let mut stmt =
                conn.prepare("SELECT id, seen, flagged FROM messages WHERE thread_key = ?1")?;
            let mut marks = ThreadMarks::default();
            let mut rows = stmt.query([key])?;
            while let Some(row) = rows.next()? {
                marks.ids.push(row.get(0)?);
                marks.any_unread |= !row.get::<_, bool>(1)?;
                marks.any_flagged |= row.get::<_, bool>(2)?;
            }
            Ok(marks)
        });
        marks.unwrap_or_else(|_| {
            self.read_failed(cx);
            ThreadMarks::default()
        })
    }

    /// Applies an action locally and wakes the sync that tells the server.
    pub(crate) fn act_on_messages(
        &mut self,
        ids: &[i64],
        action: MailAction,
        cx: &mut Context<Self>,
    ) -> bool {
        let applied = self
            .services
            .db()
            .write_err(|tx| repos::apply_mail_action(tx, ids, action));
        if applied.is_err() {
            self.save_failed(cx);
            return false;
        }
        if let Some(id) = ids.first().and_then(|id| MessageId::try_from(*id).ok()) {
            self.services.events().publish(AppEvent::MessageChanged(id));
        }
        self.load_mailbox(cx);
        true
    }

    fn confirm_action(&mut self, key: StringKey, cx: &mut Context<Self>) {
        let text = t(self.state.read(cx).language, key).to_owned();
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
    }

    /// Marks the thread as read, or as unread when all of it was read.
    pub(crate) fn toggle_read(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let marks = self.thread_marks(thread_key, cx);
        if marks.ids.is_empty() {
            return;
        }
        let (action, toast) = if marks.any_unread {
            (MailAction::MarkRead, StringKey::ToastMarkedRead)
        } else {
            (MailAction::MarkUnread, StringKey::ToastMarkedUnread)
        };
        // A thread that the user marked as unread stays that way while open.
        self.reading.keep_unread = (!marks.any_unread).then(|| thread_key.to_owned());
        if self.act_on_messages(&marks.ids, action, cx) {
            self.confirm_action(toast, cx);
        }
    }

    /// Flags the thread, or takes its flags away.
    pub(crate) fn toggle_flagged(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let marks = self.thread_marks(thread_key, cx);
        if marks.ids.is_empty() {
            return;
        }
        let (action, toast) = if marks.any_flagged {
            (MailAction::Unflag, StringKey::ToastUnflagged)
        } else {
            (MailAction::Flag, StringKey::ToastFlagged)
        };
        if self.act_on_messages(&marks.ids, action, cx) {
            self.confirm_action(toast, cx);
        }
    }

    /// Reports the thread as spam. Only mail in the inbox can be reported.
    pub(crate) fn spam_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        if self.inbox_list.read(cx).mbox != Mbox::Inbox {
            return;
        }
        let marks = self.thread_marks(thread_key, cx);
        if marks.ids.is_empty() {
            return;
        }
        self.select_neighbor_of(&[thread_key.to_owned()], cx);
        if self.act_on_messages(&marks.ids, MailAction::Spam, cx) {
            self.confirm_action(StringKey::ToastJunked, cx);
        }
    }

    /// Moves the thread from spam back to the inbox.
    pub(crate) fn not_spam_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let marks = self.thread_marks(thread_key, cx);
        if marks.ids.is_empty() {
            return;
        }
        self.reading.read_on_open = None;
        self.inbox_list
            .update(cx, |list, _| list.selected_key = None);
        if self.act_on_messages(&marks.ids, MailAction::NotSpam, cx) {
            self.confirm_action(StringKey::ToastBackInbox, cx);
        }
    }

    /// Archives the thread. Only the inbox can be archived.
    pub(crate) fn archive_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        if self.inbox_list.read(cx).mbox == Mbox::Inbox {
            self.stage_removal(&[thread_key.to_owned()], MailAction::Archive, cx);
        }
    }

    /// Moves the thread to the trash.
    pub(crate) fn delete_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.stage_removal(&[thread_key.to_owned()], MailAction::Delete, cx);
    }

    /// Hides the threads and removes them once the time to undo it is over.
    pub(crate) fn stage_removal(
        &mut self,
        thread_keys: &[String],
        action: MailAction,
        cx: &mut Context<Self>,
    ) {
        let mut ids = Vec::new();
        for key in thread_keys {
            ids.extend(self.thread_marks(key, cx).ids);
        }
        if ids.is_empty() {
            return;
        }
        // Only the latest removal can be taken back.
        self.commit_removal(cx);
        self.select_neighbor_of(thread_keys, cx);

        let now = chrono::Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let count = thread_keys.len().to_string();
        let text = match action {
            MailAction::Delete => t(lang, StringKey::ToastDeleted).to_owned(),
            _ if thread_keys.len() > 1 => fmt(lang, StringKey::ToastFiledMany, &[("n", &count)]),
            _ => t(lang, StringKey::ToastFiled).to_owned(),
        };
        let toast_id = self.toasts.next_id();
        let mut toast = Toast::info(toast_id, text, now);
        toast.kind = ToastKind::Action;
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::ToastUndo).to_owned(),
            kbd: Some("Z".to_owned()),
            command: ToastCommand::UndoRemoval,
        });
        toast.expires_at_ms = i64::try_from(REMOVAL_UNDO.as_millis())
            .ok()
            .map(|window| now + window);
        self.toasts.push(toast, now);

        let timer = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(REMOVAL_UNDO).await;
            let _ = shell.update(cx, |shell, cx| shell.commit_removal(cx));
        });
        self.mailbox.pending_removal = Some(PendingRemoval {
            thread_keys: thread_keys.to_vec(),
            ids,
            action,
            toast_id,
            _timer: timer,
        });
        self.load_mailbox(cx);
    }

    /// Carries out the removal that waits for its undo time.
    pub(crate) fn commit_removal(&mut self, cx: &mut Context<Self>) {
        if let Some(removal) = self.mailbox.pending_removal.take() {
            self.dismiss_toast(removal.toast_id, cx);
            self.act_on_messages(&removal.ids, removal.action, cx);
        }
    }

    /// Takes the last archive or delete back. Returns whether there was one.
    fn undo_removal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(removal) = self.mailbox.pending_removal.take() else {
            return false;
        };
        self.dismiss_toast(removal.toast_id, cx);
        self.confirm_action(StringKey::ToastBackInbox, cx);
        if let Some(thread) = removal.thread_keys.into_iter().next() {
            self.open_from_list(thread, cx);
        }
        self.load_mailbox(cx);
        true
    }

    /// The undo key: the last archive or delete, or else the last send.
    pub(crate) fn undo_last(&mut self, cx: &mut Context<Self>) {
        if self.undo_removal(cx) || self.undo_last_send(cx) || self.undo_discard(cx) {
            return;
        }
        self.confirm_action(StringKey::ToastNothingUndo, cx);
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts
            .dismiss(id, chrono::Local::now().timestamp_millis());
        cx.notify();
    }

    /// Moves the selection off threads that leave the list: to the next row
    /// that stays, or above at the end of the list.
    pub(crate) fn select_neighbor_of(&mut self, leaving: &[String], cx: &mut Context<Self>) {
        let list = self.inbox_list.read(cx);
        let leaves = |key: &String| leaving.contains(key);
        if list.selected_key.as_ref().is_some_and(|key| !leaves(key)) {
            return;
        }
        let at = list.rows.iter().position(|row| match &list.selected_key {
            Some(selected) => row.thread_key == *selected,
            None => leaves(&row.thread_key),
        });
        let next = at
            .and_then(|at| {
                let (above, below) = list.rows.split_at(at);
                let mut nearest = below.iter().chain(above.iter().rev());
                nearest.find(|row| !leaves(&row.thread_key))
            })
            .map(|row| row.thread_key.clone());
        self.reading.read_on_open.clone_from(&next);
        self.reading.keep_unread = None;
        self.inbox_list
            .update(cx, |list, _| list.selected_key = next);
    }

    /// Opens a thread the user chose, which marks it as read.
    pub(crate) fn open_from_list(&mut self, key: String, cx: &mut Context<Self>) {
        self.paint_watch.clicked(ferripost_core::Pool::ThreadOpen);
        if self.reading.keep_unread.as_ref() != Some(&key) {
            self.reading.keep_unread = None;
        }
        self.reading.read_on_open = Some(key.clone());
        self.inbox_list.update(cx, |list, cx| {
            list.selected_key = Some(key.clone());
            cx.notify();
        });
        self.open_thread(key, cx);
    }

    pub(crate) fn jump_to_thread(&mut self, key: &str, cx: &mut Context<Self>) {
        self.set_view(ShellView::Inbox, cx);
        self.open_from_list(key.to_owned(), cx);
    }

    /// Asks the network loop to look at every mailbox now.
    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.services.events().publish(AppEvent::SyncRequested);
        self.load_mailbox(cx);
    }

    /// Prefill and open the EventEditor from the currently open email thread.
    pub(crate) fn schedule_meeting_from_thread(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.inbox_list.read(cx).selected_key.clone() else {
            return;
        };
        self.open_meeting_from_thread(&key, cx);
    }

    pub(crate) fn decide_thread_task_suggestion(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(key) = self.inbox_list.read(cx).selected_key.clone() else {
            return;
        };
        let now_ms = chrono::Local::now().timestamp_millis();
        let res = self
            .services
            .db()
            .write(|tx| repos::decide_task_suggestion(tx, &key, accept, now_ms));
        if res.is_err() {
            self.save_failed(cx);
            return;
        }
        if accept {
            super::caldav::sync_tasks_soon(&self.services);
        }
        let suggested = self.email_sheet.read(cx).suggested_task().cloned();
        self.email_sheet.update(cx, |sheet, cx| {
            if accept {
                if let Some(mut task) = sheet.suggested_task().cloned() {
                    task.accepted = true;
                    sheet.set_suggested_task(Some(task), cx);
                }
            } else {
                sheet.set_suggested_task(None, cx);
            }
        });
        let lang = self.state.read(cx).language;
        let toast = if accept {
            match suggested {
                Some(task) => fmt(lang, StringKey::ToastTaskAdded, &[("label", &task.label)]),
                None => t(lang, StringKey::InYourTasks).to_owned(),
            }
        } else {
            t(lang, StringKey::ToastTaskDismissed).to_owned()
        };
        self.push_info_toast(toast, now_ms, cx);
        self.load_tasks(cx);
        self.refresh_rail(cx);
        self.refresh_sidebar_folders(cx);
    }
}
