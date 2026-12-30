//! The window that says why the app can't start and where the data is.

use ferripost_core::i18n::StringKey;
use ferripost_core::{AppError, Language};
use gpui::{
    App, AppContext as _, Bounds, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, TitlebarOptions, Window, WindowAppearance,
    WindowBounds, WindowOptions, div, px, rgb, size,
};

use crate::composer::ComposerEnv;
use crate::theme::{Mode, Theme};
use crate::type_scale::{self, TypeScale as _, UI_FONT};
use crate::ui_kit::{Button, ButtonKind};

struct StartFailure {
    mode: Mode,
    error: AppError,
}

impl StartFailure {
    fn paragraphs(&self, language: Language, env: &ComposerEnv) -> impl IntoElement {
        let text = match &self.error {
            AppError::User(error) => error.localized(language).to_owned(),
            _ => env.t(StringKey::StartFailedOther).to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .fs_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(env.t(StringKey::StartFailedTitle)),
            )
            .children(text.lines().map(|line| div().child(line.to_owned())))
    }
}

impl Render for StartFailure {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let env = |language| ComposerEnv::new(Theme::Ferripost, self.mode, language);
        let (en, de) = (env(Language::En), env(Language::De));
        let p = en.palette();
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(28.))
            .pt(px(40.))
            .bg(rgb(p.app))
            .font_family(UI_FONT)
            .fs_sm()
            .text_color(rgb(p.text))
            .debug_selector(|| "start-failure".into())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(26.))
                    .child(self.paragraphs(Language::En, &en))
                    .child(self.paragraphs(Language::De, &de)),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new(
                        en.look(),
                        ButtonKind::Primary,
                        "start-failure-quit",
                        format!(
                            "{} / {}",
                            en.t(StringKey::StartFailedQuit),
                            de.t(StringKey::StartFailedQuit)
                        ),
                    )
                    .on_click(|_, cx| cx.quit()),
                ),
            )
    }
}

pub(crate) fn show(error: AppError) {
    gpui_platform::application().run(move |cx: &mut App| {
        type_scale::load_fonts(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.), px(440.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let mode = match window.appearance() {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
                _ => Mode::Light,
            };
            cx.new(|_| StartFailure { mode, error })
        });
        cx.spawn(async move |cx| {
            let opened = opened.await;
            cx.update(|cx| match opened {
                Ok(_) => cx.activate(true),
                Err(error) => {
                    eprintln!("Could not open a window: {error}");
                    cx.quit();
                }
            });
        })
        .detach();
    });
}
