//! End-to-end wiring for CommandBar, InboxList row/filter/account actions,
//! Sidebar folder tree, Waiting list & nudge sheet, Tasks list & sheet,
//! OverrideMenu, ReportProblemDialog, and Settings help/report/reset triggers.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{Language, Pool, folder_text};
use ferripost_db::repos;
use ferripost_mail::outbox::{DraftCopy, OutboxPayload};
use gpui::{AppContext, ClipboardItem, Context};
use rusqlite::OptionalExtension;

use crate::chrome::command_bar::CmdAction;
use crate::chrome::folder_tree::{
    AccountEntry as TreeAccount, FolderEntry, FolderRole, UnifiedTarget,
};
use crate::chrome::sidebar::SidebarEvent;
use crate::composer::{
    FerrisNoteStore, ReplyMode, RichDocument, build_bodies, nudge_note_slot, sanitize_outgoing_html,
};
use crate::lists::Mbox;
use crate::lists::account_filter::AccountFilterEvent;
use crate::lists::inbox_list::{InboxActionEvent, RowAction};
use crate::lists::tasks_list::{TaskRow, TasksListEvent};
use crate::lists::waiting_list::WaitingListEvent;
use crate::overlays::override_menu::{AiCategory, OverrideEvent};
use crate::reader::{TaskItem, WaitingItem, WaitingSheetEvent};
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{Shell, ShellView};
use crate::views::ReportProblemEvent;

use super::ferris_writes::Desk;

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
        self.connect_task_scan(cx);
        self.connect_overrides_and_dialogs(cx);
        self.refresh_sidebar_folders(cx);
        self.load_waiting(cx);
        self.load_tasks(cx);
    }

    fn connect_command_bar(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.command_bar, |shell, _, action: &CmdAction, cx| {
            let targets = shell.inbox_list.read(cx).targets();
            match action {
                CmdAction::Reply => shell.open_inline_reply(ReplyMode::Reply, cx),
                CmdAction::ReplyAll => shell.open_inline_reply(ReplyMode::ReplyAll, cx),
                CmdAction::Forward => {
                    shell.forward_thread(cx);
                }
                CmdAction::ScheduleMeeting => {
                    shell.schedule_meeting_from_thread(cx);
                }
                CmdAction::Dictate => shell.dictate_mail(cx),
                CmdAction::File => shell.act_on_threads(&targets, RowAction::File, cx),
                CmdAction::Snooze => shell.act_on_threads(&targets, RowAction::Snooze, cx),
                CmdAction::Move => shell.act_on_threads(&targets, RowAction::Move, cx),
                CmdAction::Delete => shell.act_on_threads(&targets, RowAction::Delete, cx),
                CmdAction::Spam => shell.act_on_threads(&targets, RowAction::Spam, cx),
                CmdAction::NotSpam => shell.act_on_threads(&targets, RowAction::NotSpam, cx),
                CmdAction::ToggleRead => shell.act_on_threads(&targets, RowAction::ToggleRead, cx),
                CmdAction::ToggleFlag => shell.act_on_threads(&targets, RowAction::ToggleFlag, cx),
            }
        })
        .detach();
    }

    fn connect_inbox_actions(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.inbox_list,
            |shell, _, event: &InboxActionEvent, cx| match event {
                InboxActionEvent::RowAction {
                    thread_keys,
                    action,
                } => shell.act_on_threads(thread_keys, *action, cx),
                InboxActionEvent::GroupSenders => shell.group_senders(cx),
                InboxActionEvent::Settle { outbox_id, arrived } => {
                    shell.settle_unknown(*outbox_id, *arrived, cx);
                }
                InboxActionEvent::Planned { outbox_id, action } => {
                    shell.act_on_planned(*outbox_id, *action, cx);
                }
                InboxActionEvent::LoadMore => {
                    let list = shell.inbox_list.read(cx);
                    let loaded = list.total_rows.unwrap_or(list.rows.len());
                    if loaded >= shell.mailbox.limit {
                        shell.load_more_threads(cx);
                    }
                }
                InboxActionEvent::FilterNeedsYou(enabled) => {
                    shell.paint_watch.clicked(Pool::FolderSwitch);
                    shell.inbox_list.update(cx, |list, cx| {
                        list.needs_you_only = *enabled;
                        cx.notify();
                    });
                    shell.load_mailbox(cx);
                }
                InboxActionEvent::ClearFilters => {
                    shell.paint_watch.clicked(Pool::FolderSwitch);
                    shell.mailbox.folder_id = None;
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
                    shell.paint_watch.clicked(Pool::FolderSwitch);
                    shell.mailbox.folder_id = None;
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
                    shell.paint_watch.clicked(Pool::FolderSwitch);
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
                    shell.mailbox.folder_id = folder_id.and_then(|id| i64::try_from(id).ok());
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

    /// Reads the folders and counts in the background and shows them.
    pub(crate) fn refresh_sidebar_folders(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let read = cx
            .background_executor()
            .spawn(async move { db.read_err(repos::sidebar_counts) });
        self.sidebar_task = Some(cx.spawn(async move |shell, cx| {
            let counts = read.await;
            let _ = shell.update(cx, |shell, cx| match counts {
                Ok(counts) => shell.show_sidebar_counts(counts, cx),
                Err(error) => shell.services.report("sidebar counts", &error),
            });
        }));
    }

    fn show_sidebar_counts(&mut self, counts: repos::SidebarCounts, cx: &mut Context<Self>) {
        let folders: Vec<FolderEntry> = counts
            .folders
            .into_iter()
            .map(|folder| {
                let path = folder_text(self.path_in_mailbox(folder.account_id, &folder.path));
                let name = match folder.delimiter.as_deref() {
                    Some(d) if !d.is_empty() => path.rsplit(d).next(),
                    _ => None,
                };
                FolderEntry {
                    id: folder.id.unsigned_abs(),
                    account_id: folder.account_id.unsigned_abs(),
                    name: name.unwrap_or(&path).to_owned(),
                    role: folder_role_of(folder.special_use.as_deref()),
                    path: path.into_owned(),
                    delimiter: folder.delimiter,
                    unread_count: folder.unread as usize,
                    thread_count: folder.threads as usize,
                }
            })
            .collect();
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
            sidebar.folder_tree.show_user_folders = true;
            sidebar.folder_tree.spam_count = Some(spam_count);
            for item in &mut sidebar.items {
                item.count = match item.id {
                    crate::chrome::NavId::Inbox => Some(counts.inbox as usize),
                    crate::chrome::NavId::NeedsYou => Some(counts.needs_you as usize),
                    crate::chrome::NavId::Waiting => Some(counts.waiting as usize),
                    crate::chrome::NavId::Tasks => Some(counts.open_tasks as usize),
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
        let editor = self.waiting_sheet.read(cx).editor();
        cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx))
            .detach();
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
                WaitingSheetEvent::DictateRequested => shell.dictate_mail(cx),
                WaitingSheetEvent::Ferris(event) => {
                    shell.handle_ferris_bar(Desk::FollowUp, event, cx);
                }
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
        let shown = self.waiting_sheet.read(cx).current_item();
        let is_shown = shown.is_some_and(|item| item.message_id == message_id);
        if !is_shown {
            self.stop_ferris_writing(cx);
            self.keep_follow_up_draft(cx);
        }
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
            // A refresh of the shown item leaves alone what is being written.
            if !is_shown {
                let draft = RichDocument::from_plain_text(draft.as_deref().unwrap_or_default());
                sheet
                    .editor()
                    .update(cx, |editor, cx| editor.set_document(draft, cx));
            }
        });
    }

    pub(super) fn send_waiting_nudge(
        &mut self,
        message_id: i64,
        text: &str,
        html: &str,
        cx: &mut Context<Self>,
    ) {
        type Sent = (i64, Option<String>, String, String, Option<String>);
        let sent = self.services.db().read(|conn| {
            Ok(conn.query_row(
                "SELECT account_id, from_addr, COALESCE(subject, ''), COALESCE(to_json, '[]'), thread_key
                 FROM messages WHERE id = ?1",
                [message_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )?)
        });
        let Ok((account_id, from, subject, to, thread_key)): Result<Sent, _> = sent else {
            self.read_failed(cx);
            return;
        };
        let to: Vec<repos::Recipient> = serde_json::from_str(&to).unwrap_or_default();
        // The reminder comes from the address that the mail came from.
        let from = from.unwrap_or_default().trim().to_owned();
        let mut own = self.senders_of(account_id).into_iter();
        let Some(from) = own.find(|own| own.email.eq_ignore_ascii_case(&from)) else {
            let lang = self.state.read(cx).language;
            let text = fmt(lang, StringKey::FollowUpUnknownSender, &[("addr", &from)]);
            self.push_error(text, None, cx);
            return;
        };
        let signature = self.load_signature_for_account(account_id, &from.email);
        let typed = DraftCopy {
            thread_key,
            text: text.to_owned(),
            html: html.to_owned(),
            follow_up: true,
        };
        let (text_body, html) = build_bodies(text, html, signature.as_ref());
        let (Some(first), Ok(html)) = (to.first(), sanitize_outgoing_html(&html)) else {
            self.read_failed(cx);
            return;
        };
        let name = first.name.clone().unwrap_or_else(|| first.address.clone());
        let payload = OutboxPayload {
            encrypt: None,
            from: Some(from.email),
            to: to.into_iter().map(|recipient| recipient.address).collect(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: if subject.to_lowercase().starts_with("re:") {
                subject
            } else {
                format!("Re: {subject}")
            },
            text_body,
            html_body: (!html.is_empty()).then_some(html),
            reply_to_message_id: Some(message_id),
            in_reply_to: None,
            references: Vec::new(),
            attachments: Vec::new(),
            draft: Some(typed),
            calendar: None,
            unsubscribes: None,
        };
        let now = chrono::Local::now().timestamp_millis();
        let nudged = |tx: &rusqlite::Connection| {
            repos::mark_followup_nudged(tx, message_id, now)?;
            Ok(())
        };
        if self
            .queue_mail(account_id, payload, None, nudged, cx)
            .is_err()
        {
            self.save_failed(cx);
            return;
        }
        let lang = self.state.read(cx).language;
        let text = fmt(lang, StringKey::ToastNudgeSent, &[("name", &name)]);
        self.push_info_toast(text, now, cx);
        self.load_waiting(cx);
    }

    pub(crate) fn stop_waiting_followup(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let result = self.services.db().write(|tx| {
            repos::dismiss_followup(tx, message_id)?;
            let to = "SELECT to_json FROM messages WHERE id = ?1";
            let to = tx.query_row(to, [message_id], |row| row.get::<_, Option<String>>(0));
            Ok(to.optional()?.flatten())
        });
        let Ok(to) = result else {
            self.save_failed(cx);
            return;
        };
        let to: Vec<repos::Recipient> = to
            .and_then(|to| serde_json::from_str(&to).ok())
            .unwrap_or_default();
        let to = to.first().map_or("?", |to| to.address.as_str());
        let text = fmt(
            self.state.read(cx).language,
            StringKey::ToastStopWaiting,
            &[("name", to)],
        );
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
        FerrisNoteStore::shared(cx)
            .update(cx, |store, _| store.clear(&nudge_note_slot(message_id)));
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
        let db = self.services.db().clone();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let read = db.read(|conn| {
            let mut records = Vec::new();
            for status in [repos::TaskStatus::Open, repos::TaskStatus::Done] {
                let listed = repos::list_tasks(conn, status, 500);
                records.extend(listed?);
            }
            let sync = ferripost_dav::vtodo::task_sync_states(conn, now_ms)?;
            let mut subject = conn.prepare_cached("SELECT subject FROM messages WHERE id = ?1")?;
            let mut rows = Vec::with_capacity(records.len());
            for task in records {
                let source_subject = match task.source_id {
                    Some(id) => subject
                        .query_row([id], |row| row.get::<_, Option<String>>(0))
                        .optional()?
                        .flatten()
                        .filter(|subject| !subject.is_empty()),
                    None => None,
                };
                rows.push(TaskRow {
                    id: task.id.unsigned_abs(),
                    title: task.title,
                    done: task.status != repos::TaskStatus::Open,
                    due_date: task.due_date,
                    sync_state: sync.get(&task.id).copied(),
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
        self.show_task_scan(cx);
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
            let task = repos::get_task(conn, task_id)?;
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
        let (task, source) = match loaded {
            Ok(Some(found)) => found,
            Ok(None) => return self.display_task_item(None, cx),
            Err(_) => return self.read_failed(cx),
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
        let result = self
            .services
            .db()
            .write(|tx| repos::toggle_task_done(tx, task_id, done, now));
        if result.is_err() {
            self.save_failed(cx);
            return;
        }
        super::caldav::sync_tasks_soon(&self.services);
        self.load_tasks(cx);
    }

    // ------------------------------------------------------------------
    // OverrideMenu, ReportProblemDialog & Settings action flags
    // ------------------------------------------------------------------

    fn connect_overrides_and_dialogs(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.override_menu,
            |shell, _, event: &OverrideEvent, cx| {
                shell.show_overlay(None, cx);
                if let OverrideEvent::Pick(category) = event
                    && let Some(key) = shell.inbox_list.read(cx).selected_key.clone()
                {
                    let slug = category.map(category_slug);
                    let result = shell
                        .services
                        .db()
                        .write(|tx| repos::override_thread_category(tx, &key, slug));
                    if result.is_err() {
                        shell.save_failed(cx);
                    } else {
                        let lang = shell.state.read(cx).language;
                        let key = match category {
                            Some(_) => StringKey::OverrideSet,
                            None => StringKey::OverrideReset,
                        };
                        let text = t(lang, key).to_owned();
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
            |shell, dialog, event: &ReportProblemEvent, cx| match event {
                ReportProblemEvent::CopyRequested { report } => {
                    cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                    dialog.update(cx, |dialog, cx| {
                        dialog.set_status(StringKey::ReportCopied, cx);
                    });
                }
                ReportProblemEvent::OpenRequested { url } => {
                    if url.starts_with("https://") {
                        cx.open_url(url);
                        dialog.update(cx, |dialog, cx| {
                            dialog.set_status(StringKey::ReportOpened, cx);
                        });
                    } else {
                        dialog.update(cx, |dialog, cx| {
                            dialog.set_status(StringKey::ReportOpenFailed, cx);
                        });
                    }
                }
                // The log may be empty now.
                ReportProblemEvent::Close => {
                    let count = dialog.read(cx).log_len();
                    shell.settings.update(cx, |settings, cx| {
                        settings.state.error_count = count;
                        cx.notify();
                    });
                }
            },
        )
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
