//! The top bar:
//! a 52 px macOS drag titlebar that leaves room on the left for the traffic
//! lights (84 px), with the sidebar toggle, Ferris brand, the centered
//! Spotlight search trigger (`/` and `⌘K`) and the right-aligned AI status.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, Window, WindowControlArea, actions, div,
    prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::ai_status::AiStatus;
use crate::icons::{IconKind, icon};
use crate::keyboard::OpenPalette;
use crate::shell::ToggleSidebar;
use crate::theme::{Mode, Palette, Theme};

actions!(ferripost, [OpenAiSettings]);

/// The titlebar height; the traffic lights reserve 84 px on the left.
pub const TOP_BAR_HEIGHT: f32 = 52.;
pub const TRAFFIC_LIGHTS_WIDTH: f32 = 84.;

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

    /// The centered Spotlight search trigger (`topbar__search`): responsive
    /// — it fills the slot up to 560 px and never pushes the AI status.
    fn search_trigger(&self, palette: &Palette) -> AnyElement {
        let radius = super::control_radius(self.theme);
        div()
            .id("topbar-search")
            .flex_1()
            .max_w(px(560.))
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_3()
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(palette.border_strong))
            .bg(rgb(palette.content))
            .text_color(rgb(palette.text3))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette.hover)))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(OpenPalette), cx);
            })
            .child(icon(IconKind::Search, 18., rgb(palette.text3)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .fs_md()
                    .child(t(self.lang, StringKey::FrameSearch)),
            )
            .child(kbd_hint("/", palette, radius))
            .child(kbd_hint("⌘K", palette, radius))
            .into_any_element()
    }
}

/// A small key cap (`kbd`).
pub fn kbd_hint(label: &str, palette: &Palette, radius: f32) -> AnyElement {
    div()
        .flex_none()
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(radius.min(4.)))
        .px_1()
        .fs_xs()
        .text_color(rgb(palette.text3))
        .child(label.to_owned())
        .into_any_element()
}

impl Render for TopBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let radius = super::control_radius(self.theme);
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
            .border_b_1()
            .border_color(rgb(palette.border))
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
                div()
                    .id("toggle-sidebar")
                    .p_1()
                    .rounded(px(radius))
                    .cursor_pointer()
                    .hover(|el| el.bg(rgb(palette.hover)))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleSidebar), cx);
                    })
                    .child(icon(
                        IconKind::Sidebar,
                        20.,
                        rgb(if self.sidebar_open {
                            palette.text2
                        } else {
                            palette.text3
                        }),
                    )),
            )
            .child(
                div().flex().items_center().gap_2().child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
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
                    .px_2()
                    .child(self.search_trigger(palette)),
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
