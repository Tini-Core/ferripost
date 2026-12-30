//! Chooses a text template for the mail that is being written: a search field
//! over all of them, those that were used last on top.

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos::MailTemplate;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, ScrollHandle, SharedString, Window, div, px,
    rgb,
};

use crate::icons::{IconKind, icon};
use crate::keyboard::EscapeCascade;
use crate::one_line::one_line;
use crate::overlays::card::{card, footer, group_label, option_row, scrim};
use crate::overlays::searchable;
use crate::text_edit::TextField;
use crate::theme::{Mode, Theme};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// How many of the templates used last stand on top.
pub const RECENT: usize = 3;
/// Below this the top places would only repeat a list that fits on one look.
const ENOUGH_FOR_RECENT: usize = 7;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TemplateMenuEvent {
    Insert(MailTemplate),
    /// Keep what is in the mail as a new template.
    FromMail,
    /// To the settings.
    Manage,
    /// To the settings, with an empty template.
    Create,
    Close,
}

/// A template with the text the search looks at.
struct Choice {
    template: MailTemplate,
    text: String,
}

pub struct TemplateMenu {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    choices: Vec<Choice>,
    recent: Vec<i64>,
    /// The mail has a text that could become a template.
    has_text: bool,
    query: String,
    selected: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl gpui::EventEmitter<TemplateMenuEvent> for TemplateMenu {}

/// The name of a template, also for one without.
pub fn template_title(template: &MailTemplate, lang: Language) -> String {
    match template.title() {
        "" => t(lang, StringKey::TemplateUnnamed).to_owned(),
        title => title.to_owned(),
    }
}

/// The text in one line, without what stands in the title already.
pub fn template_preview(template: &MailTemplate) -> String {
    let words = template.body_text.split_whitespace().take(40);
    let text = words.collect::<Vec<_>>().join(" ");
    if template.name.trim().is_empty() {
        let title = template.title();
        return text.strip_prefix(title).unwrap_or(&text).trim().to_owned();
    }
    text
}

impl TemplateMenu {
    pub fn new(theme: Theme, mode: Mode, lang: Language, cx: &mut Context<Self>) -> Self {
        Self {
            theme,
            mode,
            lang,
            choices: Vec::new(),
            recent: Vec::new(),
            has_text: false,
            query: String::new(),
            selected: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    /// Starts anew for a mail.
    pub fn open(
        &mut self,
        templates: Vec<MailTemplate>,
        recent: Vec<i64>,
        has_text: bool,
        cx: &mut Context<Self>,
    ) {
        self.choices = templates
            .into_iter()
            .map(|template| Choice {
                text: searchable(&format!(
                    "{} {} {}",
                    template.title(),
                    template.subject,
                    template.body_text
                )),
                template,
            })
            .collect();
        self.recent = recent;
        self.has_text = has_text;
        self.search(String::new());
        cx.notify();
    }

    /// The search field.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn search(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    /// The templates that fit the search: first those used last, then the
    /// others. Those whose name starts with the search come first.
    fn matching(&self) -> (Vec<&MailTemplate>, Vec<&MailTemplate>) {
        let query = searchable(&self.query);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<&Choice> = self
            .choices
            .iter()
            .filter(|choice| words.iter().all(|word| choice.text.contains(word)))
            .collect();
        if let Some(first) = words.first() {
            let in_title = |choice: &Choice| searchable(choice.template.title()).contains(first);
            found.sort_by_key(|choice| (!choice.text.starts_with(first), !in_title(choice)));
        }
        if !words.is_empty() || found.len() < ENOUGH_FOR_RECENT {
            return (Vec::new(), found.into_iter().map(|c| &c.template).collect());
        }
        let recent: Vec<&MailTemplate> = self
            .recent
            .iter()
            .take(RECENT)
            .filter_map(|id| found.iter().find(|choice| choice.template.id == *id))
            .map(|choice| &choice.template)
            .collect();
        let others = found.into_iter().map(|choice| &choice.template);
        let others = others.filter(|t| !recent.contains(t)).collect();
        (recent, others)
    }

    /// What else can be done, below the templates. A search is about them only.
    fn ways(&self) -> Vec<(TemplateMenuEvent, StringKey, IconKind)> {
        if !self.query.trim().is_empty() {
            return Vec::new();
        }
        let from_mail = (
            TemplateMenuEvent::FromMail,
            StringKey::TemplateFromMail,
            IconKind::Template,
        );
        let settings = if self.choices.is_empty() {
            let create = TemplateMenuEvent::Create;
            (create, StringKey::TemplateCreate, IconKind::Settings)
        } else {
            let manage = TemplateMenuEvent::Manage;
            (manage, StringKey::TemplateManage, IconKind::Settings)
        };
        let from_mail = self.has_text.then_some(from_mail);
        from_mail.into_iter().chain([settings]).collect()
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (recent, others) = self.matching();
        let templates = recent.len() + others.len();
        let headings = match recent.len() {
            0 => 0,
            recent if self.selected < recent => 1,
            _ => 2,
        };
        let ways = self.ways();
        let count = templates + ways.len();
        match event.keystroke.key.as_str() {
            "up" => self.selected = self.selected.saturating_sub(1),
            "down" => self.selected = (self.selected + 1).min(count.saturating_sub(1)),
            // A held key belongs to whatever opened the menu.
            "enter" if event.is_held => {}
            "enter" => {
                let picked = recent.into_iter().chain(others).nth(self.selected);
                let picked = picked.cloned().map(TemplateMenuEvent::Insert);
                let way = self.selected.checked_sub(templates);
                let way = way.and_then(|way| ways.get(way)).map(|way| way.0.clone());
                if let Some(event) = picked.or(way) {
                    cx.emit(event);
                }
            }
            _ => return,
        }
        // The headings are rows of the list too.
        self.scroll.scroll_to_item(match self.selected {
            0 => 0,
            row => row + headings,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn template_row(
        &self,
        index: usize,
        template: &MailTemplate,
        look: Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("template-choice-{}", template.id);
        let selector = id.clone();
        let picked = template.clone();
        option_row(index == self.selected, look)
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .pl(px(14.))
            .py(px(7.))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(TemplateMenuEvent::Insert(picked.clone()));
            }))
            .child(template_lines(template, self.lang, look))
            .into_any_element()
    }
}

/// Name and beginning of a template, one below the other.
pub fn template_lines(template: &MailTemplate, lang: Language, look: Look) -> Div {
    let preview = template_preview(template);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .min_w_0()
                .font_weight(FontWeight::MEDIUM)
                .child(one_line(template_title(template, lang))),
        )
        .when(!preview.is_empty(), |el| {
            el.child(
                div()
                    .min_w_0()
                    .fs_sm()
                    .text_color(rgb(look.palette.text2))
                    .child(one_line(preview)),
            )
        })
}

impl Render for TemplateMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::new(self.theme, self.theme.palette(self.mode));
        let p = look.palette;
        let say = |text: &'static str, id: &'static str| {
            div()
                .debug_selector(move || id.into())
                .flex_none()
                .px(px(14.))
                .py(px(12.))
                .fs_sm()
                .line_height(gpui::relative(1.45))
                .text_color(rgb(p.text2))
                .child(text)
                .into_any_element()
        };
        let head = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(14.))
            .pt(px(16.))
            .pb(px(11.))
            .gap(px(8.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                group_label(t(self.lang, StringKey::ComposeTemplate), look)
                    .fs_sm()
                    .text_color(rgb(p.accent)),
            )
            .child(
                div().debug_selector(|| "template-search".into()).child(
                    TextField::bound(
                        &self.focus,
                        &self.query,
                        p,
                        cx,
                        |menu: &mut Self, text, _| menu.search(text.to_owned()),
                    )
                    .boxed()
                    .placeholder(t(self.lang, StringKey::TemplateMenuSearch))
                    .placeholder_color(p.text2)
                    .max_chars(200),
                ),
            );
        let heading = |key: StringKey| {
            group_label(t(self.lang, key), look)
                .flex_none()
                .px(px(14.))
                .pt(px(10.))
                .pb(px(4.))
                .into_any_element()
        };
        let (recent, others) = self.matching();
        let mut rows = Vec::new();
        if !recent.is_empty() {
            rows.push(heading(StringKey::MoveRecent));
        }
        for (index, template) in recent.iter().enumerate() {
            rows.push(self.template_row(index, template, look, cx));
        }
        if !recent.is_empty() && !others.is_empty() {
            rows.push(heading(StringKey::TemplateMenuAll));
        }
        for (index, template) in others.iter().enumerate() {
            rows.push(self.template_row(recent.len() + index, template, look, cx));
        }
        let templates = recent.len() + others.len();
        if self.choices.is_empty() {
            let text = t(self.lang, StringKey::TemplateMenuEmpty);
            rows.push(say(text, "template-empty"));
        } else if templates == 0 {
            let text = t(self.lang, StringKey::TemplateMenuNoMatch);
            rows.push(say(text, "template-no-match"));
        }
        for (index, (event, label, kind)) in self.ways().into_iter().enumerate() {
            let id = match event {
                TemplateMenuEvent::FromMail => "template-from-mail",
                TemplateMenuEvent::Create => "template-create",
                _ => "template-manage",
            };
            let row = option_row(templates + index == self.selected, look)
                .id(id)
                .debug_selector(move || id.into())
                .pl(px(14.))
                .when(index == 0, |el| el.border_t_1().border_color(rgb(p.border)))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
                .child(icon(kind, 16., rgb(p.text2)))
                .child(t(self.lang, label));
            rows.push(row.into_any_element());
        }
        scrim("template-menu", 128.)
            .on_action(cx.listener(|_, _: &EscapeCascade, _, cx| {
                cx.emit(TemplateMenuEvent::Close);
                // Let the shell resolve its own escape cascade too.
                cx.propagate();
            }))
            .on_key_down(cx.listener(Self::key))
            .child(
                card("template-card", 460., look)
                    .overflow_hidden()
                    .child(head)
                    .child(
                        div()
                            .id("template-choices")
                            .flex()
                            .flex_col()
                            .track_scroll(&self.scroll)
                            .max_h(px(400.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                    .child(
                        footer(look)
                            .child(t(self.lang, StringKey::PalChoose))
                            .child(t(self.lang, StringKey::OverrideFooterClose)),
                    ),
            )
    }
}

#[cfg(test)]
#[path = "template_menu_tests.rs"]
mod tests;
