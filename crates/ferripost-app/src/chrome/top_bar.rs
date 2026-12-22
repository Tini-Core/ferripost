//! The top bar:
//! a 52 px macOS drag titlebar that leaves room on the left for the traffic
//! lights (84 px), with the sidebar toggle, Ferris brand, the centered
//! Spotlight search trigger (`/` and `⌘K`) and the right-aligned AI status.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, Window, WindowControlArea, actions, div,
    prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::ai_status::AiStatus;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon, icon_with_stroke};
use crate::keyboard::OpenPalette;
use crate::shell::ToggleSidebar;
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

actions!(ferripost, [OpenAiSettings]);

/// The titlebar height; the traffic lights reserve 84 px on the left.
pub const TOP_BAR_HEIGHT: f32 = 52.;
pub const TRAFFIC_LIGHTS_WIDTH: f32 = 84.;
const SEARCH_WIDTH: f32 = 600.;

/// The top bar view. State is local for now; the shell integrates it in a
/// later wave.
pub struct TopBar {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub sidebar_open: bool,
    pub ai: AiStatus,
    /// Set when the search trigger dispatched [`OpenPalette`].
    pub palette_requested: bool,
    focus: Option<FocusHandle>,
}

impl TopBar {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            sidebar_open: true,
            ai: AiStatus {
                health: None,
                local_only: false,
            },
            palette_requested: false,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// The search field in the middle opens the palette. It gives way on a
    /// narrow window and never pushes the AI status.
    fn search_trigger(&self, look: Look) -> AnyElement {
        let palette = look.palette;
        div()
            .id("topbar-search")
            .debug_selector(|| "topbar-search".into())
            .flex_1()
            .max_w(px(SEARCH_WIDTH))
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(36.))
            .px(px(12.))
            .rounded(look.control())
            .border_1()
            .border_color(rgb(palette.border_strong))
            .bg(rgb(palette.content))
            .text_color(rgb(palette.text2))
            .cursor_text()
            .hover(|el| el.border_color(rgb(palette.text3)))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(OpenPalette), cx);
            })
            .child(icon(IconKind::Search, 18., rgb(palette.text2)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .fs_md()
                    .child(one_line(t(self.lang, StringKey::FrameSearch))),
            )
            .child(look.kbd("/"))
            .child(look.kbd("⌘K"))
            .into_any_element()
    }
}

impl Render for TopBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let look = Look::new(self.theme, palette);
        div()
            .debug_selector(|| "top-bar".into())
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .pl(px(TRAFFIC_LIGHTS_WIDTH))
            .pr_3()
            .bg(rgb(palette.app))
            .window_control_area(WindowControlArea::Drag)
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, _, cx| {
                this.palette_requested = true;
                cx.notify();
            }))
            .child(
                look.icon_button("toggle-sidebar", IconKind::Sidebar, 20., 36., false)
                    .when(self.sidebar_open, |el| el.bg(rgb(palette.hover)))
                    .tooltip(tooltip_for(
                        t(self.lang, StringKey::FrameSidebarToggle).to_owned(),
                        None,
                        self.lang,
                    ))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleSidebar), cx);
                    }),
            )
            .child(
                div()
                    .debug_selector(|| "brand".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon_with_stroke(
                        IconKind::Ferris,
                        22.,
                        1.9,
                        rgb(palette.accent),
                    ))
                    .child(
                        div()
                            .fs_lg()
                            .font_weight(gpui::FontWeight(650.))
                            .text_color(rgb(palette.text))
                            .child("Ferripost"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_center()
                    .child(self.search_trigger(look)),
            )
            // The status pill opens Ferris settings.
            .child(div().flex_none().child(self.ai.render(
                self.lang,
                palette,
                Some(Rc::new(|window, cx| {
                    window.dispatch_action(Box::new(OpenAiSettings), cx);
                })),
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn top_bar_renders_in_ferripost_and_paper(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut bar = TopBar::new(theme, Mode::Light, Language::En).with_focus(cx);
                bar.ai.health = Some(crate::chrome::ai_status::AiHealth {
                    state: crate::chrome::ai_status::AiHealthState::Ok,
                    remote: false,
                    providers: vec![],
                });
                window.focus(bar.focus.as_ref().expect("focus handle"));
                bar
            });
            cx.simulate_resize(size(px(1440.), px(900.)));
            cx.run_until_parked();
            let bounds = cx.debug_bounds("top-bar");
            assert!(bounds.is_some(), "top bar must render for {theme:?}");
            assert_eq!(bounds.expect("top bar").size.height, px(TOP_BAR_HEIGHT));
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn sidebar_toggle_and_search_dispatch_actions(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let bar = TopBar::new(Theme::Ferripost, Mode::Dark, Language::De).with_focus(cx);
            window.focus(bar.focus.as_ref().expect("focus handle"));
            bar
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |bar, _| bar.sidebar_open));
        cx.dispatch_action(ToggleSidebar);
        assert!(!view.read_with(cx, |bar, _| bar.sidebar_open));
        assert!(!view.read_with(cx, |bar, _| bar.palette_requested));
        cx.dispatch_action(OpenPalette);
        assert!(view.read_with(cx, |bar, _| bar.palette_requested));
    }
}
