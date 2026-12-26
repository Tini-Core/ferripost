//! The column at the left of the settings: back, the search, the pages and a
//! note while expert mode is on. The search results replace the page.

use crate::type_scale::TypeScale as _;
use gpui::{
    Context, Div, IntoElement, SharedString, Stateful, Window, div, prelude::*, px, relative, rgb,
};

use ferripost_core::i18n::{StringKey, t};

use super::rows::{
    NAV_WIDTH, NoteTone, SettingsPageId, expert_tag, link_button, note_line, page_head,
};
use super::search::SettingEntry;
use super::{SettingsBack, SettingsView};
use crate::icons::{IconKind, icon};
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

impl SettingsView {
    pub(super) fn nav(&self, p: &'static Palette, window: &Window, cx: &mut Context<Self>) -> Div {
        // The page buttons stay visible while searching (the results replace
        // the content column, not the navigation).
        let pages = SettingsPageId::ALL.map(|page| self.page_button(page, p, cx));
        div()
            .debug_selector(|| "settings-nav".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(NAV_WIDTH))
            .h_full()
            .bg(rgb(p.sidebar()))
            .border_r_1()
            .border_color(rgb(p.border))
            .pt(px(14.))
            .px(px(12.))
            .pb(px(12.))
            .child(self.back_button(p))
            .child(
                div()
                    .mt(px(16.))
                    .mx(px(8.))
                    .mb(px(12.))
                    .fs_xl()
                    .line_height(relative(1.2))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(t(self.state.language, StringKey::FrameSettings)),
            )
            .child(self.search_box(p, window, cx))
            .child(div().flex().flex_col().gap(px(2.)).children(pages))
            .when(self.state.expert, |el| {
                el.child(div().flex_1()).child(self.expert_note(p, cx))
            })
    }

    fn back_button(&self, p: &'static Palette) -> Stateful<Div> {
        let look = Look::new(self.state.theme, p);
        div()
            .id("settings-back")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .min_h(px(30.))
            .px(px(8.))
            .rounded(look.control())
            .cursor_pointer()
            .fs_md()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(p.accent))
            .hover(|el| el.bg(rgb(p.hover)))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(SettingsBack), cx);
            })
            .child(icon(IconKind::Back, 16., rgb(p.accent)))
            .child(t(self.state.language, StringKey::SetBackToMail))
            .child(div().flex_1())
            .child(look.kbd("esc"))
    }

    fn search_box(
        &self,
        p: &'static Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let searching = self.search_focus.is_focused(window);
        let field = TextField::bound(&self.search_focus, &self.search, p, cx, |view, text, _| {
            view.search = text.to_owned();
        })
        .placeholder(t(self.state.language, StringKey::SetSearch));
        div()
            .id("settings-search")
            .debug_selector(|| "settings-search-box".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(34.))
            .mb(px(12.))
            .px(px(10.))
            .rounded(Look::new(self.state.theme, p).control())
            .border_1()
            .border_color(rgb(if searching { p.focus } else { p.border_strong }))
            .bg(rgb(p.content))
            .cursor(gpui::CursorStyle::IBeam)
            .on_click(cx.listener(|view, _, window, cx| {
                view.focus_search(window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                // Esc is handled by the SettingsEsc action.
                if event.keystroke.key == "enter"
                    && let Some(first) = view.results().and_then(|r| r.first().copied())
                {
                    view.open_entry(first, cx);
                }
            }))
            .child(icon(IconKind::Search, 16., rgb(p.text3)))
            .child(div().flex_1().min_w_0().fs_md().child(field))
    }

    fn page_button(
        &self,
        page: SettingsPageId,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.page == page && self.search.is_empty();
        let (text, glyph) = if selected {
            (p.text, p.accent)
        } else {
            (p.text2, p.text3)
        };
        div()
            .id(SharedString::from(format!("nav-{page:?}").to_lowercase()))
            .debug_selector(move || format!("nav-page-{page:?}"))
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(32.))
            .px(px(10.))
            .rounded(Look::new(self.state.theme, p).control())
            .fs_md()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(text))
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(p.selected)))
            .when(!selected, |el| {
                el.hover(|el| el.bg(rgb(p.hover)).text_color(rgb(p.text)))
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                view.set_page(page, cx);
            }))
            .child(icon(page.icon(), 18., rgb(glyph)))
            .child(t(self.state.language, page.label()))
    }

    fn expert_note(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.state.language;
        let turn_off = link_button(p, "expert-turn-off", t(lang, StringKey::SetTurnOff)).on_click(
            cx.listener(|view, _, _, cx| {
                view.state.expert = false;
                cx.notify();
            }),
        );
        div()
            .debug_selector(|| "settings-expert-banner".into())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .pt(px(12.))
            .px(px(8.))
            .pb(px(2.))
            .border_t_1()
            .border_color(rgb(p.border))
            .fs_sm()
            .line_height(relative(1.45))
            .text_color(rgb(p.text2))
            .child(t(lang, StringKey::SetExpertOnNote))
            .child(turn_off)
    }

    /// The search results list (replaces the page while a query is active).
    pub(super) fn search_results(
        &self,
        results: &[&'static SettingEntry],
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let lang = self.state.language;
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(page_head(p, t(lang, StringKey::SetSearchResults), ""))
            .when(results.is_empty(), |el| {
                el.child(note_line(
                    p,
                    t(lang, StringKey::SetSearchNone),
                    NoteTone::Plain,
                ))
            })
            .children(results.iter().map(|entry| self.search_result(entry, p, cx)))
    }

    fn search_result(
        &self,
        entry: &'static SettingEntry,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let lang = self.state.language;
        div()
            .id(SharedString::from(format!("result-{}", entry.id)))
            .debug_selector(move || format!("search-result-{}", entry.id))
            .group("result")
            .w_full()
            .py(px(12.))
            .border_b_1()
            .border_color(rgb(p.border))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_entry(entry, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .fs_base()
                    .line_height(relative(1.4))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(
                        div()
                            .group_hover("result", |el| el.text_color(rgb(p.accent)))
                            .child(t(lang, entry.label)),
                    )
                    .when(entry.expert, |el| el.child(expert_tag(p, lang)))
                    .child(
                        div()
                            .ml(px(10.))
                            .fs_sm()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(p.text3))
                            .child(t(lang, entry.page.label())),
                    ),
            )
            .children(entry.desc.map(|desc| {
                div()
                    .mt(px(2.))
                    .fs_md()
                    .line_height(relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(t(lang, desc))
            }))
    }
}
