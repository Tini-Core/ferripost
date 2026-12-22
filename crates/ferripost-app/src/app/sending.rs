//! What happens to a mail after Send: the time it can be taken back, the row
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

use super::compose_assist::{PersistedComposeDraft, resolve_forward_attachments_async};
use crate::chrome::{Countdown, Toast, ToastAction, ToastCommand, ToastKind};
use crate::composer::attachments::AttachmentSource;
use crate::composer::{
    ComposeSheet, NEW_MESSAGE_SLOT, OutgoingAttachment, OutgoingDraft, ReplyComposerCard,
    RestoredDraft, SendBlocker,
};
use crate::lists::{EchoState, Mbox, SentEcho};
use crate::shell::{Shell, ShellView};

/// A mail that was sent in this session, until its copy shows up in Sent.
pub(crate) struct OutgoingMail {
    pub(crate) outbox_id: i64,
    account_id: i64,
    from_addr: String,
    to: Option<String>,
    subject: String,
    queued_at_ms: i64,
    /// Until then the mail can be taken back.
    undo_until_ms: i64,
    outcome: Option<MailOutcome>,
    toast_id: u64,
    /// The answered thread with its messages.
    answered: Option<(String, Vec<i64>)>,
}

/// Where a mail was written.
#[derive(Clone)]
pub(crate) enum SendDesk {
    Sheet(Entity<ComposeSheet>),
    Card(Entity<ReplyComposerCard>),
}

impl SendDesk {
    fn block(&self, blocker: SendBlocker, cx: &mut Context<Shell>) {
        match self {
            Self::Sheet(sheet) => sheet.update(cx, |sheet, cx| sheet.block(blocker, cx)),
            Self::Card(card) => card.update(cx, |card, cx| card.block(blocker, cx)),
        }
    }
}

/// How long a row stays in the Sent list when the server's copy never comes.
fn echo_lifetime(outcome: MailOutcome) -> Duration {
    Duration::from_secs(match outcome {
        MailOutcome::Sent => 90,
        MailOutcome::Unknown => 60,
        MailOutcome::Failed => 10,
    })
}

fn stored_attachment(
    attachment: &OutgoingAttachment,
    db: &ferripost_db::DbHandle,
) -> Option<OutboxAttachment> {
    let bytes = match &attachment.source {
        AttachmentSource::InMemory { bytes } => bytes.clone(),
        AttachmentSource::File { path } => std::fs::read(path).ok()?,
        AttachmentSource::Forward { attachment_id } => {
            let path: Option<String> = db
                .read(|conn| {
                    conn.query_row(
                        "SELECT local_path FROM attachments WHERE id = ?1",
                        [*attachment_id],
                        |row| row.get(0),
                    )
                    .optional()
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
        }),
        calendar: None,
    })
}

/// Names the answered mail in the headers, so that the thread stays together.
fn thread_headers(tx: &Connection, payload: &mut OutboxPayload) -> rusqlite::Result<()> {
    let Some(parent) = payload.reply_to_message_id else {
        return Ok(());
    };
    let (message_id, refs): (Option<String>, Option<String>) = tx.query_row(
        "SELECT message_id, refs FROM messages WHERE id = ?1",
        [parent],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    payload.references = refs
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(str::to_owned)
        .chain(message_id.clone())
        .collect();
    payload.in_reply_to = message_id;
    Ok(())
}

/// Stores the text of a mail that did not go out as a draft again. A draft
/// that was written in the meantime stays.
pub(crate) fn put_draft_back(
    tx: &Connection,
    account_id: i64,
    payload: &OutboxPayload,
    now_ms: i64,
) -> Result<(), DbError> {
    let Some(draft) = &payload.draft else {
        return Ok(());
    };
    if let Some(key) = &draft.thread_key {
        let newer = repos::get_draft(tx, key)?.is_some_and(|draft| !draft.text.trim().is_empty());
        if !newer {
            repos::upsert_draft(tx, key, &draft.text, &draft.html, now_ms)?;
        }
        return Ok(());
    }
    if PersistedComposeDraft::load(tx)?.is_some() {
        return Ok(());
    }
    PersistedComposeDraft::of(&unsent_draft(account_id, payload)).save(tx)?;
    repos::upsert_draft(tx, NEW_MESSAGE_SLOT, &draft.text, &draft.html, now_ms)
}

/// The mail as the composer had it, with its files.
fn unsent_draft(account_id: i64, payload: &OutboxPayload) -> RestoredDraft {
    let attachments = payload
        .attachments
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            Some(OutgoingAttachment::in_memory(
                format!("unsent-{index}"),
                file.filename.clone(),
                file.mime_type.clone(),
                file.bytes()?,
            ))
        })
        .collect();
    let typed = payload.draft.as_ref();
    RestoredDraft {
        account_id: Some(account_id),
        to: payload.to.clone(),
        cc: payload.cc.clone(),
        bcc: payload.bcc.clone(),
        subject: payload.subject.clone(),
        text_body: typed.map(|draft| draft.text.clone()).unwrap_or_default(),
        html_body: typed.map(|draft| draft.html.clone()).unwrap_or_default(),
        encrypt: payload.encrypt,
        attachments,
    }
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
        let account_id = draft
            .account_id
            .filter(|id| self.accounts.iter().any(|account| account.id == *id));
        let Some(account_id) = account_id else {
            // A disconnected account cannot send.
            desk.block(SendBlocker::DeliveryUnavailable, cx);
            return;
        };
        if let Some(payload) = outbox_payload(&draft, self.services.db()) {
            self.queue_draft(&desk, account_id, payload, cx);
            return;
        }
        let Some(runtime) = self.services.tokio() else {
            desk.block(SendBlocker::SendFailed, cx);
            return;
        };
        let services = self.services.clone();
        let work = runtime.spawn(async move {
            let mut draft = draft;
            draft.attachments =
                resolve_forward_attachments_async(&services, draft.attachments).await?;
            outbox_payload(&draft, services.db()).ok_or(SendBlocker::SendFailed)
        });
        cx.spawn(async move |shell, cx| {
            let payload = work.await.unwrap_or(Err(SendBlocker::SendFailed));
            let _ = shell.update(cx, |shell, cx| match payload {
                Ok(payload) => shell.queue_draft(&desk, account_id, payload, cx),
                Err(blocker) => desk.block(blocker, cx),
            });
        })
        .detach();
    }

    fn queue_draft(
        &mut self,
        desk: &SendDesk,
        account_id: i64,
        payload: OutboxPayload,
        cx: &mut Context<Self>,
    ) {
        let thread = payload.draft.as_ref().and_then(|d| d.thread_key.clone());
        let queued = self.queue_mail(account_id, payload, |_| Ok(()), cx);
        if queued.is_err() {
            desk.block(SendBlocker::SendFailed, cx);
            return;
        }
        match desk {
            SendDesk::Sheet(sheet) => sheet.update(cx, |sheet, cx| sheet.clear_fields(cx)),
            SendDesk::Card(_) => self.close_inline_reply(false, cx),
        }
        if let Some(thread) = thread {
            self.select_neighbor_of(&thread, cx);
        }
        self.set_view(ShellView::Inbox, cx);
        self.load_mailbox(cx);
    }

    /// Puts a mail into the outbox and starts the time to take it back.
    /// `also` runs in the same transaction.
    pub(crate) fn queue_mail(
        &mut self,
        account_id: i64,
        mut payload: OutboxPayload,
        also: impl FnOnce(&Connection) -> Result<(), DbError>,
        cx: &mut Context<Self>,
    ) -> Result<(), AppError> {
        let from_addr = self
            .accounts
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| account.email.clone())
            .ok_or(AppError::Unavailable)?;
        let services = self.services.clone();
        let queued = services.db().write(|tx| {
            thread_headers(tx, &mut payload)?;
            let setting =
                repos::get_setting(tx, "compose.undoSeconds").map_err(DbError::into_rusqlite)?;
            let undo = undo_window(setting.as_deref());
            let queued = services
                .outbox
                .enqueue(tx, account_id, &payload, undo)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let mut answered = None;
            if let Some(draft) = &payload.draft {
                let key = draft.thread_key.as_deref();
                repos::delete_draft(tx, key.unwrap_or(NEW_MESSAGE_SLOT))
                    .map_err(DbError::into_rusqlite)?;
                match key {
                    Some(key) => {
                        let ids = tx
                            .prepare("SELECT id FROM messages WHERE thread_key = ?1")?
                            .query_map([key], |row| row.get(0))?
                            .collect::<rusqlite::Result<Vec<i64>>>()?;
                        answered = Some((key.to_owned(), ids));
                    }
                    None => PersistedComposeDraft::clear(tx)?,
                }
            }
            also(tx).map_err(DbError::into_rusqlite)?;
            Ok((queued, answered))
        });
        let Ok(((outbox_id, undo_until_ms), answered)) = queued else {
            return Err(AppError::Unavailable);
        };
        services.outbox.wake();

        self.toast_seq += 1;
        let mail = OutgoingMail {
            outbox_id,
            account_id,
            from_addr,
            to: payload.to.first().cloned(),
            subject: payload.subject,
            queued_at_ms: chrono::Local::now().timestamp_millis(),
            undo_until_ms,
            outcome: None,
            toast_id: self.toast_seq,
            answered,
        };
        self.show_countdown(&mail, cx);
        self.outgoing.insert(0, mail);
        self.show_echoes(cx);
        Ok(())
    }

    fn show_countdown(&mut self, mail: &OutgoingMail, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let text = fmt(
            lang,
            StringKey::ToastSendingIn,
            &[("addr", &mail.from_addr), ("n", "{n}")],
        );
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

    /// The threads that are hidden because their reply is on its way.
    pub(crate) fn is_answered(&self, thread_key: &str) -> bool {
        self.outgoing.iter().any(|mail| {
            mail.outcome.is_none()
                && mail
                    .answered
                    .as_ref()
                    .is_some_and(|(key, _)| key == thread_key)
        })
    }

    /// The undo key: takes back the last mail that still waits. Returns
    /// whether there was one.
    pub(crate) fn undo_last_send(&mut self, cx: &mut Context<Self>) -> bool {
        let now = chrono::Local::now().timestamp_millis();
        let waiting = self
            .outgoing
            .iter()
            .find(|mail| mail.outcome.is_none() && now < mail.undo_until_ms)
            .map(|mail| mail.outbox_id);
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
            let canceled = services
                .outbox
                .cancel(tx, outbox_id)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            if let Some((account_id, payload)) = &canceled {
                put_draft_back(tx, *account_id, payload, now).map_err(DbError::into_rusqlite)?;
            }
            Ok(canceled)
        });
        match canceled {
            Ok(Some((account_id, payload))) => {
                services.outbox.wake();
                self.forget_outgoing(outbox_id, cx);
                self.open_unsent(account_id, &payload, cx);
            }
            // The worker already has it.
            Ok(None) => self.toast_key(StringKey::ToastNothingUndo, cx),
            Err(_) => self.read_failed(cx),
        }
    }

    /// Ends the time to take a mail back.
    pub(crate) fn send_now(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let sent = self
            .services
            .db()
            .write_err(|tx| repos::send_now(tx, outbox_id, now));
        if sent.is_err() {
            self.read_failed(cx);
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

    /// Opens a mail that did not go out where it was written.
    fn open_unsent(&mut self, account_id: i64, payload: &OutboxPayload, cx: &mut Context<Self>) {
        let draft = unsent_draft(account_id, payload);
        let thread = payload.draft.as_ref().and_then(|d| d.thread_key.as_deref());
        let Some(thread) = thread else {
            self.open_compose(&draft, cx);
            return;
        };
        self.unsent_reply = Some((thread.to_owned(), draft));
        self.inbox_list
            .update(cx, |list, _| list.mbox = Mbox::Inbox);
        self.jump_to_thread(thread, cx);
        self.load_mailbox(cx);
    }

    /// Opens the draft of a mail that failed.
    pub(crate) fn open_failed(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let row = self
            .services
            .db()
            .read_err(|conn| repos::get_outbox(conn, outbox_id));
        let unsent = row.ok().flatten().and_then(|row| {
            let payload = serde_json::from_str(&row.payload_json).ok()?;
            Some((row.account_id, payload))
        });
        match unsent {
            Some((account_id, payload)) => self.open_unsent(account_id, &payload, cx),
            None => self.read_failed(cx),
        }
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
        let mut answered = None;
        let mut sent_as = None;
        if let Some(mail) = self.outgoing.iter_mut().find(|m| m.outbox_id == outbox_id) {
            mail.outcome = Some(outcome);
            answered = mail.answered.take();
            sent_as = Some(mail.from_addr.clone());
            let id = mail.toast_id;
            self.toasts.dismiss(id, now);
            cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(echo_lifetime(outcome)).await;
                let _ = shell.update(cx, |shell, cx| shell.forget_outgoing(outbox_id, cx));
            })
            .detach();
        }
        let problem = match (outcome, invitation) {
            (MailOutcome::Sent, _) => None,
            (MailOutcome::Unknown, true) => Some(StringKey::ToastInviteUnknown),
            (MailOutcome::Unknown, false) => Some(StringKey::ToastSendUnknown),
            (MailOutcome::Failed, true) => Some(StringKey::ToastInviteFailed),
            (MailOutcome::Failed, false) => Some(StringKey::ToastSendFailed),
        };
        if let Some(key) = problem {
            self.toast_seq += 1;
            let mut toast = Toast::info(self.toast_seq, t(lang, key), now);
            toast.kind = ToastKind::Error;
            toast.dismiss = true;
            if key == StringKey::ToastSendFailed {
                toast.action = Some(ToastAction {
                    label: t(lang, StringKey::ToastOpenDraft).to_owned(),
                    kbd: None,
                    command: ToastCommand::OpenFailed(outbox_id),
                });
            }
            self.toasts.push(toast, now);
        } else if let Some(addr) = sent_as {
            let text = fmt(lang, StringKey::ToastSentAs, &[("addr", &addr)]);
            self.push_info_toast(text, now, cx);
        }
        if let Some((_, ids)) = answered.filter(|_| outcome == MailOutcome::Sent) {
            self.act_on_messages(&ids, repos::MailAction::Archive, cx);
        } else {
            self.load_mailbox(cx);
        }
        self.show_echoes(cx);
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

    fn forget_outgoing(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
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
        let list = self.inbox_list.read(cx);
        let echoes: Vec<SentEcho> = if list.mbox == Mbox::Sent {
            self.outgoing
                .iter()
                .filter(|mail| !list.rows.iter().any(|row| is_copy_of(mail, row)))
                .map(|mail| self.echo(mail))
                .collect()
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
            outbox_id: mail.outbox_id.unsigned_abs(),
            account_label: account.map(|a| a.account_name.clone()).unwrap_or_default(),
            account_color: crate::calendar_ui::calendar_color(
                account.and_then(|a| a.color.as_deref()),
                mail.account_id.unsigned_abs() as usize,
            ),
            to_name: mail.to.clone().unwrap_or_else(|| "—".to_owned()),
            subject: mail.subject.clone(),
            state: match mail.outcome {
                Some(MailOutcome::Failed) => EchoState::Failed,
                Some(MailOutcome::Unknown) => EchoState::Unknown,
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
            ToastCommand::OpenLink => self.open_suspicious_link(cx),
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
