//! End-to-end wiring for CommandBar, InboxList row/filter/account actions,
//! Sidebar folder tree, Waiting list & nudge sheet, Tasks list & sheet,
//! OverrideMenu, ReportProblemDialog, and Settings help/report/reset triggers.

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::{DbError, repos};
use ferripost_mail::outbox::OutboxPayload;
use gpui::{AppContext, ClipboardItem, Context};
use rusqlite::OptionalExtension;

use crate::chrome::command_bar::CmdAction;
use crate::chrome::folder_tree::{
    AccountEntry as TreeAccount, FolderEntry, FolderRole, UnifiedTarget,
};
use crate::chrome::sidebar::SidebarEvent;
use crate::composer::ReplyScope;
use crate::lists::Mbox;
use crate::lists::account_filter::AccountFilterEvent;
use crate::lists::inbox_list::{InboxActionEvent, RowAction};
use crate::lists::tasks_list::{TaskFilter, TaskRow, TasksListEvent};
use crate::lists::waiting_list::WaitingListEvent;
use crate::overlays::override_menu::{AiCategory, OverrideEvent};
use crate::reader::{TaskItem, TaskSyncState, WaitingItem, WaitingSheetEvent};
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{LIST, RAIL, Shell, ShellView};
use crate::views::ReportProblemEvent;

fn address_domain(address: &str) -> &str {
    address
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or("localhost")
}

fn category_slug(category: AiCategory) -> &'static str {
    match category {
        AiCategory::Personal => "personal",
        AiCategory::Work => "work",
        AiCategory::Newsletter => "newsletter",
        AiCategory::Promotions => "promotions",
        AiCategory::Notifications => "notifications",
        AiCategory::Transactional => "transactional",
        AiCategory::Other => "other",
    }
}

fn folder_role_of(special_use: Option<&str>) -> FolderRole {
    match special_use {
        Some("\\Inbox") => FolderRole::Inbox,
        Some("\\Sent") => FolderRole::Sent,
        Some("\\Archive") => FolderRole::Archive,
        Some("\\Junk") => FolderRole::Junk,
        _ => FolderRole::Other,
    }
}

impl Shell {
    /// Connects all workspace interaction emitters to live handlers and loads
    /// the initial Waiting, Tasks, and FolderTree state.
    pub(crate) fn connect_work(&mut self, cx: &mut Context<Self>) {
        self.connect_command_bar(cx);
        self.connect_inbox_actions(cx);
        self.connect_sidebar_folders(cx);
        self.connect_waiting(cx);
        self.connect_tasks(cx);
        self.connect_overrides_and_dialogs(cx);
        self.refresh_sidebar_folders(cx);
        self.load_waiting(cx);
        self.load_tasks(cx);
    }

    fn connect_command_bar(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.command_bar, |shell, _, action: &CmdAction, cx| {
            let selected = shell.inbox_list.read(cx).selected_key.clone();
            match action {
                CmdAction::Reply => {
                    shell.compose_from_thread(Some(ReplyScope::Sender), cx);
                }
                CmdAction::ReplyAll => {
                    shell.compose_from_thread(Some(ReplyScope::All), cx);
                }
                CmdAction::Forward => {
                    shell.compose_from_thread(None, cx);
                }
                CmdAction::ScheduleMeeting => {
                    shell.schedule_meeting_from_thread(cx);
                }
                CmdAction::Dictate => {
                    shell.new_compose(cx);
                    shell.toggle_compose_dictation(cx);
                }
                CmdAction::File => {
                    if let Some(key) = selected {
                        shell.archive_thread(&key, cx);
                    }
                }
                CmdAction::Delete => {
                    if let Some(key) = selected {
                        shell.delete_thread(&key, cx);
                    }
                }
                CmdAction::Spam => {
                    if let Some(key) = selected {
                        shell.spam_thread(&key, cx);
                    }
                }
                CmdAction::NotSpam => {
                    if let Some(key) = selected {
                        shell.not_spam_thread(&key, cx);
                    }
                }
                CmdAction::ToggleRead => {
                    if let Some(key) = selected {
                        shell.toggle_read(&key, cx);
                    }
                }
                CmdAction::ToggleFlag => {
                    if let Some(key) = selected {
                        shell.toggle_flagged(&key, cx);
                    }
                }
            }
        })
        .detach();
    }

    fn connect_inbox_actions(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.inbox_list,
            |shell, _, event: &InboxActionEvent, cx| match event {
                InboxActionEvent::RowAction { thread_key, action } => match action {
                    RowAction::File => shell.archive_thread(thread_key, cx),
                    RowAction::Delete => shell.delete_thread(thread_key, cx),
                    RowAction::ToggleFlag => shell.toggle_flagged(thread_key, cx),
                },
                InboxActionEvent::LoadMore => {
                    let list = shell.inbox_list.read(cx);
                    let loaded = list.total_rows.unwrap_or(list.rows.len());
                    if loaded >= shell.mailbox_limit {
                        shell.load_more_threads(cx);
                    }
                }
                InboxActionEvent::FilterNeedsYou(enabled) => {
                    shell.inbox_list.update(cx, |list, cx| {
                        list.needs_you_only = *enabled;
                        cx.notify();
                    });
                    shell.load_mailbox(cx);
                }
                InboxActionEvent::ClearFilters => {
                    shell.active_folder_id = None;
                    shell.inbox_list.update(cx, |list, cx| {
                        list.needs_you_only = false;
                        list.account_filter.filter = None;
                        list.show_folders = false;
                        list.folder_label = None;
                        cx.notify();
                    });
                    shell.load_mailbox(cx);
                }
            },
        )
        .detach();

        cx.subscribe(
            &self.inbox_list,
            |shell, _, event: &AccountFilterEvent, cx| match event {
                AccountFilterEvent::Select(account_id) => {
                    shell.active_folder_id = None;
                    shell.inbox_list.update(cx, |list, cx| {
                        list.account_filter.filter = *account_id;
                        list.show_folders = false;
                        list.folder_label = None;
                        cx.notify();
                    });
                    shell.load_mailbox(cx);
                }
            },
        )
        .detach();
    }

    fn connect_sidebar_folders(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.sidebar,
            |shell, _, event: &SidebarEvent, cx| match event {
                SidebarEvent::ToggleShowFolders(show) => {
                    let show = *show;
                    shell.settings.update(cx, |s, cx| {
                        s.state.show_folders = show;
                        cx.notify();
                    });
                    if show {
                        shell.refresh_sidebar_folders(cx);
                    }
                }
                SidebarEvent::SelectFolder {
                    account_id,
                    folder_id,
                    special_use,
                } => {
                    let next_mbox = match special_use {
                        Some(FolderRole::Sent) => Mbox::Sent,
                        Some(FolderRole::Junk) => Mbox::Spam,
                        _ => Mbox::Inbox,
                    };
                    let folder_name = folder_id.and_then(|fid| {
                        shell
                            .sidebar
                            .read(cx)
                            .folder_tree
                            .folders
                            .iter()
                            .find(|f| f.id == fid)
                            .map(|f| {
                                f.role.label_key().map_or_else(
                                    || f.name.clone(),
                                    |k| t(shell.state.read(cx).language, k).to_owned(),
                                )
                            })
                    });
                    shell.active_folder_id = folder_id.and_then(|id| i64::try_from(id).ok());
                    shell.sidebar.update(cx, |sidebar, cx| {
                        sidebar.folder_tree.active_folder = *folder_id;
                        sidebar.folder_tree.active_unified =
                            if account_id.is_none() && folder_id.is_none() {
                                Some(match special_use {
                                    Some(FolderRole::Sent) => UnifiedTarget::Sent,
                                    Some(FolderRole::Junk) => UnifiedTarget::Junk,
                                    _ => UnifiedTarget::Inbox,
                                })
                            } else {
                                None
                            };
                        cx.notify();
                    });
                    shell.inbox_list.update(cx, |list, cx| {
                        list.mbox = next_mbox;
                        list.account_filter.filter = *account_id;
                        list.show_folders = folder_id.is_some();
                        list.folder_label = folder_name;
                        list.needs_you_only = false;
                        cx.notify();
                    });
                    shell.set_view(ShellView::Inbox, cx);
                    shell.load_mailbox(cx);
                }
            },
        )
        .detach();
    }

    pub(crate) fn refresh_sidebar_folders(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let read = db.read(|conn| {
            let mut folders_out: Vec<FolderEntry> = Vec::new();
            let mut stmt = conn.prepare(
                "SELECT f.id, f.account_id, f.path, f.delimiter, f.special_use,
                        (SELECT count(DISTINCT m.thread_key) FROM messages m WHERE m.folder_id = f.id AND m.seen = 0),
                        (SELECT count(DISTINCT m.thread_key) FROM messages m WHERE m.folder_id = f.id)
                 FROM folders f
                 ORDER BY f.account_id, f.path COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })?;
            for row in rows {
                let (id, account_id, path, delimiter, special_use, unread, threads) = row?;
                let name = match delimiter.as_deref() {
                    Some(d) if !d.is_empty() => path.rsplit(d).next().unwrap_or(&path).to_owned(),
                    _ => path.clone(),
                };
                folders_out.push(FolderEntry {
                    id: id.unsigned_abs(),
                    account_id: account_id.unsigned_abs(),
                    name,
                    path,
                    delimiter,
                    role: folder_role_of(special_use.as_deref()),
                    unread_count: unread.max(0) as usize,
                    thread_count: threads.max(0) as usize,
                });
            }
            let open_tasks = repos::list_tasks(conn, repos::TaskStatus::Open, 500)
                .map_err(DbError::into_rusqlite)?
                .len();
            let waiting_count = repos::list_open_followups(conn)
                .map_err(DbError::into_rusqlite)?
                .len();
            let needs_you: i64 = conn.query_row(
                "SELECT count(DISTINCT m.thread_key) FROM messages m
                 JOIN folders f ON f.id = m.folder_id
                 WHERE f.special_use = '\\Inbox' AND m.needs_reply = 1",
                [],
                |row| row.get(0),
            )?;
            let inbox_unread: i64 = conn.query_row(
                "SELECT count(DISTINCT m.thread_key) FROM messages m
                 JOIN folders f ON f.id = m.folder_id
                 WHERE f.special_use = '\\Inbox' AND m.seen = 0",
                [],
                |row| row.get(0),
            )?;
            Ok((
                folders_out,
                open_tasks,
                waiting_count,
                needs_you.max(0) as usize,
                inbox_unread.max(0) as usize,
            ))
        });
        let Ok((folders, tasks_count, waiting_count, needs_you_count, inbox_unread)) = read else {
            return;
        };
        let tree_accounts: Vec<TreeAccount> = self
            .accounts
            .iter()
            .enumerate()
            .map(|(i, a)| TreeAccount {
                id: a.id.unsigned_abs(),
                account_name: a.account_name.clone(),
                email: a.email.clone(),
                color: crate::calendar_ui::calendar_color(a.color.as_deref(), i),
            })
            .collect();
        let spam_count: usize = folders
            .iter()
            .filter(|f| f.role == FolderRole::Junk)
            .map(|f| f.thread_count)
            .sum();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.folder_tree.accounts = tree_accounts;
            sidebar.folder_tree.folders = folders;
            sidebar.folder_tree.spam_count = Some(spam_count);
            for item in &mut sidebar.items {
                item.count = match item.id {
                    crate::chrome::NavId::Inbox => Some(inbox_unread),
                    crate::chrome::NavId::NeedsYou => Some(needs_you_count),
                    crate::chrome::NavId::Waiting => Some(waiting_count),
                    crate::chrome::NavId::Tasks => Some(tasks_count),
                    _ => None,
                };
            }
            cx.notify();
        });
    }

    // ------------------------------------------------------------------
    // Waiting & Tasks
    // ------------------------------------------------------------------

    fn connect_waiting(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.waiting_list,
            |shell, _, event: &WaitingListEvent, cx| match event {
                WaitingListEvent::Select(id) => shell.open_waiting_item(id, cx),
            },
        )
        .detach();

        cx.subscribe(
            &self.waiting_sheet,
            |shell, _, event: &WaitingSheetEvent, cx| match event {
                WaitingSheetEvent::SendNudge {
                    message_id,
                    body_text,
                    body_html,
                } => shell.send_waiting_nudge(*message_id, body_text, body_html, cx),
                WaitingSheetEvent::StopWaiting(id) => shell.stop_waiting_followup(*id, cx),
                WaitingSheetEvent::SaveDraft { message_id, body } => {
                    let id = *message_id;
                    let body = body.clone();
                    let _ = shell.services.db().write(move |tx| {
                        repos::cache_nudge_draft(tx, id, &body).map_err(DbError::into_rusqlite)
                    });
                }
                WaitingSheetEvent::DictateRequested => shell.toggle_waiting_dictation(cx),
                WaitingSheetEvent::Ferris(ev) => shell.handle_waiting_ferris_event(ev.clone(), cx),
            },
        )
        .detach();
    }

    pub(crate) fn load_waiting(&mut self, cx: &mut Context<Self>) {
        self.refresh_rail(cx);
        let selected = self.waiting_list.read(cx).selected_id.clone().or_else(|| {
            self.waiting_list
                .read(cx)
                .rows
                .first()
                .map(|r| r.message_id.clone())
        });
        if let Some(id) = selected {
            self.open_waiting_item(&id, cx);
        } else {
            self.waiting_sheet
                .update(cx, |sheet, cx| sheet.set_item(None, cx));
        }
    }

    pub(crate) fn open_waiting_item(&mut self, id: &str, cx: &mut Context<Self>) {
        let Ok(message_id) = id.parse::<i64>() else {
            return;
        };
        self.waiting_list.update(cx, |list, cx| {
            list.selected_id = Some(id.to_owned());
            cx.notify();
        });
        let db = self.services.db().clone();
        let now_ms = chrono::Local::now().timestamp_millis();
        let today = chrono::Local::now().date_naive();
        let loaded = db.read(|conn| {
            let row = conn
                .query_row(
                    "SELECT m.id, m.subject, m.to_json, m.date, m.from_name, m.from_addr,
                            b.text_plain, b.html_raw, f.nudged_at, f.nudge_draft
                     FROM followups f
                     JOIN messages m ON m.id = f.message_id
                     LEFT JOIN message_bodies b ON b.message_id = m.id
                     WHERE f.message_id = ?1",
                    [message_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                            r.get::<_, Option<String>>(7)?,
                            r.get::<_, Option<i64>>(8)?,
                            r.get::<_, Option<String>>(9)?,
                        ))
                    },
                )
                .optional()?;
            Ok(row)
        });
        let Ok(Some((
            id,
            subject,
            to_json,
            date,
            from_name,
            from_addr,
            text,
            html,
            nudged_at,
            draft,
        ))) = loaded
        else {
            self.waiting_sheet
                .update(cx, |sheet, cx| sheet.set_item(None, cx));
            return;
        };
        let to_addrs: Vec<String> = to_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<repos::Recipient>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.address)
            .collect();
        let days_waiting = date
            .map(|d| ((now_ms - d).max(0) / 86_400_000) as u32)
            .unwrap_or(0);
        let nudged_today = nudged_at.is_some_and(|at| {
            chrono::DateTime::from_timestamp_millis(at)
                .map(|dt| dt.with_timezone(&chrono::Local).date_naive() == today)
                .unwrap_or(false)
        });
        let threat = self
            .services
            .db()
            .read_err(|conn| ferripost_security::threat_assessment(conn, id));
        let mut source = crate::reader::MessageData {
            id,
            threat: threat.ok().flatten(),
            from_name,
            from_addr,
            date,
            body_text: text,
            body_html: html,
            overlay_active: self.overlay_active(cx),
            text_scale: self.state.read(cx).text_scale,
            ..Default::default()
        };
        source.to = to_addrs
            .iter()
            .map(|addr| crate::reader::Recipient {
                name: None,
                address: addr.clone(),
            })
            .collect();
        let item = WaitingItem {
            message_id: id,
            subject,
            to_addrs,
            days_waiting,
            nudged_today,
            source: Some(source),
            loading: false,
        };
        self.waiting_sheet.update(cx, |sheet, cx| {
            sheet.set_item(Some(item), cx);
            if let Some(draft_text) = draft {
                let editor = sheet.editor();
                editor.update(cx, |ed, cx| {
                    ed.set_document(
                        crate::composer::RichDocument::from_plain_text(&draft_text),
                        cx,
                    );
                });
                sheet.sync_ferris_has_text(cx);
            }
        });
    }

    fn send_waiting_nudge(
        &mut self,
        message_id: i64,
        body_text: &str,
        body_html: &str,
        cx: &mut Context<Self>,
    ) {
        let now_ms = chrono::Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let meta = db.read(|conn| {
            conn.query_row(
                "SELECT m.account_id, m.subject, m.to_json, m.message_id, m.refs
                 FROM messages m WHERE m.id = ?1",
                [message_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()
        });
        let Ok(Some((account_id, subject, to_json, parent_msgid, refs))) = meta else {
            self.read_failed(cx);
            return;
        };
        let Some(account) = self.accounts.iter().find(|a| a.id == account_id) else {
            self.read_failed(cx);
            return;
        };
        let to: Vec<String> = to_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<repos::Recipient>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.address)
            .collect();
        if to.is_empty() {
            self.read_failed(cx);
            return;
        }
        let subj = subject.unwrap_or_default();
        let reply_subject = if subj.to_lowercase().starts_with("re:") {
            subj
        } else {
            format!("Re: {subj}")
        };
        let mut references: Vec<String> = refs
            .as_deref()
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        references.extend(parent_msgid.iter().cloned());
        let payload = OutboxPayload {
            encrypt: None,
            to,
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: reply_subject,
            text_body: body_text.to_owned(),
            html_body: (!body_html.is_empty()).then(|| body_html.to_owned()),
            reply_to_message_id: Some(message_id),
            in_reply_to: parent_msgid,
            references,
            attachments: Vec::new(),
        };
        let domain = address_domain(&account.email);
        let result = db.write(|tx| {
            let (_, _, notify) = self
                .services
                .outbox
                .enqueue_in_tx(tx, account_id, &payload, domain, false, None)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            repos::mark_followup_nudged(tx, message_id, now_ms).map_err(DbError::into_rusqlite)?;
            Ok(notify)
        });
        match result {
            Ok(notify) => {
                notify.notify_one();
                self.load_waiting(cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    pub(crate) fn stop_waiting_followup(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let result = self
            .services
            .db()
            .write(|tx| repos::dismiss_followup(tx, message_id).map_err(DbError::into_rusqlite));
        if result.is_err() {
            self.read_failed(cx);
            return;
        }
        self.load_waiting(cx);
        self.refresh_sidebar_folders(cx);
    }

    fn connect_tasks(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.tasks_list,
            |shell, _, event: &TasksListEvent, cx| match event {
                TasksListEvent::Select(id) => shell.open_task_item(*id, cx),
                TasksListEvent::ToggleDone(id, done) => shell.set_task_done(*id, *done, cx),
                TasksListEvent::FilterChanged(_) => shell.load_tasks(cx),
            },
        )
        .detach();
    }

    pub(crate) fn load_tasks(&mut self, cx: &mut Context<Self>) {
        let filter = {
            let list = self.tasks_list.read(cx);
            TaskFilter::from_flags(list.show_open, list.show_completed)
        };
        let db = self.services.db().clone();
        let read = db.read(|conn| {
            let mut records = Vec::new();
            if matches!(filter, TaskFilter::Open | TaskFilter::All) {
                records.extend(
                    repos::list_tasks(conn, repos::TaskStatus::Open, 500)
                        .map_err(DbError::into_rusqlite)?,
                );
            }
            if matches!(filter, TaskFilter::Completed | TaskFilter::All) {
                records.extend(
                    repos::list_tasks(conn, repos::TaskStatus::Done, 500)
                        .map_err(DbError::into_rusqlite)?,
                );
            }
            let mut rows = Vec::with_capacity(records.len());
            for task in records {
                let source_subject = match task.source_id {
                    Some(msg_id) => conn
                        .query_row(
                            "SELECT from_name, subject FROM messages WHERE id = ?1",
                            [msg_id],
                            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
                        )
                        .optional()?
                        .map(|(from, subj)| match (from, subj) {
                            (Some(f), Some(s)) if !f.is_empty() => format!("{f} — {s}"),
                            (_, Some(s)) => s,
                            (Some(f), None) => f,
                            _ => String::new(),
                        })
                        .filter(|s| !s.is_empty()),
                    None => None,
                };
                let sync_state = conn
                    .query_row(
                        "SELECT o.pending_op, tc.synced_etag
                         FROM task_caldav tc
                         LEFT JOIN cal_objects o ON o.calendar_id = tc.calendar_id AND o.uid = tc.uid
                         WHERE tc.task_id = ?1 LIMIT 1",
                        [task.id],
                        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
                    )
                    .optional()?
                    .map(|(pending, etag)| {
                        if pending.is_some() {
                            TaskSyncState::Pending
                        } else if etag.is_some() {
                            TaskSyncState::Synced
                        } else {
                            TaskSyncState::Pending
                        }
                    });
                rows.push(TaskRow {
                    id: task.id.unsigned_abs(),
                    title: task.title,
                    done: task.status != repos::TaskStatus::Open,
                    due_date: task.due_date,
                    sync_state,
                    source_subject,
                });
            }
            Ok(rows)
        });
        let Ok(rows) = read else {
            self.read_failed(cx);
            return;
        };
        let selected_id = self.tasks_list.update(cx, |list, cx| {
            list.rows = rows;
            let visible = list.visible_rows();
            if !visible.iter().any(|row| Some(row.id) == list.selected_id) {
                list.selected_id = visible.first().map(|row| row.id);
            }
            let selected = list.selected_id;
            cx.notify();
            selected
        });
        if let Some(id) = selected_id {
            self.open_task_item(id as i64, cx);
        } else {
            self.display_task_item(None, cx);
        }
        self.refresh_rail(cx);
        self.refresh_sidebar_folders(cx);
    }

    pub(crate) fn open_task_item(&mut self, task_id: i64, cx: &mut Context<Self>) {
        self.tasks_list.update(cx, |list, cx| {
            list.selected_id = Some(task_id.unsigned_abs());
            cx.notify();
        });
        let db = self.services.db().clone();
        let row_meta = self
            .tasks_list
            .read(cx)
            .rows
            .iter()
            .find(|r| r.id == task_id.unsigned_abs())
            .cloned();
        let loaded = db.read(|conn| {
            let task = repos::get_task(conn, task_id).map_err(DbError::into_rusqlite)?;
            let Some(task) = task else {
                return Ok(None);
            };
            let source = match task.source_id {
                Some(msg_id) => conn
                    .query_row(
                        "SELECT m.id, m.thread_key, m.from_name, m.from_addr, m.date, b.text_plain, b.html_raw
                         FROM messages m
                         LEFT JOIN message_bodies b ON b.message_id = m.id
                         WHERE m.id = ?1",
                        [msg_id],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, Option<i64>>(4)?,
                                r.get::<_, Option<String>>(5)?,
                                r.get::<_, Option<String>>(6)?,
                            ))
                        },
                    )
                    .optional()?,
                None => None,
            };
            Ok(Some((task, source)))
        });
        let Ok(Some((task, source))) = loaded else {
            self.display_task_item(None, cx);
            return;
        };
        let (thread_key, message) = match source {
            Some((id, tk, from_name, from_addr, date, body_text, body_html)) => (
                Some(tk),
                Some(crate::reader::MessageData {
                    id,
                    threat: self
                        .services
                        .db()
                        .read_err(|conn| ferripost_security::threat_assessment(conn, id))
                        .ok()
                        .flatten(),
                    from_name,
                    from_addr,
                    date,
                    body_text,
                    body_html,
                    overlay_active: self.overlay_active(cx),
                    text_scale: self.state.read(cx).text_scale,
                    ..Default::default()
                }),
            ),
            None => (None, None),
        };
        let item = TaskItem {
            id: task.id,
            title: task.title,
            done: task.status != repos::TaskStatus::Open,
            due_date: task.due_date,
            sync_state: row_meta.as_ref().and_then(|r| r.sync_state),
            source_subject: row_meta.and_then(|r| r.source_subject),
            thread_key,
            source: message,
            loading: false,
        };
        self.display_task_item(Some(item), cx);
    }

    fn display_task_item(&mut self, item: Option<TaskItem>, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let env = crate::reader::ReaderEnv::new(state.theme, state.mode, state.language);
        let shell = cx.weak_entity();
        self.task_sheet = cx.new(|cx| {
            crate::reader::TaskSheet::new(env, item, cx)
                .on_toggle_done({
                    let shell = shell.clone();
                    move |id, done, _, cx| {
                        let _ = shell.update(cx, |s, cx| s.set_task_done(id, done, cx));
                    }
                })
                .on_open_source({
                    let shell = shell.clone();
                    move |thread_key, _, cx| {
                        let _ = shell.update(cx, |s, cx| s.jump_to_thread(thread_key, cx));
                    }
                })
        });
        cx.notify();
    }

    pub(crate) fn set_task_done(&mut self, task_id: i64, done: bool, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let result = self.services.db().write(|tx| {
            repos::toggle_task_done(tx, task_id, done, now).map_err(DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
            return;
        }
        self.load_tasks(cx);
    }

    // ------------------------------------------------------------------
    // OverrideMenu, ReportProblemDialog & Settings action flags
    // ------------------------------------------------------------------

    fn connect_overrides_and_dialogs(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.override_menu,
            |shell, _, event: &OverrideEvent, cx| {
                shell.change(cx, |s| s.override_menu_open = false);
                shell.sync_overlay_active(cx);
                if let OverrideEvent::Pick(category) = event
                    && let Some(key) = shell.inbox_list.read(cx).selected_key.clone()
                {
                    let slug = category.map(category_slug);
                    let result = shell.services.db().write(|tx| {
                        repos::override_thread_category(tx, &key, slug)
                            .map_err(DbError::into_rusqlite)
                    });
                    if result.is_err() {
                        shell.read_failed(cx);
                    } else {
                        let lang = shell.state.read(cx).language;
                        let text = match category {
                            Some(_) => match lang {
                                Language::De => "Kategorie festgelegt".to_owned(),
                                Language::En => "Category updated".to_owned(),
                            },
                            None => t(lang, StringKey::OverrideReset).to_owned(),
                        };
                        let now = chrono::Local::now().timestamp_millis();
                        shell
                            .toasts
                            .push(crate::chrome::Toast::info(10, text, now), now);
                        shell.load_mailbox(cx);
                    }
                }
                cx.notify();
            },
        )
        .detach();

        cx.subscribe(
            &self.report_problem,
            |shell, _, event: &ReportProblemEvent, cx| match event {
                ReportProblemEvent::CopyRequested { report } => {
                    cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                }
                ReportProblemEvent::OpenRequested { url } => {
                    if url.starts_with("https://") {
                        cx.open_url(url);
                    }
                }
                ReportProblemEvent::Close => {
                    shell.sync_overlay_active(cx);
                }
            },
        )
        .detach();

        cx.observe(&self.settings, |shell, settings, cx| {
            let (help_open, report_open, reset_widths) = {
                let s = &settings.read(cx).state;
                (s.help_open, s.report_open, s.pane_widths_reset)
            };
            if help_open || report_open || reset_widths {
                settings.update(cx, |view, _| {
                    view.state.help_open = false;
                    view.state.report_open = false;
                    view.state.pane_widths_reset = false;
                });
            }
            if help_open {
                shell.help.update(cx, |help, cx| {
                    help.closed = false;
                    cx.notify();
                });
                shell.change(cx, |s| s.help_open = true);
                shell.sync_overlay_active(cx);
            }
            if report_open {
                shell
                    .report_problem
                    .update(cx, |dialog, cx| dialog.open(cx));
                shell.sync_overlay_active(cx);
            }
            if reset_widths {
                shell.change(cx, |s| {
                    s.list_width = LIST;
                    s.rail_width = RAIL;
                });
                shell.persist_pane_widths(cx);
            }
        })
        .detach();
    }

    pub(crate) fn open_settings_page(&mut self, page: SettingsPageId, cx: &mut Context<Self>) {
        self.set_view(ShellView::Settings, cx);
        self.settings.update(cx, |settings, cx| {
            settings.page = page;
            cx.notify();
        });
    }

    pub(crate) fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, cx| {
            settings.state.language = match settings.state.language {
                Language::En => Language::De,
                Language::De => Language::En,
            };
            cx.notify();
        });
    }
}
