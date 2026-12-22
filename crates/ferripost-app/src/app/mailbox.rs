//! Read bounded mailbox pages and selected threads off the UI thread.
//! Replacing the task cancels delivery of stale results on rapid selection.
use crate::chrome::command_bar::ThreadState;
use crate::lists::{MailRowData, MailboxCounts, Mbox, inbox_list::InboxEvent};
use crate::shell::Shell;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos;
use gpui::Context;
use std::collections::HashSet;
use std::sync::Arc;

/// The initial mailbox page size; `load_more_threads` expands it by this
/// step each time the user scrolls near the bottom.
pub(crate) const MAILBOX_PAGE: usize = 500;

impl Shell {
    pub(crate) fn connect_mailbox(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.inbox_list, |shell, _, event, cx| match event {
            InboxEvent::Reload => shell.load_mailbox(cx),
            InboxEvent::Select(key) => shell.open_from_list(key.clone(), cx),
            InboxEvent::Refresh => shell.sync_now(cx),
        })
        .detach();
        self.load_mailbox(cx);
    }

    /// Expands the mailbox page window by one page and reloads.
    ///
    /// Called from the inbox list's scroll-near-bottom handler (wired in
    /// Wave 5D) and exercised by the wiring tests.
    pub(crate) fn load_more_threads(&mut self, cx: &mut Context<Self>) {
        self.mailbox_limit = self.mailbox_limit.saturating_add(MAILBOX_PAGE);
        self.load_mailbox(cx);
    }

    pub(crate) fn load_mailbox(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let list = self.inbox_list.read(cx);
        let (mailbox, label) = match list.mbox {
            Mbox::Inbox => (repos::Mailbox::Inbox, StringKey::MboxInbox),
            Mbox::Sent => (repos::Mailbox::Sent, StringKey::MboxSent),
            Mbox::Spam => (repos::Mailbox::Spam, StringKey::MboxSpam),
        };
        let account_id = list
            .account_filter
            .filter
            .and_then(|id| i64::try_from(id).ok());
        let folder_id = self.active_folder_id;
        let query = repos::ThreadListQuery {
            folder_id,
            account_id,
            mailbox,
            needs_you_only: list.needs_you_only,
            limit: self.mailbox_limit,
            ..Default::default()
        };
        let unfiltered_query = if list.needs_you_only {
            Some(repos::ThreadListQuery {
                needs_you_only: false,
                ..query.clone()
            })
        } else {
            None
        };
        let read = cx.background_executor().spawn(async move {
            db.read_err::<_, ferripost_db::DbError>(|conn| {
                let threads = repos::list_threads(conn, &query)?;
                let counts = repos::get_mailbox_counts(conn, account_id)?;
                let (unfiltered_total, unfiltered_unread) = if let Some(uq) = &unfiltered_query {
                    let all = repos::list_threads(conn, uq)?;
                    (
                        Some(all.len()),
                        Some(all.iter().filter(|row| row.unread).count()),
                    )
                } else {
                    (None, None)
                };
                let draft_keys: HashSet<String> = repos::list_drafts(conn)?
                    .into_iter()
                    .map(|d| d.thread_key)
                    .collect();
                let open_task_threads: HashSet<String> = {
                    let mut stmt = conn.prepare(
                        "SELECT DISTINCT m.thread_key FROM tasks t
                         JOIN messages m ON m.id = t.source_id
                         WHERE t.status = 'open'",
                    )?;
                    stmt.query_map([], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<HashSet<_>>>()?
                };
                Ok((
                    threads,
                    counts,
                    unfiltered_total,
                    unfiltered_unread,
                    draft_keys,
                    open_task_threads,
                ))
            })
        });
        self.mailbox_task = Some(cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Ok((
                    threads,
                    counts,
                    unfiltered_total,
                    unfiltered_unread,
                    draft_keys,
                    open_task_threads,
                )) = result
                else {
                    shell.read_failed(cx);
                    return;
                };
                let hidden = shell.pending_removal.as_ref().map(|r| &r.thread_key);
                let rows: Vec<_> = threads
                    .into_iter()
                    .filter(|row| Some(&row.thread_key) != hidden)
                    .map(|row| {
                        let account = shell.accounts.iter().find(|a| a.id == row.account_id);
                        let has_draft = draft_keys.contains(&row.thread_key);
                        let has_task = open_task_threads.contains(&row.thread_key);
                        MailRowData {
                            thread_key: row.thread_key,
                            account_id: row.account_id.unsigned_abs(),
                            account_label: account
                                .map(|a| a.account_name.clone())
                                .unwrap_or_default(),
                            account_color: crate::calendar_ui::calendar_color(
                                row.account_color.as_deref(),
                                row.account_id.unsigned_abs() as usize,
                            ),
                            sender: row.from_names.join(", "),
                            subject: row.subject.unwrap_or_default(),
                            date_ms: Some(row.date),
                            unread: row.unread,
                            flagged: row.flagged,
                            has_attachments: row.has_attachments,
                            ai_priority: row.ai_priority.and_then(|v| v.try_into().ok()),
                            ai_summary: row.ai_summary,
                            task_chip: has_task.then(|| {
                                t(shell.state.read(cx).language, StringKey::Task).to_owned()
                            }),
                            draft_chip: has_draft,
                        }
                    })
                    .collect();
                let (selected, mbox_now, thread_state, has_thread) =
                    shell.inbox_list.update(cx, |list, cx| {
                        list.account_filter.accounts = shell
                            .accounts
                            .iter()
                            .map(|account| crate::lists::AccountFilterEntry {
                                id: account.id.unsigned_abs(),
                                account_name: account.account_name.clone(),
                                email: account.email.clone(),
                                color: crate::calendar_ui::calendar_color(
                                    account.color.as_deref(),
                                    account.id.unsigned_abs() as usize,
                                ),
                            })
                            .collect();
                        list.location_label = t(list.lang, label).to_owned();
                        list.counts = MailboxCounts {
                            inbox: counts.inbox as usize,
                            sent: counts.sent as usize,
                            spam: counts.spam as usize,
                        };
                        list.total_rows = unfiltered_total;
                        list.unfiltered_unread = unfiltered_unread;
                        list.rows = Arc::new(rows);
                        if !list
                            .rows
                            .iter()
                            .any(|r| Some(&r.thread_key) == list.selected_key.as_ref())
                        {
                            list.selected_key = list.rows.first().map(|r| r.thread_key.clone());
                        }
                        let sel_row = list
                            .rows
                            .iter()
                            .find(|r| Some(&r.thread_key) == list.selected_key.as_ref());
                        let thread_state = sel_row
                            .map(|r| ThreadState {
                                unread: r.unread,
                                flagged: r.flagged,
                            })
                            .unwrap_or_default();
                        let has_thread = sel_row.is_some();
                        let mbox_now = list.mbox;
                        cx.notify();
                        (
                            list.selected_key.clone(),
                            mbox_now,
                            thread_state,
                            has_thread,
                        )
                    });
                shell.command_bar.update(cx, |bar, cx| {
                    bar.mbox = mbox_now;
                    bar.has_thread = has_thread;
                    bar.thread = thread_state;
                    cx.notify();
                });
                shell.refresh_sidebar_folders(cx);
                if let Some(key) = selected {
                    shell.open_thread(key, cx);
                } else {
                    shell.thread_task = None;
                    shell.display_thread(String::new(), Vec::new(), cx);
                }
            });
        }));
    }

    pub(crate) fn read_failed(&mut self, cx: &mut Context<Self>) {
        self.toast_key(StringKey::SyncFailed, cx);
    }

    /// A short notice at the bottom of the window.
    pub(crate) fn toast_key(&mut self, key: StringKey, cx: &mut Context<Self>) {
        let text = t(self.state.read(cx).language, key);
        let now = chrono::Local::now().timestamp_millis();
        self.toasts
            .push(crate::chrome::Toast::info(1, text, now), now);
        cx.notify();
    }
}
