//! Settings › General: language, appearance (theme miniatures, mode, text
//! size, density), updates, keyboard and the expert switch.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, px, rgb};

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

/// One theme as a small live picture of the window (`ThemeSwatch`): the app
/// background, the pane strip, and the content area with text and accent bars
/// — all painted from that theme's own palette in the current mode.
fn theme_swatch(theme: Theme, mode: Mode) -> AnyElement {
    let c = theme.palette(mode);
    div()
        .flex()
        .w(px(64.))
        .h(px(42.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(c.border))
        .bg(rgb(c.app))
        .overflow_hidden()
        // The pane strip on the left.
        .child(
            div()
                .w(px(18.))
                .h_full()
                .border_r_1()
                .border_color(rgb(c.border))
                .bg(rgb(c.pane)),
        )
        // The content area with three bars: text, text3, accent.
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap_1()
                .p_1()
                .bg(rgb(c.content))
                .child(div().w(px(28.)).h(px(3.)).rounded_full().bg(rgb(c.text)))
                .child(div().w(px(20.)).h(px(3.)).rounded_full().bg(rgb(c.text3)))
                .child(div().w(px(14.)).h(px(5.)).rounded_full().bg(rgb(c.accent))),
        )
        .into_any_element()
}

/// The theme picker: 5 live window-miniature swatches (`ThemePicker`).
fn theme_picker(
    s: &SettingsState,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = s.language;
    let current_mode = s.resolved_mode();
    let mut row = div().flex().w_full().flex_row().flex_wrap().gap_3();
    for theme in Theme::ALL {
        let selected = s.theme == theme;
        let name = t(lang, theme_name(theme));
        row = row.child(
            div()
                .id(SharedString::from(
                    format!("theme-{theme:?}").to_lowercase(),
                ))
                .debug_selector(move || format!("theme-swatch-{theme:?}"))
                .flex_none()
                .w(px(96.))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.state.theme = theme;
                    cx.notify();
                }))
                .child(theme_swatch(theme, current_mode))
                .child(
                    div()
                        .fs_sm()
                        .font_weight(if selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::NORMAL
                        })
                        .text_color(rgb(if selected { p.accent } else { p.text2 }))
                        .child(name),
                ),
        );
    }
    row.into_any_element()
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
    let theme = s.theme;
    let control = div()
        .id(SharedString::from(format!("toggle-{id}")))
        .cursor_pointer()
        .when(!disabled, |el| {
            el.on_click(cx.listener(move |view, _, _, cx| {
                on_toggle(view);
                cx.notify();
            }))
        })
        .child(switch_track(p, theme, checked, disabled))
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
    s: &SettingsState,
    p: &'static Palette,
    _window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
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
    let lang_options: Vec<AnyElement> = [(Language::En, "English"), (Language::De, "Deutsch")]
        .into_iter()
        .map(|(l, name)| {
            let selected = s.language == l;
            div()
                .id(if l == Language::En {
                    "lang-en"
                } else {
                    "lang-de"
                })
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.state.language = l;
                    cx.notify();
                }))
                .child(segment(p, s.theme, name, selected, false))
                .into_any_element()
        })
        .collect();
    page = page.child(
        setting_row(
            p,
            lang,
            "language",
            t(lang, StringKey::SetLanguage),
            None,
            false,
            s.focused_setting == "language",
            Some(segmented_track(p, s.theme, lang_options).into_any_element()),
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
