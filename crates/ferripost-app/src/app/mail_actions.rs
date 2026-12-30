//! What the user does with one thread or a group: read, flag, archive, delete,
//! spam. Snoozing is in [`super::snooze`], storing removals in
//! [`super::removal`].
//!
//! What moves a thread first hides it for [`REMOVAL_UNDO`] or [`GROUP_UNDO`],
//! so the user can take it back. Marks apply at once.

use std::collections::HashSet;
use std::time::Duration;

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppEvent, Language, MessageId};
use ferripost_db::repos::{self, MailAction, SnoozeBefore};
use gpui::Context;

use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::lists::inbox_list::RowAction;
use crate::lists::row_group::RowGroup;
use crate::lists::{MailRowData, Mbox};
use crate::shell::{Shell, ShellView};

/// How long an archived, deleted or snoozed thread can come back.
pub(crate) const REMOVAL_UNDO: Duration = Duration::from_secs(5);
/// A group is larger, so the user gets more time to see what happened.
pub(crate) const GROUP_UNDO: Duration = Duration::from_secs(10);

/// The last action that can be taken back.
pub(crate) struct Undoable {
    pub(crate) thread_keys: Vec<String>,
    /// The mailbox the threads were in.
    scope: Option<repos::ThreadListQuery>,
    step: Step,
    toast_id: u64,
    /// Makes the action final when the time is up.
    _timer: gpui::Task<()>,
}

pub(super) enum Step {
    /// The threads are hidden but still stored.
    Remove { ids: Vec<i64>, action: MailAction },
    /// The messages changed already. `reverse` restores exactly these.
    Marked { ids: Vec<i64>, reverse: MailAction },
    /// The snooze is stored already. Undo puts back what was there before.
    Snoozed(Vec<SnoozeBefore>),
}

impl Undoable {
    /// The threads that are out of sight until the action is final.
    pub(crate) fn hidden(&self) -> &[String] {
        match self.step {
            Step::Remove { .. } => &self.thread_keys,
            Step::Marked { .. } | Step::Snoozed(_) => &[],
        }
    }
}

/// The text for one thread or for a group of `n`.
pub(super) fn counted(lang: Language, count: usize, one: StringKey, group: StringKey) -> String {
    let text = if count > 1 { group } else { one };
    fmt(lang, text, &[("n", &count.to_string())])
}

/// A message with the marks an action depends on.
struct Marks {
    id: i64,
    thread_key: String,
    seen: bool,
    flagged: bool,
}

impl Shell {
    fn marks_of(&mut self, thread_keys: &[String], cx: &mut Context<Self>) -> Vec<Marks> {
        let marks = self.services.db().read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, thread_key, seen, flagged FROM messages
                 WHERE thread_key IN (SELECT value FROM json_each(?1))",
            )?;
            let keys = serde_json::json!(thread_keys).to_string();
            let marks = stmt.query_map([keys], |row| {
                Ok(Marks {
                    id: row.get(0)?,
                    thread_key: row.get(1)?,
                    seen: row.get(2)?,
                    flagged: row.get(3)?,
                })
            })?;
            Ok(marks.collect::<Result<_, _>>()?)
        });
        marks.unwrap_or_else(|_| {
            self.read_failed(cx);
            Vec::new()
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

    pub(super) fn confirm_action(&mut self, key: StringKey, cx: &mut Context<Self>) {
        let text = t(self.state.read(cx).language, key).to_owned();
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
    }

    /// Marks the threads as read, or as unread when all of them were read.
    pub(crate) fn toggle_read(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        let marks = self.marks_of(thread_keys, cx);
        let unread: Vec<i64> = marks.iter().filter(|m| !m.seen).map(|m| m.id).collect();
        // A thread that the user marked as unread stays that way while open.
        let open = self.inbox_list.read(cx).selected_key.clone();
        let open = open.filter(|open| thread_keys.contains(open));
        if open.is_some() {
            self.reading.keep_unread = open.filter(|_| unread.is_empty());
        }
        if unread.is_empty() {
            let ids = marks.iter().map(|m| m.id).collect();
            self.mark(thread_keys, ids, MailAction::MarkUnread, cx);
        } else {
            self.mark(thread_keys, unread, MailAction::MarkRead, cx);
        }
    }

    /// Flags the threads, or takes the flags away when all of them have one.
    pub(crate) fn toggle_flagged(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        let marks = self.marks_of(thread_keys, cx);
        let flagged: HashSet<&str> = marks
            .iter()
            .filter(|m| m.flagged)
            .map(|m| m.thread_key.as_str())
            .collect();
        let without: Vec<i64> = marks
            .iter()
            .filter(|m| !flagged.contains(m.thread_key.as_str()))
            .map(|m| m.id)
            .collect();
        if without.is_empty() {
            let ids = marks.iter().filter(|m| m.flagged).map(|m| m.id).collect();
            self.mark(thread_keys, ids, MailAction::Unflag, cx);
        } else {
            self.mark(thread_keys, without, MailAction::Flag, cx);
        }
    }

    /// Changes a mark of messages that all have the opposite one. A group can
    /// be taken back; for one thread the same key does that.
    fn mark(
        &mut self,
        thread_keys: &[String],
        ids: Vec<i64>,
        action: MailAction,
        cx: &mut Context<Self>,
    ) {
        let (reverse, one, group) = match action {
            MailAction::MarkRead => (
                MailAction::MarkUnread,
                StringKey::ToastMarkedRead,
                StringKey::ToastGroupRead,
            ),
            MailAction::MarkUnread => (
                MailAction::MarkRead,
                StringKey::ToastMarkedUnread,
                StringKey::ToastGroupUnread,
            ),
            MailAction::Flag => (
                MailAction::Unflag,
                StringKey::ToastFlagged,
                StringKey::ToastGroupFlagged,
            ),
            _ => (
                MailAction::Flag,
                StringKey::ToastUnflagged,
                StringKey::ToastGroupUnflagged,
            ),
        };
        if ids.is_empty() || !self.act_on_messages(&ids, action, cx) {
            return;
        }
        if thread_keys.len() > 1 {
            self.commit_removal(cx);
            let lang = self.state.read(cx).language;
            let text = counted(lang, thread_keys.len(), one, group);
            self.offer_undo(thread_keys, Step::Marked { ids, reverse }, text, cx);
        } else {
            self.confirm_action(one, cx);
        }
    }

    /// Carries out what the user chose for these threads.
    pub(crate) fn act_on_threads(
        &mut self,
        thread_keys: &[String],
        action: RowAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            RowAction::File => self.archive_threads(thread_keys, cx),
            RowAction::Snooze => self.choose_snooze_time(thread_keys, cx),
            RowAction::Wake => self.wake_threads(thread_keys, cx),
            RowAction::Move => self.choose_folder(thread_keys, cx),
            RowAction::Delete => self.delete_threads(thread_keys, cx),
            RowAction::Spam => self.report_spam(thread_keys, cx),
            RowAction::NotSpam => self.stage_removal(thread_keys, MailAction::NotSpam, cx),
            RowAction::ToggleRead => self.toggle_read(thread_keys, cx),
            RowAction::ToggleFlag => self.toggle_flagged(thread_keys, cx),
        }
    }

    /// Reports the threads as spam. Only mail in the inbox can be reported.
    pub(crate) fn report_spam(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        if self.inbox_list.read(cx).mbox.holds_inbox_mail() {
            self.stage_removal(thread_keys, MailAction::Spam, cx);
        }
    }

    /// Archives the threads. Only the inbox can be archived.
    pub(crate) fn archive_threads(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        if self.inbox_list.read(cx).mbox.holds_inbox_mail() {
            self.stage_removal(thread_keys, MailAction::Archive, cx);
        }
    }

    /// Moves the threads to the trash.
    pub(crate) fn delete_threads(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        self.stage_removal(thread_keys, MailAction::Delete, cx);
    }

    /// Hides the threads and moves them once the time to undo is up.
    pub(crate) fn stage_removal(
        &mut self,
        thread_keys: &[String],
        action: MailAction,
        cx: &mut Context<Self>,
    ) {
        let (one, group) = match action {
            MailAction::Delete => (StringKey::ToastDeleted, StringKey::ToastGroupDeleted),
            MailAction::Spam => (StringKey::ToastJunked, StringKey::ToastGroupJunked),
            MailAction::NotSpam => (StringKey::ToastBackInbox, StringKey::ToastGroupNotJunk),
            _ => (StringKey::ToastFiled, StringKey::ToastGroupArchived),
        };
        let text = counted(self.state.read(cx).language, thread_keys.len(), one, group);
        self.stage_removal_as(thread_keys, action, text, cx);
    }

    /// The same with the words that say what happened.
    pub(super) fn stage_removal_as(
        &mut self,
        thread_keys: &[String],
        action: MailAction,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let ids = if action == MailAction::Delete {
            // Deleting a conversation takes all of it.
            self.message_ids(thread_keys, cx)
        } else {
            let query = self.mailbox_query(cx);
            let ids = self
                .services
                .db()
                .read_err(|conn| repos::messages_to_move(conn, &query, thread_keys));
            ids.unwrap_or_else(|_| {
                self.read_failed(cx);
                Vec::new()
            })
        };
        if ids.is_empty() {
            return;
        }
        // Only the latest action can be taken back.
        self.commit_removal(cx);
        if action == MailAction::NotSpam {
            // The next suspicious mail is not opened by itself.
            self.reading.read_on_open = None;
            self.inbox_list
                .update(cx, |list, _| list.selected_key = None);
        } else {
            self.select_neighbor_of(thread_keys, cx);
        }
        self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
        self.offer_undo(thread_keys, Step::Remove { ids, action }, text, cx);
        self.load_mailbox(cx);
    }

    /// Shows what happened, with a button that takes it back for a while.
    pub(super) fn offer_undo(
        &mut self,
        thread_keys: &[String],
        step: Step,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let time = if thread_keys.len() > 1 {
            GROUP_UNDO
        } else {
            REMOVAL_UNDO
        };
        let now = chrono::Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let toast_id = self.toasts.next_id();
        let mut toast = Toast::info(toast_id, text, now);
        toast.kind = ToastKind::Action;
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::ToastUndo).to_owned(),
            kbd: Some("Z".to_owned()),
            command: ToastCommand::UndoRemoval,
        });
        toast.expires_at_ms = i64::try_from(time.as_millis())
            .ok()
            .map(|window| now + window);
        self.toasts.push(toast, now);
        let timer = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(time).await;
            let _ = shell.update(cx, |shell, cx| shell.commit_removal(cx));
        });
        self.mailbox.undoable = Some(Undoable {
            thread_keys: thread_keys.to_vec(),
            scope: self.mailbox.scope.clone(),
            step,
            toast_id,
            _timer: timer,
        });
        cx.notify();
    }

    /// The messages of the threads.
    pub(super) fn message_ids(&mut self, threads: &[String], cx: &mut Context<Self>) -> Vec<i64> {
        self.marks_of(threads, cx).iter().map(|m| m.id).collect()
    }

    /// Makes the last action final: a removal that waits is carried out.
    pub(crate) fn commit_removal(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.mailbox.undoable.take() else {
            return;
        };
        self.dismiss_toast(last.toast_id, cx);
        if let Step::Remove { ids, action } = last.step {
            self.store_removal(last.thread_keys, ids, action, cx);
        }
    }

    /// Takes the last archive, delete, snooze or marking of a group back. Returns
    /// whether there was one.
    fn undo_removal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(last) = self.mailbox.undoable.take() else {
            return false;
        };
        self.dismiss_toast(last.toast_id, cx);
        match last.step {
            Step::Remove { action, .. } => {
                // Only mail of the inbox is back in the inbox.
                let list = self.inbox_list.read(cx);
                let in_folder = matches!(action, MailAction::MoveTo(_))
                    && (self.mailbox.folder_id.is_some() || !list.mbox.holds_inbox_mail());
                let text = if in_folder {
                    StringKey::ToastUndone
                } else {
                    StringKey::ToastBackInbox
                };
                self.confirm_action(text, cx);
                self.show_again(last.thread_keys, last.scope, cx);
            }
            Step::Marked { ids, reverse } => {
                if reverse == MailAction::MarkUnread {
                    let open = self.inbox_list.read(cx).selected_key.clone();
                    let open = open.filter(|open| last.thread_keys.contains(open));
                    self.reading.keep_unread = open.or(self.reading.keep_unread.take());
                }
                if self.act_on_messages(&ids, reverse, cx) {
                    self.confirm_action(StringKey::ToastUndone, cx);
                }
            }
            Step::Snoozed(before) => {
                if self.restore_snoozes(&before, cx) {
                    self.show_again(last.thread_keys, last.scope, cx);
                }
            }
        }
        true
    }

    /// Opens the thread that is back in the list, or picks the group again for
    /// another try.
    fn show_again(
        &mut self,
        thread_keys: Vec<String>,
        scope: Option<repos::ThreadListQuery>,
        cx: &mut Context<Self>,
    ) {
        if let [thread] = thread_keys.as_slice() {
            self.open_from_list(thread.clone(), cx);
        } else if scope == self.mailbox.scope {
            self.inbox_list.update(cx, |list, cx| {
                list.set_group(RowGroup::of(thread_keys), cx);
            });
        }
        self.load_mailbox(cx);
    }

    /// Picks everything from the senders of the picked mails, or of the open
    /// one.
    pub(crate) fn group_senders(&mut self, cx: &mut Context<Self>) {
        let list = self.inbox_list.read(cx);
        let targets = list.targets();
        // All sent mail has the same sender.
        if targets.is_empty() || list.mbox == Mbox::Sent {
            return;
        }
        let query = self.mailbox_query(cx);
        let found = self
            .services
            .db()
            .read_err(|conn| repos::threads_from_same_senders(conn, &query, &targets));
        let Ok(mut found) = found else {
            self.read_failed(cx);
            return;
        };
        self.inbox_list.update(cx, |list, cx| {
            // The filter hides mail that the user would not expect to pick.
            if list.needs_you_only {
                let shown: HashSet<&str> = list
                    .rows
                    .iter()
                    .map(|row| row.thread_key.as_str())
                    .collect();
                found.retain(|key| shown.contains(key.as_str()));
            }
            list.set_group(RowGroup::of(found), cx);
        });
    }

    /// The undo key: the last action on mails, or else the last send.
    pub(crate) fn undo_last(&mut self, cx: &mut Context<Self>) {
        if self.undo_removal(cx) || self.undo_last_send(cx) || self.undo_discard(cx) {
            return;
        }
        self.confirm_action(StringKey::ToastNothingUndo, cx);
    }

    pub(super) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts
            .dismiss(id, chrono::Local::now().timestamp_millis());
        cx.notify();
    }

    /// Opens the row below the threads that go away, or above at the end of
    /// the list. When only other mails of a group go, the open one stays.
    pub(crate) fn select_neighbor_of(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        let list = self.inbox_list.read(cx);
        let leaving: HashSet<&str> = thread_keys.iter().map(String::as_str).collect();
        let open = list.selected_key.as_deref();
        let start = match (open.filter(|open| leaving.contains(open)), thread_keys) {
            (Some(open), _) => open,
            (None, [thread]) => thread,
            (None, _) => return,
        };
        let stays = |row: &&MailRowData| !leaving.contains(row.thread_key.as_str());
        let next = list
            .rows
            .iter()
            .position(|row| row.thread_key == start)
            .and_then(|i| {
                let below = list.rows[i..].iter().find(stays);
                below.or_else(|| list.rows[..i].iter().rev().find(stays))
            })
            .map(|row| row.thread_key.clone());
        // After clearing away a group nobody chose to read the next mail.
        self.reading.read_on_open = next.clone().filter(|_| thread_keys.len() == 1);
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
        self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
        self.open_from_list(key.to_owned(), cx);
    }

    /// Asks the network loop to look at every mailbox now.
    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.services.mail_sync.ask();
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
