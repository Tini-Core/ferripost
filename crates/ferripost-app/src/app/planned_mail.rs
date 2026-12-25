//! Mails that go out at a time the user chose. Until then they lie in the
//! outbox and at the top of the Sent list, where the time can be changed and
//! the mail taken back.
//!
//! Unlike a mail in its countdown, a planned reply does not hide the thread
//! it answers: something new may arrive there before it goes out.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_db::{DbError, repos};
use ferripost_mail::outbox::{OutboxPayload, undo_window};
use gpui::{Context, Entity};
use rusqlite::Connection;

use super::draft_store;
use super::sending::{SHORTEST_RESUME_WINDOW, SendDesk, answered_thread};
use crate::calendar_ui::day_and_time;
use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::composer::Composer;
use crate::lists::PlannedAction;
use crate::shell::Shell;

/// How long the note about a planned mail offers to undo it.
const PLANNED_TOAST_MS: i64 = 10_000;

/// The answered thread of a mail that waited, unless something new arrived in
/// the thread since the mail was written.
pub(super) fn thread_answered_since(
    conn: &Connection,
    row: &repos::OutboxRecord,
    payload: &OutboxPayload,
) -> rusqlite::Result<Option<(String, Vec<i64>)>> {
    let Some(answered) = answered_thread(conn, payload)? else {
        return Ok(None);
    };
    let news: bool = conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id
           WHERE m.thread_key = ?1 AND coalesce(m.internal_date, m.date) > ?2
             AND coalesce(f.special_use, '') NOT IN ('\\Sent', '\\Drafts'))",
        rusqlite::params![answered.0, row.created_at],
        |found| found.get(0),
    )?;
    Ok((!news).then_some(answered))
}

/// Makes drafts of the mails of an account that wait to go out, before the
/// account and its outbox are deleted.
pub(super) fn keep_waiting_as_drafts(
    tx: &Connection,
    account_id: i64,
    now_ms: i64,
) -> Result<Vec<i64>, DbError> {
    let mut kept = Vec::new();
    for row in repos::waiting_outbox(tx, account_id)? {
        if repos::cancel_outbox_atomic(tx, row.id)?.is_some() {
            let payload = OutboxPayload::read(&row.payload_json).unwrap_or_else(|rescued| *rescued);
            draft_store::put_back(tx, &row, &payload, now_ms)?;
            kept.push(row.id);
        }
    }
    Ok(kept)
}

impl Shell {
    /// Asks when the mail in a composer goes out. The composer checked it.
    pub(super) fn ask_send_time<C: Composer>(&mut self, composer: Entity<C>, cx: &mut Context<Self>)
    where
        SendDesk: From<Entity<C>>,
    {
        let subject = composer.read(cx).subject().to_owned();
        self.ask_time(
            StringKey::SendLaterTitle,
            Some(StringKey::SendLaterNote),
            subject,
            cx,
            move |shell, at, cx| {
                // Only the mail the user looks at was meant.
                if SendDesk::from(composer.clone()).is_shown(shell, cx) {
                    composer.update(cx, |composer, cx| composer.send_at(at, cx));
                }
            },
        );
    }

    /// Says when the mail goes out.
    pub(super) fn show_planned(
        &mut self,
        toast_id: u64,
        outbox_id: i64,
        at: i64,
        cx: &mut Context<Self>,
    ) {
        let now = chrono::Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let when = day_and_time(lang, at);
        let text = fmt(lang, StringKey::ToastPlanned, &[("time", &when)]);
        let mut toast = Toast::info(toast_id, text, now);
        toast.kind = ToastKind::Action;
        toast.expires_at_ms = Some(now + PLANNED_TOAST_MS);
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::ToastUndo).to_owned(),
            kbd: Some("Z".to_owned()),
            command: ToastCommand::UndoSend(outbox_id),
        });
        self.toasts.push(toast, now);
        cx.notify();
    }

    /// The thread to archive now that a planned reply is out.
    pub(super) fn thread_answered_by(
        &mut self,
        outbox_id: i64,
        cx: &mut Context<Self>,
    ) -> Option<(String, Vec<i64>)> {
        let answered = self.services.db().read_err(|conn| {
            let Some(row) = repos::get_outbox(conn, outbox_id)? else {
                return Ok(None);
            };
            let Ok(payload) = OutboxPayload::read(&row.payload_json) else {
                return Ok(None);
            };
            Ok::<_, DbError>(thread_answered_since(conn, &row, &payload)?)
        });
        answered.unwrap_or_else(|_| {
            self.read_failed(cx);
            None
        })
    }

    pub(crate) fn act_on_planned(
        &mut self,
        outbox_id: i64,
        action: PlannedAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            PlannedAction::Edit => self.undo_send(outbox_id, cx),
            PlannedAction::SendNow => self.end_planned_wait(outbox_id, cx),
            PlannedAction::ChangeTime => {
                let mail = self.outgoing.iter().find(|m| m.outbox_id == outbox_id);
                let subject = mail.map(|mail| mail.subject.clone()).unwrap_or_default();
                self.ask_time(
                    StringKey::SendLaterTitle,
                    Some(StringKey::SendLaterNote),
                    subject,
                    cx,
                    move |shell, at, cx| shell.change_send_time(outbox_id, at, cx),
                );
            }
        }
    }

    fn change_send_time(&mut self, outbox_id: i64, at: i64, cx: &mut Context<Self>) {
        let db = self.services.db();
        match db.write_err(|tx| repos::reschedule_outbox(tx, outbox_id, at, true)) {
            Ok(true) => {}
            // It went out while the menu was open.
            Ok(false) => return self.toast_key(StringKey::ToastTooLate, cx),
            Err(_) => return self.save_failed(cx),
        }
        self.services.outbox.wake();
        let mail = self.outgoing.iter_mut().find(|m| m.outbox_id == outbox_id);
        if let Some(mail) = mail {
            mail.planned = true;
            mail.undo_until_ms = at;
            let toast_id = mail.toast_id;
            self.show_planned(toast_id, outbox_id, at, cx);
        }
        self.show_echoes(cx);
    }

    /// "Send now" for a planned mail: it gets the usual countdown, so that a
    /// wrong click can be undone.
    fn end_planned_wait(&mut self, outbox_id: i64, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let started = self.services.db().write_err(|tx| {
            let setting = repos::get_setting(tx, "compose.undoSeconds")?;
            let undo = undo_window(setting.as_deref()).max(SHORTEST_RESUME_WINDOW);
            let until = now + i64::try_from(undo.as_millis()).unwrap_or(i64::MAX - now);
            if !repos::reschedule_outbox(tx, outbox_id, until, false)? {
                return Ok(None);
            }
            let row =
                repos::get_outbox(tx, outbox_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            let payload = OutboxPayload::read(&row.payload_json).unwrap_or_else(|rescued| *rescued);
            let answered = thread_answered_since(tx, &row, &payload)?;
            Ok::<_, DbError>(Some((row, payload, answered)))
        });
        match started {
            Ok(Some((row, payload, answered))) => {
                self.services.outbox.wake();
                self.forget_outgoing(outbox_id, cx);
                let mail = self.outgoing_mail(&row, &payload, row.send_at, answered);
                self.count_down(mail, StringKey::ToastSendingIn, cx);
                self.load_mailbox(cx);
            }
            Ok(None) => self.toast_key(StringKey::ToastTooLate, cx),
            Err(_) => self.save_failed(cx),
        }
    }
}

#[cfg(test)]
#[path = "planned_mail_tests.rs"]
mod tests;
