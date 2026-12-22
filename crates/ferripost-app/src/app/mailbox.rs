//! Read bounded mailbox pages and selected threads off the UI thread.
//! Replacing the task cancels delivery of stale results on rapid selection.
//! Message actions (read/flag/archive/trash) update the local rows and
//! enqueue the corresponding IMAP op in one transaction.
use crate::chrome::command_bar::ThreadState;
use crate::lists::{MailRowData, MailboxCounts, Mbox, inbox_list::InboxEvent};
use crate::reader::{
    AttachmentInfo, EmailSheet, EmailSheetEvent, LinkClickDecision, MailboxKind, MessageBoxEvent,
    MessageData, MessageDetails, ReaderEnv, Recipient, SuggestedTask,
};
use crate::shell::Shell;
use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{AppEvent, MessageId};
use ferripost_db::repos;
use ferripost_security::ThreatLevel;
use gpui::{AppContext, Context};
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;
use std::sync::Arc;

/// The initial mailbox page size; `load_more_threads` expands it by this
/// step each time the user scrolls near the bottom.
pub(crate) const MAILBOX_PAGE: usize = 500;

fn recipient(value: repos::Recipient) -> Recipient {
    Recipient {
        name: value.name,
        address: value.address,
    }
}
/// Everything the look of an open thread depends on.
type ReaderLook = (
    crate::theme::Theme,
    crate::theme::Mode,
    ferripost_core::Language,
    Mbox,
);

/// The thread in the reader with the data that it was built from.
#[derive(PartialEq)]
pub(crate) struct ShownThread {
    key: String,
    subject: String,
    messages: Vec<MessageData>,
    look: ReaderLook,
}

impl Shell {
    pub(crate) fn connect_mailbox(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.inbox_list, |shell, _, event, cx| match event {
            InboxEvent::Reload => shell.load_mailbox(cx),
            InboxEvent::Select(key) => shell.open_thread(key.clone(), cx),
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
                let rows: Vec<_> = threads
                    .into_iter()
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

    pub(crate) fn jump_to_thread(&mut self, key: &str, cx: &mut Context<Self>) {
        self.set_view(crate::shell::ShellView::Inbox, cx);
        self.inbox_list.update(cx, |list, cx| {
            list.selected_key = Some(key.to_owned());
            cx.notify();
        });
        self.open_thread(key.to_owned(), cx);
    }

    pub(crate) fn open_thread(&mut self, key: String, cx: &mut Context<Self>) {
        if self.inline_reply_thread.as_deref() != Some(key.as_str()) {
            self.save_inline_reply_draft(cx);
        }
        let db = self.services.db().clone();
        let (local_only, remote_default, verified_only) = {
            let s = &self.settings.read(cx).state;
            (s.local_only, !s.block_images, s.verified_only)
        };
        let key_for_read = key.clone();
        let read = cx.background_executor().spawn(async move {
            db.read_err::<_, ferripost_db::DbError>(|conn| {
                let rows = repos::get_thread_messages(
                    conn,
                    &key_for_read,
                    local_only,
                    remote_default,
                    verified_only,
                    &[],
                )?;
                let mut hydrated = Vec::with_capacity(rows.len());
                for row in rows {
                    let mut stmt = conn.prepare(
                        "SELECT id, filename, mime_type, size FROM attachments
                         WHERE message_id = ?1 AND (content_id IS NULL OR content_id = '')
                         ORDER BY id",
                    )?;
                    let attachments = stmt
                        .query_map([row.id], |r| {
                            Ok(AttachmentInfo {
                                id: r.get(0)?,
                                filename: r.get(1)?,
                                mime_type: r.get(2)?,
                                size: r.get(3)?,
                            })
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let header_row = repos::get_message_header_details(conn, row.id)?;
                    let meta: Option<(Option<String>, Option<i64>, Option<i64>)> = conn
                        .query_row(
                            "SELECT message_id, internal_date, size FROM messages WHERE id = ?1",
                            [row.id],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    let threat = ferripost_security::threat_assessment(conn, row.id)?;
                    let in_inbox = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
                                       WHERE m.id = ?1 AND f.special_use = '\\Inbox')",
                        [row.id],
                        |r| r.get(0),
                    )?;
                    hydrated.push((row, attachments, header_row, meta, threat, in_inbox));
                }
                let suggestion = repos::get_thread_task_suggestion(conn, &key_for_read)?;
                let has_saved_draft = repos::get_draft(conn, &key_for_read)?
                    .is_some_and(|d| !d.text.trim().is_empty());
                Ok((hydrated, suggestion, has_saved_draft))
            })
        });
        self.thread_task = Some(cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Ok((rows, suggestion, has_saved_draft)) = result else {
                    shell.display_thread(String::new(), Vec::new(), cx);
                    shell.read_failed(cx);
                    return;
                };
                let subject = rows
                    .last()
                    .and_then(|(r, ..)| r.subject.clone())
                    .unwrap_or_default();
                let strip_tracking = shell.settings.read(cx).state.strip_tracking;
                let overlay_active = shell.overlay_active(cx);
                let text_scale = shell.state.read(cx).text_scale;
                let messages: Vec<MessageData> = rows
                    .into_iter()
                    .map(|(row, attachments, header_row, meta, threat, in_inbox)| {
                        let to: Vec<Recipient> = row.to.into_iter().map(recipient).collect();
                        let cc: Vec<Recipient> = row.cc.into_iter().map(recipient).collect();
                        let reply_to: Vec<Recipient> =
                            row.reply_to.into_iter().map(recipient).collect();
                        let from = match (&row.from_name, &row.from_addr) {
                            (_, Some(addr)) => vec![Recipient {
                                name: row.from_name.clone(),
                                address: addr.clone(),
                            }],
                            _ => Vec::new(),
                        };
                        let details = Some(MessageDetails {
                            from,
                            to: to.clone(),
                            cc: cc.clone(),
                            reply_to,
                            subject: row.subject.clone(),
                            date: row.date,
                            received_at: meta.as_ref().and_then(|m| m.1),
                            size: meta.as_ref().and_then(|m| m.2),
                            message_id: meta.and_then(|m| m.0),
                            raw_headers: header_row
                                .as_ref()
                                .map(|h| parse_raw_headers(&h.raw_headers))
                                .unwrap_or_default(),
                            raw_headers_truncated: header_row
                                .as_ref()
                                .is_some_and(|h| h.raw_headers_truncated),
                            ..Default::default()
                        });
                        MessageData {
                            id: row.id,
                            from_name: row.from_name,
                            from_addr: row.from_addr,
                            to,
                            cc,
                            date: row.date,
                            body_text: row.body_text,
                            body_html: row.body_html,
                            attachments,
                            details,
                            e2e_encrypted: row.e2e_encrypted,
                            remote_images_allowed: row.remote_images_allowed,
                            strip_tracking,
                            overlay_active,
                            text_scale,
                            threat,
                            in_inbox,
                            ..Default::default()
                        }
                    })
                    .collect();
                shell.check_open_threats(&messages);
                // Every sync reloads the open thread. Its reply card moves
                // along, and nothing is rebuilt while nothing changed.
                let refreshed = shell
                    .shown_thread
                    .as_ref()
                    .is_some_and(|shown| shown.key == key);
                let shown = ShownThread {
                    key: key.clone(),
                    subject: subject.clone(),
                    messages: messages.clone(),
                    look: shell.reader_look(cx),
                };
                if shell.shown_thread.as_ref() != Some(&shown) {
                    let reply = refreshed
                        .then(|| shell.email_sheet.read(cx).reply_card())
                        .flatten();
                    shell.display_thread(subject, messages, cx);
                    shell
                        .email_sheet
                        .update(cx, |sheet, cx| sheet.set_reply_card(reply, cx));
                    shell.shown_thread = Some(shown);
                }
                let suggested = suggestion.map(|s| SuggestedTask {
                    label: s.label,
                    due: s.due,
                    accepted: s.accepted,
                });
                shell
                    .email_sheet
                    .update(cx, |sheet, cx| sheet.set_suggested_task(suggested, cx));
                if refreshed {
                    // An open reply stays as the user left it.
                } else if has_saved_draft {
                    shell.open_inline_reply_for_thread(&key, crate::composer::ReplyMode::Reply, cx);
                } else {
                    shell.inline_reply_thread = None;
                    shell.inline_reply_account = None;
                    shell.inline_reply_subscription = None;
                }
                let sel = shell
                    .inbox_list
                    .read(cx)
                    .rows
                    .iter()
                    .find(|r| r.thread_key == key);
                if let Some(row) = sel {
                    let unread = row.unread;
                    let flagged = row.flagged;
                    shell.command_bar.update(cx, |bar, cx| {
                        bar.has_thread = true;
                        bar.thread = ThreadState { unread, flagged };
                        cx.notify();
                    });
                }
            });
        }));
    }

    /// Toggles the seen flag of every message in a thread and enqueues the
    /// matching `setFlags` IMAP op — both in one transaction.
    ///
    /// Called from the message list's read toggle (wired in Wave 5D) and
    /// exercised by the wiring tests.
    pub(crate) fn toggle_read(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.set_thread_flag(thread_key, FlagChange::Seen, cx);
    }

    /// Toggles the flagged flag of every message in a thread and enqueues
    /// the matching `setFlags` IMAP op — both in one transaction.
    ///
    /// Called from the message list's flag toggle (wired in Wave 5D) and
    /// exercised by the wiring tests.
    pub(crate) fn toggle_flagged(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.set_thread_flag(thread_key, FlagChange::Flagged, cx);
    }

    /// Queue a move to Spam (`\Junk`).
    pub(crate) fn spam_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.move_thread(thread_key, "\\Junk", cx);
    }

    /// Queue a move out of Spam back to Inbox (`\Inbox`).
    pub(crate) fn not_spam_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.move_thread(thread_key, "\\Inbox", cx);
    }

    /// Prefill and open the EventEditor from the currently open email thread.
    pub(crate) fn schedule_meeting_from_thread(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.inbox_list.read(cx).selected_key.clone() else {
            return;
        };
        let Ok(rows) = self
            .services
            .db()
            .read_err(|conn| repos::get_thread_messages(conn, &key, true, false, true, &[]))
        else {
            self.read_failed(cx);
            return;
        };
        let summary = rows
            .last()
            .and_then(|r| r.subject.clone())
            .unwrap_or_default();
        let own: HashSet<String> = self
            .accounts
            .iter()
            .map(|a| a.email.to_lowercase())
            .collect();
        let mut guests: Vec<String> = Vec::new();
        for row in &rows {
            for addr in row
                .from_addr
                .iter()
                .map(String::as_str)
                .chain(row.to.iter().map(|r| r.address.as_str()))
                .chain(row.cc.iter().map(|r| r.address.as_str()))
            {
                let lower = addr.trim().to_lowercase();
                if lower.is_empty()
                    || own.contains(&lower)
                    || lower.contains("noreply")
                    || lower.contains("no-reply")
                    || guests.iter().any(|g| g.eq_ignore_ascii_case(&lower))
                {
                    continue;
                }
                guests.push(addr.trim().to_owned());
            }
        }
        self.open_meeting_from_thread(summary, guests.join(", "), cx);
    }

    /// Queue a move to Archive without reusing source UIDs.
    pub(crate) fn archive_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.move_thread(thread_key, "\\Archive", cx);
    }

    /// Queue a move to Trash.
    pub(crate) fn delete_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        self.move_thread(thread_key, "\\Trash", cx);
    }

    /// Applies a seen/flagged toggle to every message of the thread and
    /// enqueues the corresponding `setFlags` op atomically.
    fn set_thread_flag(&mut self, thread_key: &str, change: FlagChange, cx: &mut Context<Self>) {
        let key = thread_key.to_owned();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            let (any_set, imap_flag) = match change {
                FlagChange::Seen => (
                    tx.query_row(
                        "SELECT coalesce(max(seen), 0) FROM messages WHERE thread_key = ?1",
                        [thread_key],
                        |row| row.get::<_, i64>(0),
                    )?,
                    "\\Seen",
                ),
                FlagChange::Flagged => (
                    tx.query_row(
                        "SELECT coalesce(max(flagged), 0) FROM messages WHERE thread_key = ?1",
                        [thread_key],
                        |row| row.get::<_, i64>(0),
                    )?,
                    "\\Flagged",
                ),
            };
            let new_value = if any_set != 0 { 0 } else { 1 };
            match change {
                FlagChange::Seen => {
                    tx.execute(
                        "UPDATE messages SET seen = ?1 WHERE thread_key = ?2",
                        rusqlite::params![new_value, thread_key],
                    )?;
                }
                FlagChange::Flagged => {
                    tx.execute(
                        "UPDATE messages SET flagged = ?1 WHERE thread_key = ?2",
                        rusqlite::params![new_value, thread_key],
                    )?;
                }
            }
            // Enqueue the IMAP op for every (account, folder) group.
            let mut stmt = tx.prepare(
                "SELECT DISTINCT account_id, folder_id FROM messages WHERE thread_key = ?1",
            )?;
            let groups: Vec<(i64, i64)> = stmt
                .query_map([thread_key], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            for (account_id, folder_id) in groups {
                let uids: Vec<i64> = {
                    let mut uid_stmt = tx.prepare(
                        "SELECT uid FROM messages WHERE thread_key = ?1 AND folder_id = ?2",
                    )?;
                    uid_stmt
                        .query_map(rusqlite::params![thread_key, folder_id], |row| row.get(0))?
                        .collect::<Result<Vec<_>, _>>()?
                };
                if uids.is_empty() {
                    continue;
                }
                let payload = if new_value != 0 {
                    serde_json::json!({
                        "folderId": folder_id,
                        "uids": uids,
                        "add": [imap_flag],
                    })
                } else {
                    serde_json::json!({
                        "folderId": folder_id,
                        "uids": uids,
                        "remove": [imap_flag],
                    })
                };
                repos::enqueue_op(
                    tx,
                    account_id,
                    repos::OpKind::SetFlags,
                    &payload.to_string(),
                )
                .map_err(ferripost_db::DbError::into_rusqlite)?;
            }
            Ok(())
        });
        if result.is_err() {
            self.read_failed(cx);
            return;
        }
        self.publish_thread_changed(&key);
        self.load_mailbox(cx);
    }

    /// Queue one move per source folder.
    fn move_thread(&mut self, thread_key: &str, target_special_use: &str, cx: &mut Context<Self>) {
        let key = thread_key.to_owned();
        let target = target_special_use.to_owned();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT account_id, folder_id FROM messages WHERE thread_key = ?1",
            )?;
            let groups: Vec<(i64, i64)> = stmt
                .query_map([thread_key], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            for (account_id, folder_id) in groups {
                let uids: Vec<i64> = {
                    let mut uid_stmt = tx.prepare(
                        "SELECT uid FROM messages WHERE thread_key = ?1 AND folder_id = ?2",
                    )?;
                    uid_stmt
                        .query_map(rusqlite::params![thread_key, folder_id], |row| row.get(0))?
                        .collect::<Result<Vec<_>, _>>()?
                };
                if uids.is_empty() {
                    continue;
                }
                // UIDs are folder-scoped. Leave the source row intact until
                // server reconciliation discovers the target's actual UID.
                let already_there: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM folders WHERE id=?1 AND special_use=?2)",
                    rusqlite::params![folder_id, target],
                    |row| row.get(0),
                )?;
                if already_there {
                    continue;
                }
                let payload = serde_json::json!({
                    "folderId": folder_id,
                    "uids": uids,
                    "targetSpecialUse": target,
                });
                repos::enqueue_op(tx, account_id, repos::OpKind::Move, &payload.to_string())
                    .map_err(ferripost_db::DbError::into_rusqlite)?;
            }
            Ok(())
        });
        if result.is_err() {
            self.read_failed(cx);
            return;
        }
        self.publish_thread_changed(&key);
        self.load_mailbox(cx);
    }

    /// Publishes a change event for the first message of the thread (the
    /// event bus has no thread-level variant; `MessageChanged` invalidates
    /// the cached views the same way).
    fn publish_thread_changed(&self, thread_key: &str) {
        let db = self.services.db().clone();
        let first = db.read(|conn| {
            conn.query_row(
                "SELECT id FROM messages WHERE thread_key = ?1 ORDER BY date LIMIT 1",
                [thread_key],
                |row| row.get::<_, i64>(0),
            )
            .optional()
        });
        if let Ok(Some(id)) = first
            && let Ok(message_id) = MessageId::try_from(id)
        {
            self.services
                .events()
                .publish(AppEvent::MessageChanged(message_id));
        }
    }

    fn reader_look(&self, cx: &gpui::App) -> ReaderLook {
        let state = self.state.read(cx);
        let mailbox = self.inbox_list.read(cx).mbox;
        (state.theme, state.mode, state.language, mailbox)
    }

    /// When the local rules find an open mail suspicious, the decision model
    /// gives a second opinion, once per mail.
    fn check_open_threats(&mut self, messages: &[MessageData]) {
        let open: Vec<i64> = messages
            .iter()
            .filter(|message| {
                message.threat.as_ref().is_some_and(|threat| {
                    threat.needs_model_check()
                        && (threat.phishing.level != ThreatLevel::Clear
                            || threat.spam.level != ThreatLevel::Clear)
                })
            })
            .map(|message| message.id)
            .filter(|id| self.threat_checks.insert(*id))
            .collect();
        let Some(runtime) = self.services.tokio().filter(|_| !open.is_empty()) else {
            return;
        };
        let services = Arc::clone(&self.services);
        runtime.spawn(async move {
            let cancel = tokio_util::sync::CancellationToken::new();
            let mut changed = false;
            for id in open {
                let now = chrono::Local::now().timestamp_millis();
                // Without an answer the verdict of the rules stands.
                changed |= services
                    .ai_queue()
                    .check_threats(id, now, &cancel)
                    .await
                    .unwrap_or(false);
            }
            if changed {
                services.events().publish(AppEvent::AnnotationsChanged);
            }
        });
    }

    fn display_thread(
        &mut self,
        subject: String,
        messages: Vec<MessageData>,
        cx: &mut Context<Self>,
    ) {
        self.shown_thread = None;
        let state = self.state.read(cx);
        let env = ReaderEnv::new(state.theme, state.mode, state.language);
        let mbox = match self.inbox_list.read(cx).mbox {
            Mbox::Inbox => MailboxKind::Inbox,
            Mbox::Sent => MailboxKind::Sent,
            Mbox::Spam => MailboxKind::Spam,
        };
        let sheet = cx.new(|cx| {
            let mut s = EmailSheet::new(env, subject, messages, cx);
            s.set_mailbox(mbox, cx);
            s
        });
        self.email_sheet_subscription = Some(cx.subscribe(
            &sheet,
            |shell, _, event: &EmailSheetEvent, cx| match event {
                EmailSheetEvent::Message(_, MessageBoxEvent::LinkClicked(decision)) => {
                    if let LinkClickDecision::OpenExternal(url) = decision
                        && (url.starts_with("https://")
                            || url.starts_with("http://")
                            || url.starts_with("mailto:"))
                    {
                        cx.open_url(url);
                    }
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::AllowSender(addr)) => {
                    let key = format!("images.allow.{}", addr.trim().to_lowercase());
                    let _ = shell.services.db().write(move |tx| {
                        tx.execute(
                            "INSERT INTO settings(key, value) VALUES(?1, '1')
                             ON CONFLICT(key) DO UPDATE SET value = '1'",
                            params![key],
                        )
                    });
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.open_thread(selected, cx);
                    }
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::MoveToJunk) => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.spam_thread(&selected, cx);
                    }
                }
                EmailSheetEvent::NotSpam => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.not_spam_thread(&selected, cx);
                    }
                }
                EmailSheetEvent::AddTask => {
                    shell.decide_thread_task_suggestion(true, cx);
                }
                EmailSheetEvent::DismissTask => {
                    shell.decide_thread_task_suggestion(false, cx);
                }
                EmailSheetEvent::Message(_, _) => {}
            },
        ));
        self.email_sheet = sheet;
        cx.notify();
    }

    pub(crate) fn decide_thread_task_suggestion(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(key) = self.inbox_list.read(cx).selected_key.clone() else {
            return;
        };
        let now_ms = chrono::Local::now().timestamp_millis();
        let res = self.services.db().write(|tx| {
            repos::decide_task_suggestion(tx, &key, accept, now_ms)
                .map_err(ferripost_db::DbError::into_rusqlite)
        });
        if res.is_err() {
            self.read_failed(cx);
            return;
        }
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
            t(lang, StringKey::InYourTasks).to_owned()
        } else {
            t(lang, StringKey::ToastDismiss).to_owned()
        };
        self.push_info_toast(toast, now_ms, cx);
        self.load_tasks(cx);
        self.refresh_rail(cx);
        self.refresh_sidebar_folders(cx);
    }

    pub(crate) fn read_failed(&mut self, cx: &mut Context<Self>) {
        let text = t(self.state.read(cx).language, StringKey::SyncFailed);
        let now = chrono::Local::now().timestamp_millis();
        self.toasts
            .push(crate::chrome::Toast::info(1, text, now), now);
        cx.notify();
    }
}

/// Which flag a thread action toggles.
#[derive(Clone, Copy)]
enum FlagChange {
    Seen,
    Flagged,
}

fn parse_raw_headers(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in raw.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some((_, val)) = out.last_mut() {
                val.push(' ');
                val.push_str(line.trim());
            }
            continue;
        }
        if let Some((name, val)) = line.split_once(':') {
            out.push((name.trim().to_owned(), val.trim().to_owned()));
        }
    }
    out
}
