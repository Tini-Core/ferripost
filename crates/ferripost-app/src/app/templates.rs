//! Text templates: the menu that inserts one into the mail in front, the names
//! of people for it, and storing what the settings change.

use std::rc::Rc;
use std::sync::Arc;

use ferripost_core::i18n::StringKey;
use ferripost_db::repos::{self, MailTemplate};
use gpui::{Context, Window};

use super::ask_time::BorrowedFocus;
use super::ferris_writes::Desk;
use super::services::LiveAppServices;
use crate::composer::templates::{NameLookup, Templates as _};
use crate::keyboard::Overlay;
use crate::overlays::template_menu::{RECENT, TemplateMenuEvent};
use crate::settings_ui::TemplateAction;
use crate::shell::{Shell, ShellView};

/// The mail that waits for a template while the menu is open.
pub(crate) struct TemplateQuestion {
    desk: Desk,
    focus: BorrowedFocus,
}

/// Finds names in the address books and mails.
pub(crate) fn name_lookup(services: &Arc<LiveAppServices>) -> NameLookup {
    let services = services.clone();
    Rc::new(move |address| {
        let found = services
            .db()
            .read(|conn| repos::name_of_person(conn, address));
        // The name stays a gap that the user fills in.
        found.unwrap_or_else(|error| {
            services.report("finding a name", &error);
            None
        })
    })
}

impl Shell {
    pub(crate) fn connect_template_menu(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.template_menu.clone(),
            |shell, _, event: &TemplateMenuEvent, cx| {
                shell.show_overlay(None, cx);
                let Some(desk) = shell.template_question.as_ref().map(|q| q.desk) else {
                    return;
                };
                match event {
                    TemplateMenuEvent::Insert(template) => {
                        shell.insert_template(desk, template, cx);
                    }
                    TemplateMenuEvent::FromMail => shell.keep_as_template(desk, cx),
                    TemplateMenuEvent::Manage => {
                        shell.set_view(ShellView::Settings, cx);
                        shell.settings.update(cx, |v, cx| v.show_templates(cx));
                    }
                    TemplateMenuEvent::Create => {
                        shell.open_template(MailTemplate::default(), cx);
                    }
                    TemplateMenuEvent::Close => {}
                }
            },
        )
        .detach();
    }

    /// ⌘⇧T: asks which template goes into the mail in front. In the inbox that
    /// is the reply to the open conversation.
    pub(crate) fn pick_template(&mut self, cx: &mut Context<Self>) {
        if self.overlay_active(cx) {
            return;
        }
        let desk = match self.view(cx) {
            ShellView::Compose | ShellView::Inbox => self.desk_in_front(cx),
            _ => None,
        };
        let Some(desk) = desk else {
            self.toast_key(StringKey::TemplateNothingToWrite, cx);
            return;
        };
        let ready = match desk {
            Desk::NewMail => {
                let sheet = self.compose_sheet.read(cx);
                sheet
                    .takes_template(cx)
                    .then(|| !sheet.as_template(cx).is_blank())
            }
            _ => self.email_sheet.read(cx).reply_card().and_then(|card| {
                let card = card.read(cx);
                card.takes_template(cx)
                    .then(|| !card.as_template(cx).is_blank())
            }),
        };
        // The text is not the user's to change right now.
        let Some(has_text) = ready else {
            return;
        };
        let found = self.services.db().read_err(|conn| {
            let recent = repos::recent_templates(conn, RECENT)?;
            Ok::<_, ferripost_db::DbError>((repos::list_templates(conn)?, recent))
        });
        let Ok((templates, recent)) = found else {
            self.read_failed(cx);
            return;
        };
        self.template_menu
            .update(cx, |menu, cx| menu.open(templates, recent, has_text, cx));
        self.template_question = Some(TemplateQuestion {
            desk,
            focus: BorrowedFocus::default(),
        });
        self.show_overlay(Some(Overlay::TemplateMenu), cx);
        cx.notify();
    }

    fn insert_template(&mut self, desk: Desk, template: &MailTemplate, cx: &mut Context<Self>) {
        match desk {
            Desk::NewMail => self
                .compose_sheet
                .update(cx, |sheet, cx| sheet.insert_template(template, cx)),
            _ => {
                let Some(card) = self.email_sheet.read(cx).reply_card() else {
                    return;
                };
                card.update(cx, |card, cx| card.insert_template(template, cx));
            }
        }
        let (id, now) = (template.id, ferripost_core::now_ms());
        // Only the order of the menu depends on it.
        if let Err(error) = self
            .services
            .db()
            .write(|tx| repos::mark_template_used(tx, id, now))
        {
            self.services.report("noting a used template", &error);
        }
    }

    /// Stores the text of the mail and opens it in the settings, where it gets
    /// a name and placeholders.
    fn keep_as_template(&mut self, desk: Desk, cx: &mut Context<Self>) {
        let template = match desk {
            Desk::NewMail => self.compose_sheet.read(cx).as_template(cx),
            _ => match self.email_sheet.read(cx).reply_card() {
                Some(card) => card.read(cx).as_template(cx),
                None => return,
            },
        };
        if let Some(id) = self.store_template(&template, cx) {
            self.open_template(MailTemplate { id, ..template }, cx);
        }
    }

    fn open_template(&mut self, template: MailTemplate, cx: &mut Context<Self>) {
        self.set_view(ShellView::Settings, cx);
        self.settings.update(cx, |view, cx| {
            view.show_templates(cx);
            view.open_template(template, cx);
        });
    }

    pub(crate) fn handle_template_action(
        &mut self,
        action: TemplateAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            TemplateAction::Save(template) => {
                let id = self.store_template(&template, cx);
                self.settings.update(cx, |view, cx| {
                    view.template_saved(&template, id, cx);
                });
            }
            TemplateAction::Delete(id) => {
                self.save_switch(cx, |tx| repos::delete_template(tx, id));
                self.load_templates(cx);
            }
        }
    }

    /// Stores what the settings still hold back while the user types.
    pub(crate) fn save_open_template(&mut self, cx: &mut Context<Self>) {
        let open = self
            .settings
            .update(cx, |view, cx| view.unsaved_template(cx));
        if let Some(template) = open {
            self.store_template(&template, cx);
        }
    }

    fn store_template(&mut self, template: &MailTemplate, cx: &mut Context<Self>) -> Option<i64> {
        let mut id = None;
        self.save_setting(cx, |tx| {
            id = Some(repos::save_template(
                tx,
                template,
                ferripost_core::now_ms(),
            )?);
            Ok(())
        });
        if id.is_some() {
            self.load_templates(cx);
        }
        id
    }

    /// Shows the stored templates in the settings.
    pub(crate) fn load_templates(&mut self, cx: &mut Context<Self>) {
        let Ok(list) = self.services.db().read_err(repos::list_templates) else {
            self.read_failed(cx);
            return;
        };
        self.settings.update(cx, |view, cx| {
            view.templates.show(list);
            cx.notify();
        });
    }

    /// Gives the keyboard to the menu, and back once it is closed.
    pub(crate) fn follow_template_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).overlay != Some(Overlay::TemplateMenu) {
            if let Some(question) = self.template_question.take() {
                question.focus.give_back(window, cx);
            }
        } else if let Some(question) = &mut self.template_question {
            let menu = self.template_menu.read(cx).focus_handle();
            question.focus.take(&menu, window, cx);
        }
    }
}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
