//! Mails that wait because their mail server is out of reach. They go out on
//! their own once it is back, and can be taken back until then.
//!
//! Like a planned reply, one that waits does not hide the thread it answers:
//! this can take days, and something new may arrive there.

use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::Context;

use super::planned_mail::PLANNED_TOAST_MS;
use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::shell::Shell;

impl Shell {
    /// The outbox did not reach the server of an account. Told again after
    /// each look, so the note comes only when a mail starts to wait.
    pub(crate) fn mails_wait_for_connection(
        &mut self,
        account_id: i64,
        outbox_ids: &[i64],
        news: bool,
        cx: &mut Context<Self>,
    ) {
        let mut started = Vec::new();
        for mail in &mut self.outgoing {
            if outbox_ids.contains(&mail.outbox_id) && !mail.offline {
                mail.offline = true;
                mail.planned = false;
                started.push((mail.outbox_id, mail.toast_id));
            }
        }
        if started.is_empty() && !news {
            return;
        }
        let now = chrono::Local::now().timestamp_millis();
        for (_, toast_id) in &started {
            self.toasts.dismiss(*toast_id, now);
        }
        let lang = self.state.read(cx).language;
        let account = self.accounts.iter().find(|a| a.id == account_id);
        let server = account.map(|a| a.smtp_host.clone()).unwrap_or_default();
        let text = fmt(lang, StringKey::ToastNoConnection, &[("server", &server)]);
        let (toast_id, action) = match started.as_slice() {
            [(outbox_id, toast_id)] => {
                let undo = ToastAction {
                    label: t(lang, StringKey::ToastUndo).to_owned(),
                    kbd: Some("Z".to_owned()),
                    command: ToastCommand::UndoSend(*outbox_id),
                };
                (*toast_id, Some(undo))
            }
            _ => (self.toasts.next_id(), None),
        };
        let mut toast = Toast::info(toast_id, text, now);
        toast.kind = ToastKind::Action;
        toast.expires_at_ms = Some(now + PLANNED_TOAST_MS);
        toast.action = action;
        self.toasts.push(toast, now);
        if !started.is_empty() {
            // The threads they answer are back in the list.
            self.load_mailbox(cx);
            self.show_echoes(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
#[path = "offline_mail_tests.rs"]
mod tests;
