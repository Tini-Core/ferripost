//! What happens to a mail after Send (see also [`super::planned_mail`]): the time it can be taken back, the row
//! in the Sent list until the server's copy arrives, and the way back to the
//! composer when it was taken back or could not be sent.
//!
//! The answered thread is hidden at once but archived only when the reply is
//! really out.

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, MailOutcome};
use ferripost_db::{DbError, repos, repos::OutboxState};
use ferripost_mail::outbox::{DraftCopy, OutboxAttachment, OutboxPayload, undo_window};
use gpui::{Context, Entity};
use rusqlite::{Connection, OptionalExtension};

use super::compose_assist::resolve_forward_attachments_async;
use super::draft_store;
use crate::chrome::{Countdown, Toast, ToastAction, ToastCommand, ToastKind};
use crate::composer::attachments::AttachmentSource;
use crate::composer::{
    ComposeSheet, Composer as _, ComposerPhase, NEW_MESSAGE_SLOT, OutgoingAttachment,
    OutgoingDraft, ReplyComposerCard, SendBlocker,
};
use crate::lists::{EchoState, Mbox, SentEcho};
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{Shell, ShellView};

/// A mail that was sent in this session, until its copy shows up in Sent.
pub(crate) struct OutgoingMail {
    pub(crate) outbox_id: i64,
    account_id: i64,
    from_addr: String,
    to: Option<String>,
    pub(super) subject: String,
    queued_at_ms: i64,
    /// Until then the mail can be taken back.
    pub(super) undo_until_ms: i64,
    /// The user chose the time it goes out.
    pub(super) planned: bool,
    /// Its server is out of reach. It goes out once that is back.
    pub(super) offline: bool,
    outcome: Option<MailOutcome>,
    pub(super) toast_id: u64,
    archives: Option<ThreadsToArchive>,
}

/// Threads that are archived once a mail is out, with their messages: the one
/// it answers, or the old issues of the newsletter it leaves.
pub(super) struct ThreadsToArchive {
    keys: Vec<String>,
    ids: Vec<i64>,
}

/// Where a mail was written.
#[derive(Clone)]
pub(crate) enum SendDesk {
    Sheet(Entity<ComposeSheet>),
    Card(Entity<ReplyComposerCard>),
}

impl From<Entity<ComposeSheet>> for SendDesk {
    fn from(sheet: Entity<ComposeSheet>) -> Self {
        Self::Sheet(sheet)
    }
}

impl From<Entity<ReplyComposerCard>> for SendDesk {
    fn from(card: Entity<ReplyComposerCard>) -> Self {
        Self::Card(card)
    }
}

impl SendDesk {
    /// Whether the user still looks at it.
    pub(super) fn is_shown(&self, shell: &Shell, cx: &Context<Shell>) -> bool {
        match self {
            Self::Sheet(_) => shell.view(cx) == ShellView::Compose,
            Self::Card(card) => {
                shell.view(cx) == ShellView::Inbox
                    && shell.email_sheet.read(cx).reply_card().as_ref() == Some(card)
            }
        }
    }

    /// Whether the mail is still meant to go out: it was not discarded while
    /// its files were fetched, and nobody continues to write it elsewhere.
    fn still_sending(&self, thread: Option<&str>, shell: &Shell, cx: &Context<Shell>) -> bool {
        match self {
            Self::Sheet(sheet) => sheet.read(cx).phase() == ComposerPhase::Sending,
            Self::Card(card) => {
                let open = shell.email_sheet.read(cx).reply_card();
                card.read(cx).phase() == ComposerPhase::Sending
                    && (shell.drafts.reply_thread() != thread
                        || open.is_none_or(|open| open == *card))
            }
        }
    }

    fn block(&self, blocker: SendBlocker, cx: &mut Context<Shell>) {
        match self {
            Self::Sheet(sheet) => sheet.update(cx, |sheet, cx| sheet.block(blocker, cx)),
            Self::Card(card) => card.update(cx, |card, cx| card.block(blocker, cx)),
        }
    }
}

/// The least time for a mail from earlier to be seen and taken back.
pub(super) const SHORTEST_RESUME_WINDOW: Duration = Duration::from_secs(15);

/// How long a row stays in the Sent list when the server's copy never comes.
/// A mail of unknown fate stays until that is settled.
fn echo_lifetime(outcome: MailOutcome) -> Option<Duration> {
    match outcome {
        MailOutcome::Sent => Some(Duration::from_secs(90)),
        MailOutcome::Failed => Some(Duration::from_secs(10)),
        MailOutcome::Unknown => None,
    }
}

/// `quiet_since` is given for a mail that waited: threads that got something
/// new after that time stay where they are.
pub(super) fn threads_to_archive(
    tx: &Connection,
    payload: &OutboxPayload,
    quiet_since: Option<i64>,
) -> rusqlite::Result<Option<ThreadsToArchive>> {
    let draft = payload.draft.as_ref().filter(|draft| !draft.follow_up);
    let answered = draft.and_then(|draft| draft.thread_key.clone());
    let issues = payload.unsubscribes.iter().flat_map(|left| &left.archive);
    let mut keys: Vec<String> = answered.into_iter().chain(issues.cloned()).collect();
    if let Some(since) = quiet_since {
        let mut news = tx.prepare(
            "SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
             WHERE m.thread_key = ?1 AND coalesce(m.internal_date, m.date) > ?2
               AND coalesce(f.special_use, '') NOT IN ('\\Sent', '\\Drafts')",
        )?;
        let mut quiet = Vec::new();
        for key in keys {
            if !news.exists(rusqlite::params![key, since])? {
                quiet.push(key);
            }
        }
        keys = quiet;
    }
    if keys.is_empty() {
        return Ok(None);
    }
    let mut ids = Vec::new();
    let mut stmt = tx.prepare("SELECT id FROM messages WHERE thread_key = ?1")?;
    for key in &keys {
        for id in stmt.query_map([key], |row| row.get(0))? {
            ids.push(id?);
        }
    }
    Ok(Some(ThreadsToArchive { keys, ids }))
}

fn stored_attachment(
    attachment: &OutgoingAttachment,
    db: &ferripost_db::DbHandle,
) -> Option<OutboxAttachment> {
    let bytes = match &attachment.source {
        AttachmentSource::InMemory { bytes } => bytes.clone(),
        AttachmentSource::Forward { attachment_id } => {
            // The name makes sure that the number still means the same file.
            let path: Option<String> = db
                .read(|conn| {
                    Ok(conn
                        .query_row(
                            "SELECT local_path FROM attachments
                         WHERE id = ?1 AND coalesce(filename, ?2) = ?2",
                            rusqlite::params![attachment_id, attachment.filename],
                            |row| row.get(0),
                        )
                        .optional()?)
                })
                .ok()
                .flatten()
                .flatten();
            std::fs::read(path.filter(|path| !path.trim().is_empty())?).ok()?
        }
    };
    Some(OutboxAttachment::from_bytes(
        attachment.filename.clone(),
        attachment.mime_type.clone(),
        &bytes,
    ))
}

/// The mail as the outbox stores it. `None` when the content of an
/// attachment is not on this computer.
fn outbox_payload(draft: &OutgoingDraft, db: &ferripost_db::DbHandle) -> Option<OutboxPayload> {
    let attachments = draft
        .attachments
        .iter()
        .map(|attachment| stored_attachment(attachment, db))
        .collect::<Option<_>>()?;
    Some(OutboxPayload {
        encrypt: draft.encrypt.or_else(|| {
            use crate::composer::PlannedSecurity::{OpenPgp, OpenPgpPq, Smime};
            matches!(draft.planned_security, OpenPgpPq | OpenPgp | Smime).then_some(true)
        }),
        from: Some(draft.from_addr.clone()).filter(|from| !from.is_empty()),
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        bcc: draft.bcc.clone(),
        subject: draft.subject.clone(),
        text_body: draft.text_body.clone(),
        html_body: (!draft.html_body.is_empty()).then(|| draft.html_body.clone()),
        reply_to_message_id: draft.reply_to_message_id,
        in_reply_to: None,
        references: Vec::new(),
        attachments,
        draft: Some(DraftCopy {
            thread_key: draft.thread_key.clone(),
            text: draft.typed_text.clone(),
            html: draft.typed_html.clone(),
            follow_up: false,
        }),
        calendar: None,
        unsubscribes: None,
    })
}

/// Names the answered mail in the headers, so that the thread stays together.
/// The mail may be gone: moved on another device, or outside the period that
/// the account keeps. The reply must go out nevertheless.
fn thread_headers(tx: &Connection, payload: &mut OutboxPayload) -> rusqlite::Result<()> {
    let Some(parent) = payload.reply_to_message_id else {
        return Ok(());
    };
    let thread = payload
        .draft
        .as_ref()
        .and_then(|draft| draft.thread_key.as_deref());
    type Ids = (Option<String>, Option<String>);
    let found: Option<Ids> = tx
        .query_row(
            "SELECT message_id, refs FROM messages WHERE id = ?1 OR thread_key = ?2
             ORDER BY id = ?1 DESC, date DESC LIMIT 1",
            rusqlite::params![parent, thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((message_id, refs)) = found else {
        return Ok(());
    };
    payload.references = refs
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(str::to_owned)
        .chain(message_id.clone())
        .collect();
    payload.in_reply_to = message_id;
    Ok(())
}

impl Shell {
    /// Sends what was written. Attachments of a forwarded mail that are not
    /// on this computer are fetched first.
    pub(crate) fn send_draft(
        &mut self,
        desk: SendDesk,
        draft: OutgoingDraft,
        cx: &mut Context<Self>,
    ) {
        let account_id = match &desk {
            SendDesk::Sheet(_) => draft.account_id,
            SendDesk::Card(_) => self.drafts.reply.as_ref().map(|reply| reply.account_id),
        };
        let account_id =
            account_id.filter(|id| self.accounts.iter().any(|account| account.id == *id));
        let Some(account_id) = account_id else {
            // A disconnected account cannot send.
            desk.block(SendBlocker::DeliveryUnavailable, cx);
            return;
        };
        if let Some(payload) = outbox_payload(&draft, self.services.db()) {
            self.queue_draft(&desk, account_id, payload, draft.send_at, cx);
            return;
        }
        let Some(runtime) = self.services.tokio() else {
            desk.block(SendBlocker::SendFailed, cx);
            return;
        };
        // Fetching takes a while. The mail stays a draft until it is queued.
        let stored = match &desk {
            SendDesk::Sheet(sheet) => {
                let draft = sheet.read(cx).snapshot(cx);
                self.store_draft(NEW_MESSAGE_SLOT, Some(&draft), cx)
            }
            SendDesk::Card(_) => self.save_inline_reply_draft(cx),
        };
        if !stored {
            desk.block(SendBlocker::SendFailed, cx);
            return;
        }
        let (thread, send_at) = (draft.thread_key.clone(), draft.send_at);
        let services = self.services.clone();
        let work = runtime.spawn(async move {
            let mut draft = draft;
            draft.attachments =
                resolve_forward_attachments_async(&services, draft.attachments).await?;
            outbox_payload(&draft, services.db()).ok_or(SendBlocker::SendFailed)
        });
        cx.spawn(async move |shell, cx| {
            let payload = work.await.unwrap_or(Err(SendBlocker::SendFailed));
            let _ = shell.update(cx, |shell, cx| {
                if !desk.still_sending(thread.as_deref(), shell, cx) {
                    return;
                }
                match payload {
                    Ok(payload) => shell.queue_draft(&desk, account_id, payload, send_at, cx),
                    Err(blocker) => {
                        desk.block(blocker, cx);
                        if !desk.is_shown(shell, cx) {
                            shell.push_error_toast(StringKey::ToastSendFailed, None, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn queue_draft(
        &mut self,
        desk: &SendDesk,
        account_id: i64,
        payload: OutboxPayload,
        send_at: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let thread = payload.draft.as_ref().and_then(|d| d.thread_key.clone());
        let queued = self.queue_mail(account_id, payload, send_at, |_| Ok(()), cx);
        if queued.is_err() {
            desk.block(SendBlocker::SendFailed, cx);
            return;
        }
        let shown = desk.is_shown(self, cx);
        match desk {
            SendDesk::Sheet(sheet) => sheet.update(cx, |sheet, cx| sheet.clear_fields(cx)),
            SendDesk::Card(card) => {
                card.update(cx, |card, cx| card.forget_note(cx));
                // Another reply may be open by now.
                if self.email_sheet.read(cx).reply_card().as_ref() == Some(card) {
                    self.close_inline_reply(false, cx);
                }
            }
        }
        if shown {
            // The thread of a planned reply stays in the list.
            if let Some(thread) = thread.filter(|thread| self.is_about_to_leave(thread)) {
                self.select_neighbor_of(&[thread], cx);
            }
            self.set_view(ShellView::Inbox, cx);
        }
        self.load_mailbox(cx);
    }

    /// Puts a mail into the outbox. It goes out at `send_at`, or once the time
    /// to take it back is over. `also` runs in the same transaction.
    pub(crate) fn queue_mail(
        &mut self,
        account_id: i64,
        mut payload: OutboxPayload,
        send_at: Option<i64>,
        also: impl FnOnce(&Connection) -> Result<(), DbError>,
        cx: &mut Context<Self>,
    ) -> Result<(), AppError> {
        if !self.accounts.iter().any(|account| account.id == account_id) {
            return Err(AppError::Unavailable);
        }
        let services = self.services.clone();
        let queued = services.db().write(|tx| {
            // The address may have been removed a moment ago.
            if repos::sender_of_mail(tx, account_id, payload.from.as_deref())?.is_none() {
                return Err(DbError::NotFound("sender address"));
            }
            thread_headers(tx, &mut payload)?;
            let setting = repos::get_setting(tx, "compose.undoSeconds")?;
            let undo = undo_window(setting.as_deref());
            let (id, undo_until) = services.outbox.enqueue(tx, account_id, &payload, undo)?;
            // A chosen time may have passed while files were fetched.
            let planned = send_at.filter(|at| *at > undo_until);
            if let Some(at) = planned
                && !repos::reschedule_outbox(tx, id, at, true)?
            {
                return Err(DbError::InvalidInput("time of a planned mail"));
            }
            let row = repos::get_outbox(tx, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            // The outbox has it all now, in the same transaction.
            let archives = threads_to_archive(tx, &payload, None)?;
            if let Some(draft) = payload.draft.as_ref().filter(|draft| !draft.follow_up) {
                let key = draft.thread_key.as_deref();
                repos::delete_draft(tx, key.unwrap_or(NEW_MESSAGE_SLOT))?;
            }
            also(tx)?;
            Ok((row, archives))
        });
        let (row, archives) = match queued {
            Ok(queued) => queued,
            Err(error) => {
                services.report("queueing a mail", &error);
                return Err(AppError::Unavailable);
            }
        };
        services.outbox.wake();

        let until = row.send_at;
        let mail = self.outgoing_mail(&row, &payload, until, archives);
        if mail.planned {
            self.show_planned(mail.toast_id, mail.outbox_id, until, cx);
            self.outgoing.insert(0, mail);
            self.show_echoes(cx);
        } else {
            self.count_down(mail, StringKey::ToastSendingIn, cx);
        }
        Ok(())
    }

    /// Shows how long a mail can be taken back, and the mail in the Sent list.
    /// `text` may name its subject and recipient.
    pub(super) fn count_down(
        &mut self,
        mail: OutgoingMail,
        text: StringKey,
        cx: &mut Context<Self>,
    ) {
        let text = fmt(
            self.state.read(cx).language,
            text,
            &[
                ("addr", &mail.from_addr),
                ("subject", &mail.subject),
                ("name", mail.to.as_deref().unwrap_or("—")),
                ("n", "{n}"),
            ],
        );
        self.show_countdown(&mail, text, cx);
        self.outgoing.insert(0, mail);
        self.show_echoes(cx);
    }

    fn show_countdown(&mut self, mail: &OutgoingMail, text: String, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let mut toast = Toast::info(mail.toast_id, text.clone(), mail.queued_at_ms);
        toast.kind = ToastKind::Countdown;
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::ToastUndo).to_owned(),
            kbd: Some("Z".to_owned()),
            command: ToastCommand::UndoSend(mail.outbox_id),
        });
        toast.secondary = Some(ToastAction {
            label: t(lang, StringKey::ToastSendNow).to_owned(),
            kbd: None,
            command: ToastCommand::SendNow(mail.outbox_id),
        });
        toast.countdown = Some(Countdown {
            until_ms: mail.undo_until_ms,
            text_template: text,
            done_text: t(lang, StringKey::ToastSending).to_owned(),
        });
        self.toasts.push(toast, mail.queued_at_ms);
        cx.notify();
    }

    /// Whether a thread is hidden because the mail that archives it is on its
    /// way.
    pub(crate) fn is_about_to_leave(&self, thread_key: &str) -> bool {
        self.outgoing.iter().any(|mail| {
            let archives = mail.archives.iter().flat_map(|threads| &threads.keys);
            mail.outcome.is_none()
                && !mail.planned
                && !mail.offline
                && archives.into_iter().any(|key| key == thread_key)
        })
    }

    /// The undo key: takes back the last mail that still waits. Returns
    /// whether there was one.
    pub(crate) fn undo_last_send(&mut self, cx: &mut Context<Self>) -> bool {
        let now = chrono::Local::now().timestamp_millis();
        let shown =
            self.toasts
                .current
                .as_ref()
                .and_then(|toast| match toast.action.as_ref()?.command {
                    ToastCommand::UndoSend(id) => Some(id),
                    _ => None,
                });
        // A planned mail or one without a connection can wait for days. The key
        // takes it back only while the toast offers that.
        let mut waiting = self
            .outgoing
            .iter()
            .filter(|mail| mail.outcome.is_none())
            .filter(|mail| mail.offline || now < mail.undo_until_ms)
            .filter(|mail| !(mail.planned || mail.offline) || Some(mail.outbox_id) == shown)
            .map(|mail| mail.outbox_id);
        let latest = waiting.clone().next();
        // The one whose countdown is on the screen comes first.
        let waiting = waiting.find(|id| Some(*id) == shown).or(latest);
        if let Some(id) = waiting {
            self.undo_send(id, cx);
        }
        waiting.is_some()
    }

    /// Takes a mail back and opens its text in the composer again.
    pub(crate) fn undo_send(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let services = self.services.clone();
        let now = chrono::Local::now().timestamp_millis();
        let canceled = services.db().write(|tx| {
            let canceled = services.outbox.cancel(tx, outbox_id)?;
            let Some((_, payload)) = canceled else {
                return Ok(None);
            };
            let row =
                repos::get_outbox(tx, outbox_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            // Nobody wrote the mail that leaves a newsletter.
            if payload.unsubscribes.is_some() {
                return Ok(Some(None));
            }
            draft_store::put_back(tx, &row, &payload, now).map(Some)
        });
        match canceled {
            Ok(Some(draft)) => {
                services.outbox.wake();
                let mail = self.outgoing.iter().find(|m| m.outbox_id == outbox_id);
                let hidden = mail.and_then(|mail| mail.archives.as_ref()?.keys.first().cloned());
                self.forget_outgoing(outbox_id, cx);
                self.load_waiting(cx);
                match (draft, hidden) {
                    (Some(key), _) => self.open_draft(&key, cx),
                    (None, Some(thread)) => self.open_from_list(thread, cx),
                    (None, None) => {}
                }
                self.load_mailbox(cx);
            }
            // The worker already has it.
            Ok(None) => self.toast_key(StringKey::ToastNothingUndo, cx),
            Err(_) => self.save_failed(cx),
        }
    }

    /// Ends the time to take a mail back.
    pub(crate) fn send_now(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let sent = self
            .services
            .db()
            .write_err(|tx| repos::reschedule_outbox(tx, outbox_id, now, false));
        if sent.is_err() {
            self.save_failed(cx);
            return;
        }
        self.services.outbox.wake();
        if let Some(mail) = self.outgoing.iter_mut().find(|m| m.outbox_id == outbox_id) {
            mail.undo_until_ms = now;
            let id = mail.toast_id;
            self.toasts.dismiss(id, now);
            self.toast_key(StringKey::ToastSending, cx);
        }
    }

    /// Opens the draft of a mail that failed.
    pub(crate) fn open_failed(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let row = self
            .services
            .db()
            .read_err(|conn| repos::get_outbox(conn, outbox_id));
        let Ok(Some(row)) = row else {
            self.read_failed(cx);
            return;
        };
        let key = draft_store::unsent_key(&row);
        let waits = self
            .services
            .db()
            .read_err(|conn| repos::get_draft(conn, &key));
        if matches!(waits, Ok(Some(_))) {
            self.open_draft(&key, cx);
            return;
        }
        // It is already back in its thread.
        let payload = OutboxPayload::read(&row.payload_json).ok();
        match payload.and_then(|payload| payload.draft?.thread_key) {
            Some(thread) => self.show_reply(&thread, cx),
            None => self.new_compose(cx),
        }
    }

    /// Starts the countdown of mails that missed their time, because the app
    /// was closed or the computer slept. They go out one after the other, so
    /// that each can be seen and taken back.
    pub(crate) fn resume_overdue_mails(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let resumed = self.services.db().write_err(|tx| {
            let setting = repos::get_setting(tx, "compose.undoSeconds")?;
            let undo = undo_window(setting.as_deref()).max(SHORTEST_RESUME_WINDOW);
            let window = i64::try_from(undo.as_millis()).unwrap_or(i64::MAX);
            let mut resumed = Vec::new();
            let mut until = now;
            for row in repos::overdue_outbox(tx, now)? {
                let payload = OutboxPayload::read(&row.payload_json).ok();
                // Calendar messages follow from the calendar. A damaged mail
                // comes back as a draft at once.
                let written =
                    payload.filter(|mail| mail.calendar.is_none() || mail.draft.is_some());
                let Some(payload) = written else {
                    repos::resume_overdue(tx, row.id, now, now)?;
                    continue;
                };
                until += window;
                if repos::resume_overdue(tx, row.id, now, until)? {
                    let archives = threads_to_archive(tx, &payload, Some(row.created_at))?;
                    resumed.push((row, payload, until, archives));
                }
            }
            Ok::<_, DbError>(resumed)
        });
        let Ok(resumed) = resumed else {
            self.read_failed(cx);
            return;
        };
        self.services.outbox.wake();
        // The one that goes out first has its countdown on top.
        for (row, payload, until, archives) in resumed.into_iter().rev() {
            self.outgoing.retain(|mail| mail.outbox_id != row.id);
            let mail = self.outgoing_mail(&row, &payload, until, archives);
            self.count_down(mail, StringKey::ToastStillWaiting, cx);
        }
        self.show_echoes(cx);
    }

    pub(super) fn outgoing_mail(
        &mut self,
        row: &repos::OutboxRecord,
        payload: &OutboxPayload,
        undo_until_ms: i64,
        archives: Option<ThreadsToArchive>,
    ) -> OutgoingMail {
        let account = self.accounts.iter().find(|a| a.id == row.account_id);
        let toast_id = self.toasts.next_id();
        OutgoingMail {
            outbox_id: row.id,
            account_id: row.account_id,
            from_addr: payload
                .from
                .clone()
                .or_else(|| account.map(|a| a.email.clone()))
                .unwrap_or_default(),
            to: payload.to.first().cloned(),
            subject: payload.subject.clone(),
            queued_at_ms: chrono::Local::now().timestamp_millis(),
            undo_until_ms,
            planned: row.planned,
            offline: false,
            outcome: None,
            toast_id,
            archives,
        }
    }

    /// What earlier runs of the app left in the outbox.
    pub(crate) fn pick_up_outbox(&mut self, cx: &mut Context<Self>) {
        let left = self.services.db().read_err(|conn| {
            Ok::<_, DbError>((repos::planned_outbox(conn)?, repos::unknown_outbox(conn)?))
        });
        let Ok((planned, unknown)) = left else {
            self.read_failed(cx);
            return;
        };
        for row in planned {
            // It answers a thread that stays in the list, see `mail_finished`.
            let payload = OutboxPayload::read(&row.payload_json).unwrap_or_else(|rescued| *rescued);
            let mail = self.outgoing_mail(&row, &payload, row.send_at, None);
            self.outgoing.push(mail);
        }
        for row in unknown {
            let payload = OutboxPayload::read(&row.payload_json).unwrap_or_else(|rescued| *rescued);
            if payload.calendar.is_none() || payload.draft.is_some() {
                let mut mail = self.outgoing_mail(&row, &payload, 0, None);
                mail.queued_at_ms = row.created_at;
                mail.outcome = Some(MailOutcome::Unknown);
                self.outgoing.push(mail);
            }
        }
        self.resume_overdue_mails(cx);
    }

    /// The user knows better what became of a mail of unknown fate: it arrived,
    /// or it goes back to the drafts.
    pub(crate) fn settle_unknown(&mut self, outbox_id: i64, arrived: bool, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let settled = self.services.db().write_err(|tx| {
            if arrived {
                return repos::mark_outbox_sent(tx, outbox_id).map(|_| None);
            }
            let Some(row) = repos::get_outbox(tx, outbox_id)? else {
                return Ok(None);
            };
            let Some((_, payload)) = repos::take_unknown_outbox(tx, outbox_id)? else {
                return Ok(None);
            };
            let payload = OutboxPayload::read(&payload).unwrap_or_else(|rescued| *rescued);
            draft_store::put_back(tx, &row, &payload, now)
        });
        match settled {
            Ok(draft) => {
                self.forget_outgoing(outbox_id, cx);
                if let Some(key) = draft {
                    self.open_draft(&key, cx);
                }
            }
            Err(_) => self.save_failed(cx),
        }
    }

    /// Forgets mails of unknown fate whose copy is in the Sent folder by now.
    fn settle_arrived(&mut self, cx: &mut Context<Self>) {
        let is_unknown = |mail: &OutgoingMail| mail.outcome == Some(MailOutcome::Unknown);
        if !self.outgoing.iter().any(is_unknown) {
            return;
        }
        let settled = self.services.db().write_err(|tx| {
            let mut settled = Vec::new();
            for (row, in_sent) in repos::interrupted_outbox(tx)? {
                if in_sent && row.state == OutboxState::Unknown {
                    repos::mark_outbox_sent(tx, row.id)?;
                    settled.push(row.id);
                }
            }
            Ok::<_, DbError>(settled)
        });
        match settled {
            Ok(settled) => self
                .outgoing
                .retain(|mail| !settled.contains(&mail.outbox_id)),
            Err(_) => self.save_failed(cx),
        }
    }

    /// Names recipients that the server refused while the others got the mail.
    pub(crate) fn report_refused(&mut self, refused: &[String], cx: &mut Context<Self>) {
        if !refused.is_empty() {
            let text = fmt(
                self.state.read(cx).language,
                StringKey::ToastRefused,
                &[("addr", &refused.join(", "))],
            );
            self.push_error(text, None, cx);
        }
    }

    fn push_error_toast(
        &mut self,
        key: StringKey,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let text = t(self.state.read(cx).language, key).to_owned();
        self.push_error(text, action, cx);
    }

    /// An error stays until the user closes it.
    pub(crate) fn push_error(
        &mut self,
        text: String,
        action: Option<ToastAction>,
        cx: &mut Context<Self>,
    ) {
        let now = chrono::Local::now().timestamp_millis();
        let toast_id = self.toasts.next_id();
        let mut toast = Toast::info(toast_id, text, now);
        toast.kind = ToastKind::Error;
        toast.dismiss = true;
        toast.action = action;
        self.toasts.push(toast, now);
        cx.notify();
    }

    /// The outbox reports what became of a mail.
    pub(crate) fn mail_finished(
        &mut self,
        outbox_id: i64,
        outcome: MailOutcome,
        invitation: bool,
        cx: &mut Context<Self>,
    ) {
        let now = chrono::Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let mut archives = None;
        let mut sent_as = None;
        let mut waited = false;
        if let Some(mail) = self.outgoing.iter_mut().find(|m| m.outbox_id == outbox_id) {
            mail.outcome = Some(outcome);
            archives = mail
                .archives
                .take()
                .filter(|_| !mail.planned && !mail.offline);
            waited = mail.planned || mail.offline;
            sent_as = Some(mail.from_addr.clone());
            let id = mail.toast_id;
            self.toasts.dismiss(id, now);
            if let Some(lifetime) = echo_lifetime(outcome) {
                cx.spawn(async move |shell, cx| {
                    cx.background_executor().timer(lifetime).await;
                    let _ = shell.update(cx, |shell, cx| shell.forget_outgoing(outbox_id, cx));
                })
                .detach();
            }
        }
        if waited && outcome == MailOutcome::Sent {
            archives = self.threads_answered_by(outbox_id, cx);
        }
        let problem = match (outcome, invitation) {
            (MailOutcome::Sent, _) => None,
            (MailOutcome::Unknown, true) => Some(StringKey::ToastInviteUnknown),
            (MailOutcome::Unknown, false) => Some(StringKey::ToastSendUnknown),
            (MailOutcome::Failed, true) => Some(StringKey::ToastInviteFailed),
            (MailOutcome::Failed, false) => Some(StringKey::ToastSendFailed),
        };
        if let Some(key) = problem {
            let open = (key == StringKey::ToastSendFailed).then(|| ToastAction {
                label: t(lang, StringKey::ToastOpenDraft).to_owned(),
                kbd: None,
                command: ToastCommand::OpenFailed(outbox_id),
            });
            self.push_error_toast(key, open, cx);
            self.bring_reply_home(outbox_id, cx);
            self.refresh_rail(cx);
        } else if let Some(addr) = sent_as {
            let text = fmt(lang, StringKey::ToastSentAs, &[("addr", &addr)]);
            self.push_info_toast(text, now, cx);
        }
        if let Some(threads) = archives.filter(|_| outcome == MailOutcome::Sent) {
            self.act_on_messages(&threads.ids, repos::MailAction::Archive, cx);
        } else {
            self.load_mailbox(cx);
        }
        self.show_echoes(cx);
    }

    /// Puts the draft of a reply that failed back into its thread, unless
    /// another reply is open there.
    fn bring_reply_home(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let waiting = self.services.db().read_err(|conn| {
            let Some(row) = repos::get_outbox(conn, outbox_id)? else {
                return Ok(None);
            };
            let key = draft_store::unsent_key(&row);
            let draft = repos::get_draft(conn, &key)?;
            Ok::<_, DbError>(
                draft
                    .as_ref()
                    .and_then(draft_store::answers)
                    .map(|t| (key, t)),
            )
        });
        if let Ok(Some((key, thread))) = waiting
            && self.drafts.reply_thread() != Some(thread.as_str())
        {
            self.take_home(&key, &thread, cx);
        }
    }

    /// Catches up on mails whose event was missed.
    pub(crate) fn check_outgoing(&mut self, cx: &mut Context<Self>) {
        let open: Vec<i64> = self
            .outgoing
            .iter()
            .filter(|mail| mail.outcome.is_none())
            .map(|mail| mail.outbox_id)
            .collect();
        for id in open {
            let row = self
                .services
                .db()
                .read_err(|conn| repos::get_outbox(conn, id));
            let outcome = match row.ok().flatten().as_ref().map(|row| row.state) {
                Some(OutboxState::Sent) => MailOutcome::Sent,
                Some(OutboxState::Unknown) => MailOutcome::Unknown,
                Some(OutboxState::Error) => MailOutcome::Failed,
                _ => continue,
            };
            self.mail_finished(id, outcome, false, cx);
        }
    }

    pub(super) fn forget_outgoing(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        if let Some(index) = self.outgoing.iter().position(|m| m.outbox_id == outbox_id) {
            let mail = self.outgoing.remove(index);
            self.toasts.dismiss(mail.toast_id, now);
            self.show_echoes(cx);
        }
    }

    /// Shows the mails on their way above the Sent list, except those whose
    /// copy is already in it.
    pub(crate) fn show_echoes(&mut self, cx: &mut Context<Self>) {
        self.settle_arrived(cx);
        let list = self.inbox_list.read(cx);
        let echoes: Vec<SentEcho> = if list.mbox == Mbox::Sent {
            let mut shown: Vec<_> = self
                .outgoing
                .iter()
                .filter(|mail| !list.rows.iter().any(|row| is_copy_of(mail, row)))
                .collect();
            // Planned mails come last, the next one first.
            shown.sort_by_key(|mail| mail.planned.then_some(mail.undo_until_ms));
            shown.into_iter().map(|mail| self.echo(mail)).collect()
        } else {
            Vec::new()
        };
        if *list.echoes != echoes {
            self.inbox_list.update(cx, |list, cx| {
                list.echoes = Arc::new(echoes);
                cx.notify();
            });
        }
    }

    fn echo(&self, mail: &OutgoingMail) -> SentEcho {
        let account = self.accounts.iter().find(|a| a.id == mail.account_id);
        SentEcho {
            outbox_id: mail.outbox_id,
            account_label: account.map(|a| a.account_name.clone()).unwrap_or_default(),
            account_color: crate::calendar_ui::calendar_color(
                account.and_then(|a| a.color.as_deref()),
                mail.account_id.unsigned_abs() as usize,
            ),
            to_name: mail.to.clone().unwrap_or_else(|| "—".to_owned()),
            subject: mail.subject.clone(),
            server: account.map(|a| a.smtp_host.clone()).unwrap_or_default(),
            state: match mail.outcome {
                Some(MailOutcome::Failed) => EchoState::Failed,
                Some(MailOutcome::Unknown) => EchoState::Unknown,
                None if mail.offline => EchoState::Offline,
                None if mail.planned => EchoState::Planned(mail.undo_until_ms),
                None | Some(MailOutcome::Sent) => EchoState::Sending,
            },
        }
    }

    /// Runs the button of a toast.
    pub(crate) fn run_toast_command(&mut self, command: ToastCommand, cx: &mut Context<Self>) {
        match command {
            ToastCommand::UndoRemoval => self.undo_last(cx),
            ToastCommand::UndoSend(id) => self.undo_send(id, cx),
            ToastCommand::SendNow(id) => self.send_now(id, cx),
            ToastCommand::UndoAnswer(id) => self.undo_answer(id, cx),
            ToastCommand::OpenFailed(id) => self.open_failed(id, cx),
            ToastCommand::BringBackDraft => self.bring_back_draft(cx),
            ToastCommand::UndoDiscard => {
                self.bring_back_discarded(cx);
            }
            ToastCommand::OpenLink => self.open_suspicious_link(cx),
            ToastCommand::ReportProblem => {
                self.report_problem.update(cx, |dialog, cx| dialog.open(cx));
            }
            ToastCommand::OpenAccounts => self.open_settings_page(SettingsPageId::Accounts, cx),
        }
    }
}

/// Whether the list already shows the server's copy of a mail.
fn is_copy_of(mail: &OutgoingMail, row: &crate::lists::MailRowData) -> bool {
    mail.outcome == Some(MailOutcome::Sent)
        && row.account_id == mail.account_id.unsigned_abs()
        && row.date_ms >= Some(mail.queued_at_ms - 60_000)
        && bare_subject(&row.subject) == bare_subject(&mail.subject)
}

/// A subject without `Re:`, `Fwd:` and the like.
fn bare_subject(subject: &str) -> String {
    let mut rest = subject.trim().to_lowercase();
    while let Some(after) = ["re:", "aw:", "fwd:", "fw:", "wg:"]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))
    {
        rest = after.trim_start().to_owned();
    }
    rest
}

#[cfg(test)]
#[path = "sending_tests.rs"]
mod tests;
