//! Read bounded mailbox pages and selected threads off the UI thread.
//! Replacing the task cancels delivery of stale results on rapid selection.
use crate::chrome::command_bar::ThreadState;
use crate::lists::{InboxList, MailRowData, MailboxCounts, Mbox, inbox_list::InboxEvent};
use crate::shell::Shell;
use ferripost_core::i18n::{StringKey, due_label, fmt, t};
use ferripost_core::{AppError, Pool, span};
use ferripost_db::repos;
use gpui::Context;
use std::collections::HashSet;
use std::sync::Arc;

/// The initial mailbox page size; `load_more_threads` expands it by this
/// step each time the user scrolls near the bottom.
pub(crate) const MAILBOX_PAGE: usize = 500;

/// Which mails the list shows.
pub(crate) struct Mailbox {
    load: Option<gpui::Task<()>>,
    pub(super) limit: usize,
    /// The chosen folder. `None` for the inbox of all accounts.
    pub(super) folder_id: Option<i64>,
    /// What the list shows, whatever the page size.
    pub(super) scope: Option<repos::ThreadListQuery>,
    /// Archived, deleted, snoozed or marked threads that can still go back.
    pub(super) undoable: Option<super::mail_actions::Undoable>,
    /// Replacing it stops the old search and keeps its results out.
    pub(super) search: Option<gpui::Task<()>>,
}

impl Default for Mailbox {
    fn default() -> Self {
        Self {
            load: None,
            limit: MAILBOX_PAGE,
            folder_id: None,
            scope: None,
            undoable: None,
            search: None,
        }
    }
}

impl Shell {
    pub(crate) fn connect_mailbox(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.inbox_list, |shell, _, event, cx| match event {
            InboxEvent::Reload => {
                shell.paint_watch.clicked(Pool::FolderSwitch);
                shell.load_mailbox(cx);
            }
            InboxEvent::Select(key) => shell.open_from_list(key.clone(), cx),
            InboxEvent::Refresh => shell.sync_now(cx),
        })
        .detach();
        self.load_mailbox(cx);
    }

    /// Expands the mailbox page window by one page and reloads.
    pub(crate) fn load_more_threads(&mut self, cx: &mut Context<Self>) {
        self.mailbox.limit = self.mailbox.limit.saturating_add(MAILBOX_PAGE);
        self.load_mailbox(cx);
    }

    /// The threads that belong in the list. `limit` is the page size.
    pub(super) fn mailbox_query(&self, cx: &gpui::App) -> repos::ThreadListQuery {
        let list = self.inbox_list.read(cx);
        let mailbox = match list.mbox {
            Mbox::Inbox => repos::Mailbox::Inbox,
            Mbox::Sent => repos::Mailbox::Sent,
            Mbox::Spam => repos::Mailbox::Spam,
            Mbox::Snoozed => repos::Mailbox::Snoozed,
        };
        let account_id = list
            .account_filter
            .filter
            .and_then(|id| i64::try_from(id).ok());
        repos::ThreadListQuery {
            folder_id: self.mailbox.folder_id,
            account_id,
            mailbox,
            needs_you_only: list.needs_you_only,
            limit: self.mailbox.limit,
            ..Default::default()
        }
    }

    pub(crate) fn load_mailbox(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let mut query = self.mailbox_query(cx);
        let account_id = query.account_id;
        let scope = repos::ThreadListQuery {
            limit: 0,
            ..query.clone()
        };
        if self.mailbox.scope.as_ref() != Some(&scope) {
            // A group never reaches mail that the list no longer shows.
            self.mailbox.scope = Some(scope);
            self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
        }
        let group = self.inbox_list.read(cx).group.keys();
        // Hidden threads do not use up the page.
        let hidden: HashSet<String> = self
            .mailbox
            .undoable
            .iter()
            .flat_map(|last| last.hidden())
            .cloned()
            .collect();
        query.limit = query.limit.saturating_add(hidden.len());
        let unfiltered_query = if query.needs_you_only {
            Some(repos::ThreadListQuery {
                needs_you_only: false,
                ..query.clone()
            })
        } else {
            None
        };
        let read = cx.background_executor().spawn(async move {
            let _span = span("mailbox.load");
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
                let keys: Vec<String> = threads.iter().map(|row| row.thread_key.clone()).collect();
                let tasks = repos::thread_task_suggestions(conn, &keys)?;
                let there = repos::threads_in_mailbox(conn, &query, &group)?;
                let mut gone: HashSet<String> = group.into_iter().collect();
                gone.retain(|key| !there.contains(key));
                Ok((
                    threads,
                    counts,
                    unfiltered_total,
                    unfiltered_unread,
                    draft_keys,
                    tasks,
                    gone,
                ))
            })
        });
        self.mailbox.load = Some(cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Ok((
                    threads,
                    counts,
                    unfiltered_total,
                    unfiltered_unread,
                    draft_keys,
                    tasks,
                    gone,
                )) = result
                else {
                    shell.paint_watch.failed();
                    shell.read_failed(cx);
                    return;
                };
                let language = shell.state.read(cx).language;
                let now = chrono::Local::now();
                let mbox = shell.inbox_list.read(cx).mbox;
                let (sent, inbox) = (mbox == Mbox::Sent, mbox.holds_inbox_mail());
                let rows: Vec<_> = threads
                    .into_iter()
                    .filter(|row| !hidden.contains(&row.thread_key))
                    .filter(|row| !inbox || !shell.is_about_to_leave(&row.thread_key))
                    .map(|row| {
                        let account = shell.accounts.iter().find(|a| a.id == row.account_id);
                        let has_draft = draft_keys.contains(&row.thread_key);
                        let task_chip = tasks.get(&row.thread_key).map(|task| {
                            let name = t(language, StringKey::ChipTask);
                            match &task.due {
                                Some(due) => {
                                    format!("{name} · {}", due_label(language, due, now).text)
                                }
                                None => name.to_owned(),
                            }
                        });
                        let who = if sent { &row.to_names } else { &row.from_names };
                        let who = who.first().or(row.subject.as_ref());
                        let who = who.map_or("—", String::as_str);
                        let sender = if sent {
                            fmt(language, StringKey::ToName, &[("name", who)])
                        } else {
                            who.to_owned()
                        };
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
                            sender,
                            subject: row.subject.unwrap_or_default(),
                            date_ms: Some(row.date),
                            unread: row.unread,
                            flagged: row.flagged,
                            has_attachments: row.has_attachments,
                            ai_priority: row.ai_priority.and_then(|v| v.try_into().ok()),
                            ai_summary: row.ai_summary,
                            task_chip,
                            draft_chip: has_draft,
                            wake_chip: row.wake_at.and_then(|at| {
                                super::snooze::wake_chip(language, mbox, at, now.timestamp_millis())
                            }),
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
                        list.location_label = location_label(list);
                        list.counts = MailboxCounts {
                            inbox: counts.inbox as usize,
                            sent: counts.sent as usize,
                            spam: counts.spam as usize,
                            snoozed: counts.snoozed as usize,
                        };
                        list.total_rows = unfiltered_total;
                        list.unfiltered_unread = unfiltered_unread;
                        list.rows = Arc::new(rows);
                        list.group.remove(&gone);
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
                shell.paint_watch.list_loaded();
                cx.notify();
                shell.show_echoes(cx);
                shell.refresh_sidebar_folders(cx);
                if let Some(key) = selected {
                    shell.open_thread(key, cx);
                } else {
                    shell.reading.load = None;
                    shell.display_thread(String::new(), Vec::new(), cx);
                }
            });
        }));
    }

    #[track_caller]
    pub(crate) fn read_failed(&mut self, cx: &mut Context<Self>) {
        self.failed(StringKey::ToastNotLoaded, cx);
    }

    /// Something the user changed could not be stored.
    #[track_caller]
    pub(crate) fn save_failed(&mut self, cx: &mut Context<Self>) {
        self.failed(StringKey::ToastNotSaved, cx);
    }

    #[track_caller]
    fn failed(&mut self, notice: StringKey, cx: &mut Context<Self>) {
        let place = std::panic::Location::caller();
        self.services
            .record_error(ferripost_core::ErrorRecordInput {
                source: ferripost_core::ErrorSource::Main,
                r#where: &format!("{}:{}", place.file(), place.line()),
                name: "Error",
                message: "An operation failed",
                stack: None,
                component_stack: None,
            });
        self.toast_key(notice, cx);
    }

    /// The reason the user can act on, otherwise the general notice.
    #[track_caller]
    pub(crate) fn show_error(&mut self, error: &AppError, cx: &mut Context<Self>) {
        match error {
            AppError::User(reason) => {
                let text = reason.localized(self.state.read(cx).language).to_owned();
                self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
            }
            _ => self.read_failed(cx),
        }
    }

    /// The same with the reason why something did not work, for texts with
    /// an `{err}`.
    pub(crate) fn toast_error(
        &mut self,
        key: StringKey,
        error: &dyn std::fmt::Display,
        cx: &mut Context<Self>,
    ) {
        let text = fmt(
            self.state.read(cx).language,
            key,
            &[("err", &error.to_string())],
        );
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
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

/// What the list shows: the mailbox, with the account when one is chosen.
fn location_label(list: &InboxList) -> String {
    let filter = list.account_filter.filter;
    let place = match (list.mbox, filter) {
        (Mbox::Inbox, None) if list.show_folders => StringKey::FolderUnified,
        (Mbox::Inbox, None) => StringKey::FrameAllAccounts,
        (Mbox::Inbox, Some(_)) => StringKey::FolderInbox,
        (Mbox::Sent, _) => StringKey::FolderSent,
        (Mbox::Spam, _) => StringKey::FolderJunk,
        (Mbox::Snoozed, _) => StringKey::MboxSnoozed,
    };
    let place = t(list.lang, place);
    let accounts = &list.account_filter.accounts;
    match accounts.iter().find(|account| Some(account.id) == filter) {
        Some(account) if account.account_name.is_empty() => format!("{} › {place}", account.email),
        Some(account) => format!("{} › {place}", account.account_name),
        None => place.to_owned(),
    }
}
