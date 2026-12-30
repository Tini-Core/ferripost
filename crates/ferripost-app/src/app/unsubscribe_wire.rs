//! Leaving a newsletter from the open mail. The dialog asks first. Then one
//! request goes to the sender, or a mail through the outbox, where it can
//! still be taken back, or the website opens.

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_db::DbError;
use ferripost_db::repos::{self, MailAction};
use ferripost_mail::outbox::{OutboxPayload, Unsubscribes};
use ferripost_mail::unsubscribe::{
    UnsubscribeMail, UnsubscribeRoute, unsubscribe_routes, unsubscribe_with_one_click,
};
use ferripost_security::ThreatLevel;
use gpui::Context;
use rusqlite::Connection;
use url::Url;

use crate::chrome::{Toast, ToastCommand};
use crate::keyboard::Overlay;
use crate::overlays::unsubscribe_dialog::{
    UnsubscribeEvent, UnsubscribePhase, UnsubscribeQuestion, host_of,
};
use crate::reader::NewsletterState;
use crate::shell::Shell;

/// What the header of a mail offers. `None` when it is not a newsletter or
/// names no usable way out.
pub(crate) fn newsletter_state(
    conn: &Connection,
    message_id: i64,
) -> Result<Option<NewsletterState>, DbError> {
    let newsletter = repos::get_newsletter(conn, message_id)?;
    Ok(newsletter
        .filter(|found| !unsubscribe_routes(&found.unsubscribe, found.one_click).is_empty())
        .map(|found| match found.unsubscribed_at {
            Some(at) => NewsletterState::Left(at),
            None => NewsletterState::Subscribed,
        }))
}

/// Everything the dialog shows about the newsletter of a mail. "Local only"
/// allows no request to a website, so a mail or the browser takes its place.
fn question(
    conn: &Connection,
    message_id: i64,
    local_only: bool,
) -> Result<Option<UnsubscribeQuestion>, DbError> {
    let Some(newsletter) = repos::get_newsletter(conn, message_id)? else {
        return Ok(None);
    };
    let routes = unsubscribe_routes(&newsletter.unsubscribe, newsletter.one_click);
    let page = routes.iter().find_map(|route| match route {
        UnsubscribeRoute::Page(url) => Some(url.clone()),
        _ => None,
    });
    let allowed =
        |route: &UnsubscribeRoute| !(local_only && matches!(route, UnsubscribeRoute::OneClick(_)));
    let Some(route) = routes.into_iter().find(allowed) else {
        return Ok(None);
    };
    // The list knows the address that its issues go to.
    let account_addr = conn.query_row(
        "SELECT o.email FROM own_addresses o
         JOIN accounts a ON a.id = o.account_id JOIN messages m ON m.id = ?2
         WHERE o.account_id = ?1
         ORDER BY EXISTS (
             SELECT 1 FROM json_each(CASE WHEN json_valid(m.to_json) THEN m.to_json ELSE '[]' END)
             WHERE lower(json_extract(value, '$.address')) = o.email
           ) DESC, o.email = lower(a.email) DESC, o.email
         LIMIT 1",
        [newsletter.account_id, message_id],
        |row| row.get(0),
    )?;
    let threat = ferripost_security::threat_assessment(conn, message_id)?;
    let suspicious = threat.is_some_and(|threat| {
        threat.phishing.level != ThreatLevel::Clear || threat.spam.level != ThreatLevel::Clear
    });
    let name = newsletter.from_name.unwrap_or_default().trim().to_owned();
    Ok(Some(UnsubscribeQuestion {
        account_id: newsletter.account_id,
        account_addr,
        sender_name: if name.is_empty() {
            newsletter.from_addr.clone()
        } else {
            name
        },
        issues: repos::newsletter_threads(conn, newsletter.account_id, &newsletter.from_addr)?,
        sender_addr: newsletter.from_addr,
        route,
        page,
        suspicious,
        unsubscribed_at: newsletter.unsubscribed_at,
    }))
}

impl Shell {
    pub(crate) fn connect_unsubscribe(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.unsubscribe, |shell, dialog, event, cx| {
            let dialog = dialog.read(cx);
            let Some(question) = dialog.question().cloned() else {
                return;
            };
            let issues = dialog.issues_to_archive();
            match (event, question.route.clone()) {
                (UnsubscribeEvent::OpenPage, _) => {
                    if let Some(page) = &question.page {
                        shell.unsubscribe_on_page(page, &issues, cx);
                    }
                }
                (UnsubscribeEvent::Confirm, UnsubscribeRoute::Page(page)) => {
                    shell.unsubscribe_on_page(&page, &issues, cx);
                }
                (UnsubscribeEvent::Confirm, UnsubscribeRoute::Mail(mail)) => {
                    shell.unsubscribe_by_mail(&question, mail, issues, cx);
                }
                (UnsubscribeEvent::Confirm, UnsubscribeRoute::OneClick(url)) => {
                    shell.unsubscribe_by_request(question, url, issues, cx);
                }
            }
        })
        .detach();
    }

    /// Asks whether to leave the newsletter that a mail belongs to.
    pub(crate) fn ask_to_unsubscribe(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let local_only = self.services.ai_registry().local_only();
        let question = self
            .services
            .db()
            .read_err(|conn| question(conn, message_id, local_only));
        match question {
            Ok(Some(mut question)) => {
                // The open mail comes back first when the user undoes it.
                let open = self.inbox_list.read(cx).selected_key.clone();
                question
                    .issues
                    .sort_by_key(|key| Some(key) != open.as_ref());
                self.unsubscribe
                    .update(cx, |dialog, cx| dialog.ask(question, cx));
                self.show_overlay(Some(Overlay::Unsubscribe), cx);
            }
            // It moved to the junk folder in the meantime.
            Ok(None) => {}
            Err(_) => self.read_failed(cx),
        }
    }

    fn unsubscribe_on_page(&mut self, page: &Url, issues: &[String], cx: &mut Context<Self>) {
        self.show_overlay(None, cx);
        cx.open_url(page.as_str());
        self.stage_removal(issues, MailAction::Archive, cx);
    }

    /// The mail goes through the outbox like any other: it can be taken back,
    /// and the old issues are archived once it is out.
    fn unsubscribe_by_mail(
        &mut self,
        question: &UnsubscribeQuestion,
        mail: UnsubscribeMail,
        issues: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.show_overlay(None, cx);
        let payload = OutboxPayload {
            encrypt: Some(false),
            from: Some(question.account_addr.clone()),
            to: vec![mail.to],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: mail.subject,
            text_body: mail.text,
            html_body: None,
            reply_to_message_id: None,
            in_reply_to: None,
            references: Vec::new(),
            attachments: Vec::new(),
            draft: None,
            calendar: None,
            unsubscribes: Some(Unsubscribes {
                sender: question.sender_addr.clone(),
                archive: issues.clone(),
            }),
        };
        let queued = self.queue_mail(question.account_id, payload, None, |_| Ok(()), cx);
        if queued.is_err() {
            self.save_failed(cx);
            return;
        }
        self.select_neighbor_of(&issues, cx);
        self.inbox_list.update(cx, |list, cx| list.clear_group(cx));
        self.load_mailbox(cx);
    }

    fn unsubscribe_by_request(
        &mut self,
        question: UnsubscribeQuestion,
        url: Url,
        issues: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = self.services.tokio() else {
            self.unsubscribe_answered(&question, &url, &issues, false, cx);
            return;
        };
        self.unsubscribe.update(cx, |dialog, cx| {
            dialog.set_phase(UnsubscribePhase::Working, cx);
        });
        let address = url.clone();
        let request = runtime.spawn(async move { unsubscribe_with_one_click(&address).await });
        cx.spawn(async move |shell, cx| {
            let accepted = matches!(request.await, Ok(Ok(())));
            let _ = shell.update(cx, |shell, cx| {
                shell.unsubscribe_answered(&question, &url, &issues, accepted, cx);
            });
        })
        .detach();
    }

    /// The sender answered the request, or did not. The user may have closed
    /// the dialog in the meantime or opened it for another newsletter.
    pub(crate) fn unsubscribe_answered(
        &mut self,
        question: &UnsubscribeQuestion,
        url: &Url,
        issues: &[String],
        accepted: bool,
        cx: &mut Context<Self>,
    ) {
        let lang = self.state.read(cx).language;
        let now = chrono::Local::now().timestamp_millis();
        let shown = self.state.read(cx).overlay == Some(Overlay::Unsubscribe)
            && self.unsubscribe.read(cx).question() == Some(question);
        if !accepted {
            self.unsubscribe.update(cx, |dialog, cx| {
                if shown {
                    dialog.set_phase(UnsubscribePhase::Failed, cx);
                }
            });
            if !shown {
                let text = fmt(lang, StringKey::UnsubFailed, &[("host", host_of(url))]);
                self.push_error(text, None, cx);
            }
            return;
        }
        if shown {
            self.show_overlay(None, cx);
        }
        let marked = self.services.db().write_err(|tx| {
            repos::mark_unsubscribed(tx, question.account_id, &question.sender_addr, now)
        });
        if marked.is_err() {
            self.save_failed(cx);
        }
        let text = fmt(
            lang,
            StringKey::ToastUnsubscribed,
            &[("name", &question.sender_name)],
        );
        if issues.is_empty() {
            self.push_info_toast(text, now, cx);
            // The header names the day from now on.
            self.load_mailbox(cx);
            return;
        }
        self.stage_removal(issues, MailAction::Archive, cx);
        // One notice for both, with the undo for the archived mails.
        let undo = |toast: &&mut Toast| {
            let action = toast.action.as_ref();
            action.is_some_and(|action| action.command == ToastCommand::UndoRemoval)
        };
        match self.toasts.current.as_mut().filter(undo) {
            Some(toast) => toast.text = format!("{text} {}", toast.text),
            None => self.push_info_toast(text, now, cx),
        }
    }
}

#[cfg(test)]
#[path = "unsubscribe_tests.rs"]
mod tests;
