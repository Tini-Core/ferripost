//! What a click on a link in a mail does: it opens in the browser, a mail
//! address starts a mail, or a notice says first why the link looks suspicious (ref: `openAnchor`).

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{Language, LinkRisk, is_mail_link};
use gpui::Context;

use crate::chrome::toast::{Toast, ToastAction, ToastCommand};
use crate::reader::LinkClickDecision;
use crate::shell::Shell;

impl Shell {
    pub(crate) fn follow_mail_link(&mut self, clicked: &LinkClickDecision, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let (href, text) = match clicked {
            LinkClickDecision::OpenExternal(url) => return self.open_mail_link(url, cx),
            LinkClickDecision::Refuse => return,
            LinkClickDecision::ConfirmSuspicious {
                href,
                display_host,
                target_host,
                risks,
            } => (href, warning(lang, display_host, target_host, risks)),
        };
        self.reading.suspicious_link = Some(href.clone());
        let toast_id = self.toasts.next_id();
        let now = chrono::Local::now().timestamp_millis();
        let mut toast = Toast::info(toast_id, text, now);
        toast.dismiss = true;
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::LinkMismatchOpen).to_owned(),
            kbd: None,
            command: ToastCommand::OpenLink,
        });
        self.toasts.push(toast, now);
        cx.notify();
    }

    pub(crate) fn open_suspicious_link(&mut self, cx: &mut Context<Self>) {
        if let Some(href) = self.reading.suspicious_link.take() {
            self.open_mail_link(&href, cx);
        }
    }

    fn open_mail_link(&mut self, href: &str, cx: &mut Context<Self>) {
        if is_mail_link(href) {
            self.start_mail_from_open_mail(href, cx);
        } else {
            cx.open_url(href);
        }
    }
}

/// Why a link looks suspicious. A text that names another address (`shown`)
/// counts most, then the most deceptive target.
fn warning(lang: Language, shown: &str, actual: &str, risks: &[LinkRisk]) -> String {
    let key = if !shown.is_empty() {
        StringKey::LinkMismatchWarn
    } else if risks.contains(&LinkRisk::Credentials) {
        StringKey::LinkRiskCredentials
    } else if risks.contains(&LinkRisk::Punycode) {
        StringKey::LinkRiskPunycode
    } else if risks.contains(&LinkRisk::UnknownText) {
        StringKey::LinkRiskUnknownText
    } else {
        StringKey::LinkRiskIp
    };
    fmt(
        lang,
        key,
        &[("shown", shown), ("actual", actual), ("host", actual)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
    use crate::reader::evaluate_link_click;
    use gpui::{Modifiers, TestAppContext, point, px};

    #[test]
    fn the_most_deceptive_reason_is_named() {
        let say = |text: &str, href: &str| match evaluate_link_click(text, href, true) {
            LinkClickDecision::ConfirmSuspicious {
                display_host,
                target_host,
                risks,
                ..
            } => warning(Language::En, &display_host, &target_host, &risks),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            say("https://bank.example", "https://evil.example/x"),
            "Link text says bank.example, but it leads to evil.example"
        );
        assert_eq!(
            say("here", "https://bank.example@10.0.0.1/"),
            "This link hides its real destination: it leads to 10.0.0.1"
        );
        assert!(say("here", "https://10.0.0.1/").contains("the bare address 10.0.0.1"));
    }

    #[gpui::test]
    fn a_suspicious_link_opens_only_after_the_warning(cx: &mut TestAppContext) {
        let home = tempfile::TempDir::new().expect("temp dir");
        let (services, _lock, db) = test_services(&home).expect("services");
        seed_mail(&db).expect("mail");
        db.write(|tx| {
            Ok(tx.execute(
                "INSERT INTO message_bodies(message_id, text_plain)
                 SELECT id, 'https://xn--pypal-4ve.com/ok' FROM messages",
                [],
            )?)
        })
        .expect("body");
        let (shell, cx) = test_shell(cx, services);
        cx.run_until_parked();
        shell.update(cx, |shell, cx| shell.open_thread("thread-1".to_owned(), cx));
        cx.run_until_parked();

        let body = cx.debug_bounds("plain-text-body").expect("mail text");
        let link = point(body.left() + px(30.), body.center().y);
        cx.simulate_click(link, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);
        let open = cx.debug_bounds("toast-primary").expect("Open anyway");
        cx.simulate_click(open.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://xn--pypal-4ve.com/ok")
        );
    }
}
