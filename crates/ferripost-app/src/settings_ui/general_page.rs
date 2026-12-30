//! Settings › General: language, appearance (theme miniatures, mode, text
//! size, density), updates, keyboard and the expert switch.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use gpui::{Context, Div, SharedString, div, prelude::*, px, relative, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::theme::{Mode, Palette, Theme};

use super::events::SettingsAction;
use super::page::{Group, choice, page, section, setting, switch, toggle};
use super::rows::{link_button, link_text};
use super::{ColorMode, Density, SettingsState, SettingsView, TextSize};

/// The languages of the app, each by its own name.
const LANGUAGES: [(Language, &str); 2] = [(Language::En, "English"), (Language::De, "Deutsch")];

const COLOR_MODES: [(ColorMode, StringKey); 3] = [
    (ColorMode::Light, StringKey::ModeLight),
    (ColorMode::Dark, StringKey::ModeDark),
    (ColorMode::System, StringKey::SetModeSystem),
];

const TEXT_SIZES: [(TextSize, StringKey); 3] = [
    (TextSize::Default, StringKey::TextSizeDefault),
    (TextSize::Large, StringKey::TextSizeLarge),
    (TextSize::Larger, StringKey::TextSizeLarger),
];

const DENSITIES: [(Density, StringKey); 2] = [
    (Density::Comfortable, StringKey::DensityComfortable),
    (Density::Compact, StringKey::DensityCompact),
];

fn theme_name(theme: Theme) -> StringKey {
    match theme {
        Theme::Ferripost => StringKey::ThemeFerripost,
        Theme::Paper => StringKey::ThemePaper,
        Theme::Nord => StringKey::ThemeNord,
        Theme::Catppuccin => StringKey::ThemeCatppuccin,
        Theme::Contrast => StringKey::ThemeContrast,
    }
}

/// One theme as a small live picture of the window (`ThemeSwatch`), painted
/// from that theme's own palette in the current mode.
fn theme_swatch(theme: Theme, mode: Mode) -> Div {
    let c = theme.palette(mode);
    let frame = |color| {
        div()
            .corner(3.)
            .border_1()
            .border_color(rgb(c.border))
            .bg(rgb(color))
    };
    let bar = |share, height, color| {
        div()
            .w(relative(share))
            .h(px(height))
            .corner(2.)
            .bg(rgb(color))
    };
    div()
        .flex()
        .h(px(56.))
        .gap(px(3.))
        .p(px(5.))
        .bg(rgb(c.app))
        .child(frame(c.pane).w(relative(0.3)))
        .child(
            frame(c.content)
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(4.))
                .p(px(6.))
                .child(bar(0.8, 3., c.text))
                .child(bar(0.55, 3., c.text3))
                .child(div().flex_1())
                .child(bar(0.34, 7., c.accent)),
        )
}

/// The theme picker: 5 live window miniatures over the whole width.
fn theme_picker(s: &SettingsState, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let mode = s.resolved_mode();
    let radius = (crate::chrome::card_radius(s.theme) - 4.).max(0.);
    let options = Theme::ALL.map(|theme| {
        let selected = s.theme == theme;
        // The ring is always there, so nothing moves when it shows.
        let ring = if selected { p.accent } else { p.content };
        div()
            .id(SharedString::from(
                format!("theme-{theme:?}").to_lowercase(),
            ))
            .debug_selector(move || format!("theme-swatch-{theme:?}"))
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.state.theme = theme;
                cx.notify();
            }))
            .child(
                div()
                    .p(px(1.))
                    .corner(radius + 4.)
                    .border_2()
                    .border_color(rgb(ring))
                    .child(
                        div()
                            .corner(radius + 1.)
                            .border_1()
                            .border_color(rgb(if selected { p.content } else { p.border }))
                            .overflow_hidden()
                            .child(theme_swatch(theme, mode).corner(radius)),
                    ),
            )
            .child(
                div()
                    .mt(px(2.))
                    .ml(px(4.))
                    .fs_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(if selected { p.accent } else { p.text }))
                    .child(t(s.language, theme_name(theme))),
            )
    });
    div()
        .flex()
        .gap(px(8.))
        .mt(px(-5.))
        .mb(px(-2.))
        .mx(px(-4.))
        .children(options)
}

/// Render the General page.
pub fn render(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    page(&view.state, StringKey::SetGeneral, StringKey::SetGeneralSub)
        .children(language(view, p, cx))
        .children(appearance(&view.state, p, cx))
        .children(default_mail_app(&view.state, p, cx))
        .children(updates(&view.state, p, cx))
        .children(keyboard(&view.state, cx))
        .children(expert_mode(&view.state, cx))
}

fn language(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    let names = LANGUAGES.map(|(_, name)| name.into()).to_vec();
    let chosen = LANGUAGES.iter().position(|(lang, _)| *lang == s.language);
    let choices = view.select("lang", p, names, chosen, cx, |view, i, _| {
        view.state.language = LANGUAGES[i].0;
    });
    section(s, StringKey::SetLanguageHead)
        .child(setting(s, "language", t(s.language, StringKey::SetLanguage)).control(choices))
}

fn appearance(s: &SettingsState, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let lang = s.language;
    let mode = choice(
        s,
        "mode",
        &COLOR_MODES,
        s.color_mode,
        |view, mode, _| view.state.color_mode = mode,
        cx,
    );
    let text_size = choice(
        s,
        "textSize",
        &TEXT_SIZES,
        s.text_size,
        |view, size, _| view.state.text_size = size,
        cx,
    );
    let density = choice(
        s,
        "density",
        &DENSITIES,
        s.density,
        |view, density, _| view.state.density = density,
        cx,
    );
    section(s, StringKey::AppearanceHead)
        .child(setting(s, "theme", t(lang, StringKey::ThemePickHead)).below(theme_picker(s, p, cx)))
        .child(setting(s, "mode", t(lang, StringKey::ModeHead)).control(mode))
        .child(
            setting(s, "textSize", t(lang, StringKey::TextSizeHead))
                .desc(t(lang, StringKey::TextSizeHint))
                .control(text_size),
        )
        .child(
            setting(s, "density", t(lang, StringKey::DensityHead))
                .desc(t(lang, StringKey::DensityHint))
                .control(density),
        )
        .when(s.expert, |el| {
            let reset = link_button(p, "reset-panes", t(lang, StringKey::PanesReset))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsAction::ResetPaneWidths)));
            el.child(
                setting(s, "paneWidths", t(lang, StringKey::SetPaneWidths))
                    .desc(t(lang, StringKey::SetPaneWidthsDesc))
                    .expert()
                    .control(reset),
            )
        })
}

fn default_mail_app(
    s: &SettingsState,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Group {
    let lang = s.language;
    let desc = match s.is_default_mail_app {
        Some(true) => StringKey::DefaultMailAppIsThis,
        Some(false) => StringKey::DefaultMailAppDesc,
        None => StringKey::DefaultMailAppNoBundle,
    };
    let row = setting(s, "defaultMailApp", t(lang, StringKey::DefaultMailApp)).desc(t(lang, desc));
    let row = if s.is_default_mail_app == Some(false) {
        let choose = link_button(
            p,
            "become-default",
            t(lang, StringKey::DefaultMailAppBecome),
        )
        .debug_selector(|| "become-default".into())
        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsAction::BecomeDefaultMailApp)));
        row.control(choose)
    } else {
        row
    };
    section(s, StringKey::DefaultMailAppHead).child(row)
}

fn updates(s: &SettingsState, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let lang = s.language;
    // "Local only" allows no request to the update server.
    let allowed = !s.local_only;
    let auto_note = if allowed {
        StringKey::SetAutoUpdateDesc
    } else {
        StringKey::SetAutoUpdateLocalOnly
    };
    let auto = switch(
        s,
        "autoUpdate",
        s.auto_update && allowed,
        allowed,
        |s| &mut s.auto_update,
        cx,
    );

    let version = [("v", env!("CARGO_PKG_VERSION"))];
    let status = match &s.update_status {
        Some(status) => status.clone().into(),
        None => SharedString::from(t(lang, StringKey::SetUpdatePrivacy)),
    };
    let check_label = if s.update_checking {
        StringKey::SetChecking
    } else {
        StringKey::SetCheckNow
    };
    let check = div()
        .id("check-now")
        .debug_selector(|| "check-now".into())
        .when(!s.update_checking, |el| {
            el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                view.state.update_checking = true;
                view.state.update_status = None;
                cx.emit(SettingsAction::CheckUpdatesNow);
                cx.notify();
            }))
        })
        .child(link_text(p, t(lang, check_label), false, s.update_checking));

    section(s, StringKey::UpdatesHead)
        .child(
            setting(s, "autoUpdate", t(lang, StringKey::SetAutoUpdate))
                .desc(t(lang, auto_note))
                .control(auto),
        )
        .child(
            setting(s, "version", fmt(lang, StringKey::SetVersion, &version))
                .desc(status)
                .control(check),
        )
}

fn keyboard(s: &SettingsState, cx: &mut Context<SettingsView>) -> Group {
    section(s, StringKey::KeyboardHead).child(toggle(
        s,
        "singleKeys",
        (StringKey::SingleKeysLabel, StringKey::SetSingleKeysDesc),
        s.single_keys,
        |s| &mut s.single_keys,
        cx,
    ))
}

fn expert_mode(s: &SettingsState, cx: &mut Context<SettingsView>) -> Group {
    section(s, StringKey::SetExpertHead).child(toggle(
        s,
        "expert",
        (StringKey::SetExpertLabel, StringKey::SetExpertDesc),
        s.expert,
        |s| &mut s.expert,
        cx,
    ))
}
