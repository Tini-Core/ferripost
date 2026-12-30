//! Settings › Mail › Templates: the list, and the editor of one template. What
//! is typed is stored by itself.

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos::MailTemplate;
use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, SharedString, Subscription, div, prelude::*, px,
    rgb,
};

use super::SettingsView;
use super::events::{SettingsAction, TemplateAction};
use super::page::{Group, block, section};
use super::rows::{NoteTone, block_help, block_label, note_line};
use super::search::SETTINGS_INDEX;
use crate::composer::{ComposerEnv, RichDocument, RichEditorView};
use crate::overlays::template_menu::template_lines;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{ListenerAction as _, Look};

/// The entry of the settings search, and the id of the block.
const ENTRY: &str = "templates";
/// The timer that stores what was typed.
const SAVE: &str = "template";

#[derive(Default)]
pub(crate) struct TemplatePanel {
    pub(crate) list: Vec<MailTemplate>,
    open: Option<OpenTemplate>,
}

struct OpenTemplate {
    /// As it is on screen, except for the text, which the editor has.
    template: MailTemplate,
    stored: MailTemplate,
    editor: Entity<RichEditorView>,
    /// The next click deletes it.
    delete_armed: bool,
    _typed: Subscription,
}

impl TemplatePanel {
    /// Shows the stored templates. While one is open the others stay where
    /// they are, although its name changes with every letter.
    pub(crate) fn show(&mut self, mut list: Vec<MailTemplate>) {
        if self.open.is_some() {
            let place = |template: &MailTemplate| {
                let place = self.list.iter().position(|old| old.id == template.id);
                place.unwrap_or(usize::MAX)
            };
            list.sort_by_key(place);
        }
        self.list = list;
    }
}

impl OpenTemplate {
    fn current(&self, cx: &gpui::App) -> MailTemplate {
        let document = self.editor.read(cx).document();
        MailTemplate {
            body_text: document.to_plain_text().to_owned(),
            body_html: document.to_safe_html(),
            ..self.template.clone()
        }
    }
}

/// The placeholders that Ferripost fills in, in the language of the user.
fn fields(lang: Language) -> [&'static str; 4] {
    match lang {
        Language::En => ["{first name}", "{last name}", "{name}", "{date}"],
        Language::De => ["{Vorname}", "{Nachname}", "{Name}", "{Datum}"],
    }
}

impl SettingsView {
    /// Goes to the templates on the Mail page.
    pub(crate) fn show_templates(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = SETTINGS_INDEX.iter().find(|entry| entry.id == ENTRY) {
            self.open_entry(entry, cx);
        }
    }

    /// Opens a template in the editor, or a new one for id 0.
    pub(crate) fn open_template(&mut self, template: MailTemplate, cx: &mut Context<Self>) {
        self.close_template(cx);
        let env = self.composer_env();
        let editor = cx.new(|cx| {
            let mut editor = RichEditorView::new(env, cx);
            editor.set_min_height(110.);
            editor.toggle_format_bar(cx);
            let text = RichDocument::from_draft(&template.body_text, &template.body_html);
            editor.set_document(text, cx);
            editor
        });
        let typed = cx.observe(&editor, |view, _, cx| view.save_template_soon(cx));
        let mut open = OpenTemplate {
            stored: MailTemplate::default(),
            template,
            editor,
            delete_armed: false,
            _typed: typed,
        };
        // The editor may write the same text as other HTML.
        open.stored = open.current(cx);
        self.templates.open = Some(open);
        cx.notify();
    }

    /// Leaves the editor. Returns whether one was open.
    pub(super) fn close_template(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_template(cx);
        cx.notify();
        let was_open = self.templates.open.take().is_some();
        self.templates
            .list
            .sort_by_cached_key(|template| (template.title().to_lowercase(), template.id));
        was_open
    }

    fn composer_env(&self) -> ComposerEnv {
        ComposerEnv::new(
            self.state.theme,
            self.state.resolved_mode(),
            self.state.language,
        )
    }

    fn save_template_soon(&mut self, cx: &mut Context<Self>) {
        self.save_soon(SAVE, cx, Self::save_template);
    }

    /// What was typed and is not stored yet. It counts as stored from now on.
    pub(crate) fn unsaved_template(&mut self, cx: &mut Context<Self>) -> Option<MailTemplate> {
        self.timers.remove(SAVE);
        let open = self.templates.open.as_mut()?;
        let current = open.current(cx);
        // One that nobody wrote anything into does not have to exist.
        if current == open.stored || (current.id == 0 && current.is_blank()) {
            return None;
        }
        open.stored = current.clone();
        Some(current)
    }

    fn save_template(&mut self, cx: &mut Context<Self>) {
        if let Some(template) = self.unsaved_template(cx) {
            cx.emit(SettingsAction::Template(TemplateAction::Save(template)));
        }
    }

    /// The shell stored a template under `id`, or could not.
    pub(crate) fn template_saved(
        &mut self,
        saved: &MailTemplate,
        id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let open = self.templates.open.as_mut();
        if let Some(open) = open.filter(|open| open.template.id == saved.id) {
            match id {
                Some(id) => {
                    open.template.id = id;
                    open.stored.id = id;
                }
                // The next change tries again with everything.
                None => open.stored = MailTemplate::default(),
            }
        }
        cx.notify();
    }

    fn delete_open_template(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.templates.open else {
            return;
        };
        let id = open.template.id;
        // Nothing of a new and empty one is lost.
        if !open.delete_armed && !(id == 0 && open.current(cx).is_blank()) {
            open.delete_armed = true;
            return;
        }
        self.timers.remove(SAVE);
        self.templates.open = None;
        if id != 0 {
            self.templates.list.retain(|template| template.id != id);
            cx.emit(SettingsAction::Template(TemplateAction::Delete(id)));
        }
    }

    fn change_template(&mut self, change: impl FnOnce(&mut MailTemplate), cx: &mut Context<Self>) {
        if let Some(open) = &mut self.templates.open {
            change(&mut open.template);
            open.delete_armed = false;
            self.save_template_soon(cx);
        }
    }
}

pub(super) fn templates(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Group {
    let s = &view.state;
    section(s, StringKey::TemplatesHead)
        .child(note_line(
            p,
            t(s.language, StringKey::TemplatesNote),
            NoteTone::Plain,
        ))
        .child(block(s, ENTRY, content(view, p, cx)))
}

fn content(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let open = view.templates.open.as_ref();
    let open_id = open.map(|open| open.template.id);
    let mut rows: Vec<AnyElement> = Vec::new();
    for template in &view.templates.list {
        if open_id == Some(template.id) {
            rows.extend(open.map(|open| editor(view, open, p, cx)));
        } else {
            rows.push(row(template, lang, look, cx));
        }
    }
    // A new one, or one that is stored a moment later.
    let listed = |id| view.templates.list.iter().any(|t| Some(t.id) == id);
    rows.extend(
        open.filter(|_| !listed(open_id))
            .map(|open| editor(view, open, p, cx)),
    );
    let is_empty = rows.is_empty();
    div()
        .debug_selector(|| "templates-section".into())
        .w_full()
        .flex()
        .flex_col()
        .children(rows)
        .when(is_empty, |el| {
            el.child(block_help(p, t(lang, StringKey::TemplatesEmpty)).mb(px(4.)))
        })
        .when(open_id != Some(0), |el| {
            el.child(
                div().flex().mt(px(10.)).child(
                    look.small_outline("template-new", t(lang, StringKey::TemplateNew))
                        .fs_sm()
                        .px(px(14.))
                        .py(px(6.))
                        .rounded(look.control())
                        .text_color(rgb(p.text))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.open_template(MailTemplate::default(), cx);
                        })),
                ),
            )
        })
}

fn row(
    template: &MailTemplate,
    lang: Language,
    look: Look,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let p = look.palette;
    let name = format!("template-row-{}", template.id);
    let selector = name.clone();
    let opened = template.clone();
    div()
        .id(SharedString::from(name))
        .debug_selector(move || selector)
        .flex()
        .w_full()
        .px(px(8.))
        .py(px(8.))
        .rounded(look.small())
        .cursor_pointer()
        .text_color(rgb(p.text))
        .hover(|el| el.bg(rgb(p.hover)))
        .on_click(cx.listener(move |view, _, _, cx| view.open_template(opened.clone(), cx)))
        .child(template_lines(template, lang, look))
        .into_any_element()
}

fn editor(
    view: &SettingsView,
    open: &OpenTemplate,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let env = view.composer_env();
    open.editor.update(cx, |editor, _| editor.env = env);
    let gap = || div().flex().flex_col().w_full();
    let field = |id: &'static str,
                 label: StringKey,
                 hint: StringKey,
                 text: &str,
                 set: fn(&mut MailTemplate) -> &mut String,
                 cx: &mut Context<SettingsView>| {
        gap().child(block_label(p, t(lang, label))).child(
            div().debug_selector(move || id.into()).child(
                TextField::bound(
                    &view.field(id, cx),
                    text,
                    p,
                    cx,
                    move |view: &mut SettingsView, text, cx| {
                        view.change_template(|template| text.clone_into(set(template)), cx);
                    },
                )
                .placeholder(t(lang, hint))
                .boxed(),
            ),
        )
    };
    let chips = fields(lang).map(|field| {
        let editor = open.editor.clone();
        look.small_outline(field, field)
            .fs_sm()
            .rounded(look.small())
            .on_click(move |_, _, cx| {
                editor.update(cx, |editor, cx| {
                    editor.insert_text(field, cx);
                    editor.request_focus(cx);
                });
            })
    });
    let delete = if open.delete_armed {
        StringKey::TemplateDeleteSure
    } else {
        StringKey::TemplateDelete
    };
    let delete = look
        .text_button("template-delete", t(lang, delete))
        .fs_sm()
        .when(open.delete_armed, |el| {
            el.text_color(rgb(p.danger))
                .font_weight(FontWeight::SEMIBOLD)
        });
    let (done, deleted) = (
        cx.listener_action(|view: &mut SettingsView, cx| {
            view.close_template(cx);
        }),
        cx.listener_action(SettingsView::delete_open_template),
    );
    gap()
        .debug_selector(|| "template-editor".into())
        .my(px(8.))
        .p(px(16.))
        .gap(px(14.))
        .rounded(look.control())
        .border_1()
        .border_color(rgb(p.border_strong))
        .bg(rgb(p.pane))
        .child(field(
            "template-name",
            StringKey::TemplateName,
            StringKey::TemplateNameHint,
            &open.template.name,
            |template| &mut template.name,
            cx,
        ))
        .child(field(
            "template-subject",
            StringKey::TemplateSubject,
            StringKey::TemplateSubjectHint,
            &open.template.subject,
            |template| &mut template.subject,
            cx,
        ))
        .child(
            gap()
                .child(block_label(p, t(lang, StringKey::TemplateText)))
                .child(
                    div()
                        .debug_selector(|| "template-text".into())
                        .flex()
                        .flex_col()
                        .px(px(12.))
                        .rounded(look.control())
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.content))
                        .child(open.editor.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .mt(px(8.))
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(t(lang, StringKey::TemplateInsertField))
                        .children(chips),
                )
                .child(block_help(p, t(lang, StringKey::TemplateFieldsHelp)).mt(px(8.))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(
                    look.small_primary("template-done", t(lang, StringKey::TemplateDone), true)
                        .on_click(move |_, window, cx| done(window, cx)),
                )
                .child(
                    div()
                        .fs_sm()
                        .text_color(rgb(p.text3))
                        .child(t(lang, StringKey::TemplateAutosave)),
                )
                .child(div().flex_1())
                .child(delete.on_click(move |_, window, cx| deleted(window, cx))),
        )
        .into_any_element()
}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
