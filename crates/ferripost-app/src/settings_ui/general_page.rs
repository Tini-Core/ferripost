//! Settings › General: language, appearance (theme miniatures, mode, text
//! size, density), updates, keyboard and the expert switch.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Context, Div, IntoElement, SharedString, div, prelude::*, px, relative, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::theme::{Mode, Palette, Theme};

use super::rows::{
    link_text, page_head, section_header, segment, segmented_track, setting_row, switch_track,
};
use super::{ColorMode, Density, SettingsState, SettingsView, TextSize};

/// The three color modes (`COLOR_MODES`).
pub const COLOR_MODES: [ColorMode; 3] = [ColorMode::Light, ColorMode::Dark, ColorMode::System];

fn mode_label(mode: ColorMode) -> StringKey {
    match mode {
        ColorMode::Light => StringKey::ModeLight,
        ColorMode::Dark => StringKey::ModeDark,
        ColorMode::System => StringKey::SetModeSystem,
    }
}

fn text_size_label(size: TextSize) -> StringKey {
    match size {
        TextSize::Default => StringKey::TextSizeDefault,
        TextSize::Large => StringKey::TextSizeLarge,
        TextSize::Larger => StringKey::TextSizeLarger,
    }
}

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
fn theme_picker(
    s: &SettingsState,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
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
        .into_any_element()
}

/// A segmented control row: label left, segments right.
#[allow(clippy::too_many_arguments)]
fn segmented_row(
    s: &SettingsState,
    p: &'static Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
    options: &[(&str, bool)],
    on_pick: impl Fn(usize, &mut SettingsView) + 'static + Clone,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let theme = s.theme;
    let segments: Vec<AnyElement> = options
        .iter()
        .enumerate()
        .map(|(i, (label, selected))| {
            let on_pick = on_pick.clone();
            div()
                .id(SharedString::from(format!("seg-{id}-{i}")))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    on_pick(i, view);
                    cx.notify();
                }))
                .child(segment(p, theme, label, *selected, false))
                .into_any_element()
        })
        .collect();
    setting_row(
        p,
        s.language,
        id,
        label,
        desc,
        false,
        s.focused_setting == id,
        Some(segmented_track(p, theme, segments).into_any_element()),
        None,
    )
    .into_any_element()
}

/// A toggle row: label left, switch right.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    s: &SettingsState,
    p: &'static Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
    expert: bool,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut SettingsView) + 'static + Clone,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let control = div()
        .id(SharedString::from(format!("toggle-{id}")))
        .cursor_pointer()
        .when(!disabled, |el| {
            el.on_click(cx.listener(move |view, _, _, cx| {
                on_toggle(view);
                cx.notify();
            }))
        })
        .child(switch_track(p, checked, disabled))
        .into_any_element();
    setting_row(
        p,
        s.language,
        id,
        label,
        desc,
        expert,
        s.focused_setting == id,
        Some(control),
        None,
    )
    .into_any_element()
}

/// Render the General page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let expert = s.expert;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetGeneral),
        t(lang, StringKey::SetGeneralSub),
    ));

    // ── Language ────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetLanguageHead),
        false,
    ));
    const LANGUAGES: [Language; 2] = [Language::En, Language::De];
    let language = view.select(
        "lang",
        p,
        vec!["English".into(), "Deutsch".into()],
        LANGUAGES.iter().position(|l| *l == lang),
        cx,
        |view, i, _| view.state.language = LANGUAGES[i],
    );
    page = page.child(
        setting_row(
            p,
            lang,
            "language",
            t(lang, StringKey::SetLanguage),
            None,
            false,
            s.focused_setting == "language",
            Some(language.into_any_element()),
            None,
        )
        .into_any_element(),
    );

    // ── Appearance ──────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::AppearanceHead),
        false,
    ));
    // Theme picker with 5 live miniatures, full-width below the label.
    page = page.child(
        setting_row(
            p,
            lang,
            "theme",
            t(lang, StringKey::ThemePickHead),
            None,
            false,
            s.focused_setting == "theme",
            None,
            Some(theme_picker(s, p, cx)),
        )
        .into_any_element(),
    );
    // Mode: Light | Dark | System.
    let mode_options: Vec<(&str, bool)> = COLOR_MODES
        .iter()
        .map(|m| (t(lang, mode_label(*m)), s.color_mode == *m))
        .collect();
    page = page.child(segmented_row(
        s,
        p,
        "mode",
        t(lang, StringKey::ModeHead),
        None,
        &mode_options,
        |i, view| view.state.color_mode = COLOR_MODES[i],
        cx,
    ));
    // Text size: Default | Large | Larger.
    let size_options: Vec<(&str, bool)> = TextSize::ALL
        .iter()
        .map(|sz| (t(lang, text_size_label(*sz)), s.text_size == *sz))
        .collect();
    page = page.child(segmented_row(
        s,
        p,
        "textSize",
        t(lang, StringKey::TextSizeHead),
        Some(t(lang, StringKey::TextSizeHint)),
        &size_options,
        |i, view| view.state.text_size = TextSize::ALL[i],
        cx,
    ));
    // Density: Comfortable | Compact.
    let density_options: Vec<(&str, bool)> = Density::ALL
        .iter()
        .map(|d| {
            let label = match d {
                Density::Comfortable => t(lang, StringKey::DensityComfortable),
                Density::Compact => t(lang, StringKey::DensityCompact),
            };
            (label, s.density == *d)
        })
        .collect();
    page = page.child(segmented_row(
        s,
        p,
        "density",
        t(lang, StringKey::DensityHead),
        Some(t(lang, StringKey::DensityHint)),
        &density_options,
        |i, view| view.state.density = Density::ALL[i],
        cx,
    ));
    // Expert: reset pane widths.
    if expert {
        page = page.child(
            setting_row(
                p,
                lang,
                "paneWidths",
                t(lang, StringKey::SetPaneWidths),
                Some(t(lang, StringKey::SetPaneWidthsDesc)),
                true,
                s.focused_setting == "paneWidths",
                Some(
                    div()
                        .id("reset-panes")
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.state.pane_widths_reset = true;
                            cx.notify();
                        }))
                        .child(link_text(p, t(lang, StringKey::PanesReset), false, false))
                        .into_any_element(),
                ),
                None,
            )
            .into_any_element(),
        );
    }

    // ── Updates ─────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::UpdatesHead),
        false,
    ));
    let local_only = s.local_only;
    page = page.child(toggle_row(
        s,
        p,
        "autoUpdate",
        t(lang, StringKey::SetAutoUpdate),
        Some(t(
            lang,
            if local_only {
                StringKey::SetAutoUpdateLocalOnly
            } else {
                StringKey::SetAutoUpdateDesc
            },
        )),
        false,
        s.auto_update && !local_only,
        local_only,
        |view| view.state.auto_update = !view.state.auto_update,
        cx,
    ));
    let version_label = ferripost_core::i18n::fmt(
        lang,
        StringKey::SetVersion,
        &[("v", env!("CARGO_PKG_VERSION"))],
    );
    let version_desc = s
        .update_status
        .as_deref()
        .unwrap_or_else(|| t(lang, StringKey::SetUpdatePrivacy));
    page = page.child(
        setting_row(
            p,
            lang,
            "version",
            &version_label,
            Some(version_desc),
            false,
            s.focused_setting == "version",
            Some(
                div()
                    .id("check-now")
                    .debug_selector(|| "check-now".into())
                    .when(!s.update_checking, |el| {
                        el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                            view.state.update_checking = true;
                            view.state.update_status = None;
                            cx.emit(super::events::SettingsAction::CheckUpdatesNow);
                            cx.notify();
                        }))
                    })
                    .child(link_text(
                        p,
                        t(
                            lang,
                            if s.update_checking {
                                StringKey::SetChecking
                            } else {
                                StringKey::SetCheckNow
                            },
                        ),
                        false,
                        s.update_checking,
                    ))
                    .into_any_element(),
            ),
            None,
        )
        .into_any_element(),
    );

    // ── Keyboard ────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::KeyboardHead),
        false,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "singleKeys",
        t(lang, StringKey::SingleKeysLabel),
        Some(t(lang, StringKey::SetSingleKeysDesc)),
        false,
        s.single_keys,
        false,
        |view| view.state.single_keys = !view.state.single_keys,
        cx,
    ));

    // ── Expert mode ─────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetExpertHead),
        false,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "expert",
        t(lang, StringKey::SetExpertLabel),
        Some(t(lang, StringKey::SetExpertDesc)),
        false,
        s.expert,
        false,
        |view| view.state.expert = !view.state.expert,
        cx,
    ));

    page.into_any_element()
}
