//! Ferripost as the mail app of the Mac: a click on a mail address, on a
//! website, in another app or in a mail, opens a draft here.
//!
//! Whoever wrote the link chose what the draft says. So it only ever opens in
//! the compose view, where the user sees every recipient and has to send it.

use ferripost_core::MailLink;
use ferripost_core::i18n::StringKey;
use gpui::{App, Application, Context, Global};
use tokio::sync::mpsc;

use super::main_window;
use crate::composer::{Composer as _, ComposerPhase, RestoredDraft};
use crate::settings_ui::SettingsView;
use crate::shell::{Shell, ShellView};

/// What macOS wants the app to open.
pub struct Clicks(mpsc::UnboundedReceiver<Vec<String>>);

/// Clicked links that no draft is open for yet, because the app is locked or
/// has no account.
#[derive(Default)]
struct Waiting(Vec<String>);

impl Global for Waiting {}

/// Listens from the very start: macOS hands over the link that started the
/// app before the app is ready.
pub fn listen(app: &Application) -> Clicks {
    let (clicked, clicks) = mpsc::unbounded_channel();
    app.on_open_urls(move |links| {
        let _ = clicked.send(links);
    });
    Clicks(clicks)
}

/// Opens a draft for every click from now on. The main window must exist.
pub fn start(Clicks(mut clicks): Clicks, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(links) = clicks.recv().await {
            if cx.update(|cx| open(links, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// Brings the app to the front with a draft for each link. Behind the lock
/// they wait for the user.
pub fn open(links: Vec<String>, cx: &mut App) {
    cx.default_global::<Waiting>().0.extend(links);
    main_window::show(cx);
    if let Some(shell) = main_window::shell(cx) {
        shell.update(cx, |shell, cx| shell.open_waiting_mail_links(cx));
    }
}

impl Shell {
    pub(crate) fn open_waiting_mail_links(&mut self, cx: &mut Context<Self>) {
        if self.shows_onboarding() {
            return;
        }
        for link in std::mem::take(&mut cx.default_global::<Waiting>().0) {
            self.start_mail(&link, None, cx);
        }
    }

    /// The same for a link in the open mail. The account that got that mail
    /// writes.
    pub(crate) fn start_mail_from_open_mail(&mut self, link: &str, cx: &mut Context<Self>) {
        let account = self.reading.shown_thread().and_then(|thread| {
            let account = self.services.db().read(|conn| {
                Ok(conn.query_row(
                    "SELECT account_id FROM messages WHERE thread_key = ?1
                     ORDER BY date DESC LIMIT 1",
                    [thread],
                    |row| row.get(0),
                )?)
            });
            account.ok()
        });
        self.start_mail(link, account, cx);
    }

    fn start_mail(&mut self, link: &str, account_id: Option<i64>, cx: &mut Context<Self>) {
        let Some(link) = MailLink::parse(link) else {
            self.toast_key(StringKey::MailLinkUnreadable, cx);
            return;
        };
        // A menu over the window belongs to what was there before.
        self.show_overlay(None, cx);
        let unusable = link.has_unusable_recipient;
        let draft = RestoredDraft {
            account_id,
            to: link.to,
            cc: link.cc,
            bcc: link.bcc,
            subject: link.subject,
            text_body: link.text,
            ..Default::default()
        };
        if self.is_being_written(&draft, cx) {
            self.set_view(ShellView::Compose, cx);
        } else {
            self.open_compose(&draft, cx);
        }
        if unusable {
            self.toast_key(StringKey::MailLinkRecipientLeftOut, cx);
        }
    }

    /// Whether the compose view holds just this mail, as after a double click
    /// on a link.
    fn is_being_written(&self, draft: &RestoredDraft, cx: &App) -> bool {
        let sheet = self.compose_sheet.read(cx);
        if matches!(sheet.phase(), ComposerPhase::Idle | ComposerPhase::Sending) {
            return false;
        }
        let open = sheet.snapshot(cx);
        open.attachments.is_empty()
            && (&open.to, &open.cc, &open.bcc) == (&draft.to, &draft.cc, &draft.bcc)
            && open.subject == draft.subject
            && open.text_body.trim_end() == draft.text_body.trim_end()
    }

    /// Asks macOS to make Ferripost the default mail app. macOS asks the user.
    pub(super) fn become_default_mail_app(&mut self, cx: &mut Context<Self>) {
        let (answered, mut answer) = mpsc::unbounded_channel();
        let asked = ferripost_macos::default_mail_app::ask_to_become(move |agreed| {
            let _ = answered.send(agreed);
        });
        if asked.is_err() {
            self.toast_key(StringKey::DefaultMailAppUnchanged, cx);
            return;
        }
        cx.spawn(async move |shell, cx| {
            let agreed = answer.recv().await.unwrap_or(false);
            let _ = shell.update(cx, |shell, cx| {
                let is_default =
                    agreed || ferripost_macos::default_mail_app::is_this() == Some(true);
                if !is_default {
                    shell.toast_key(StringKey::DefaultMailAppUnchanged, cx);
                }
                shell
                    .settings
                    .update(cx, |settings: &mut SettingsView, cx| {
                        settings.state.is_default_mail_app = Some(is_default);
                        cx.notify();
                    });
            });
        })
        .detach();
    }
}
