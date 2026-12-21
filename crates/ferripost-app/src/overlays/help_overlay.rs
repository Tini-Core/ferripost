//! Keyboard shortcut help, grouped by action.

use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, Window, div, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::t;

use crate::chrome::top_bar::kbd_hint;
use crate::keyboard::{EscapeCascade, SHORTCUTS, ShortcutGroup, format_chord, visible_chords};
use crate::theme::{Mode, Palette, Theme};

/// One visible row of the help sheet: the formatted chords and the label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelpRow {
    pub keys: String,
    pub label: String,
}

/// One group with its visible rows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelpGroup {
    pub group: ShortcutGroup,
    pub label: String,
    pub rows: Vec<HelpRow>,
}

/// The groups and rows the help sheet shows for a language and the WCAG
/// toggle — the pure core of the overlay, unit-tested.
pub fn help_groups(lang: Language, single_keys: bool) -> Vec<HelpGroup> {
    ShortcutGroup::ALL
        .into_iter()
        .map(|group| {
            let rows = SHORTCUTS
                .iter()
                .filter(|entry| entry.group == group)
                .map(|entry| HelpRow {
                    keys: visible_chords(entry, single_keys)
                        .iter()
                        .map(|chord| format_chord(chord))
                        .collect::<Vec<_>>()
                        .join(" / "),
                    label: t(lang, entry.label).to_owned(),
                })
                .filter(|row| !row.keys.is_empty())
                .collect();
            HelpGroup {
                group,
                label: t(lang, group.label()).to_owned(),
                rows,
            }
        })
        .filter(|group| !group.rows.is_empty())
        .collect()
}

/// The help overlay view.
pub struct HelpOverlay {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub single_keys: bool,
    /// Set when EscapeCascade reached the overlay.
    pub closed: bool,
    focus: Option<FocusHandle>,
}

impl HelpOverlay {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            single_keys: true,
            closed: false,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    pub fn focus_handle(&self) -> Option<FocusHandle> {
        self.focus.clone()
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }
}

impl Render for HelpOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let radius = crate::chrome::card_radius(self.theme);
        let control = crate::chrome::control_radius(self.theme);
        let groups = help_groups(self.lang, self.single_keys);

        let mut card = div()
            .id("help-card")
            .flex()
            .flex_col()
            .w(px(660.))
            .max_h(px(720.))
            .overflow_y_scroll()
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(palette.border_strong))
            .bg(rgb(palette.raised))
            .shadow_lg()
            .px_6()
            .py_5()
            // Clicks inside the card never reach the scrim's close.
            .on_click(|_, _, cx: &mut gpui::App| cx.stop_propagation());

        // Title and sub.
        card = card.child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .text_xl()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette.text))
                        .child(t(self.lang, ferripost_core::i18n::StringKey::HelpTitle)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(palette.text3))
                        .child(t(self.lang, ferripost_core::i18n::StringKey::HelpSub)),
                ),
        );

        // The WCAG note when single keys are off.
        if !self.single_keys {
            card = card.child(
                div()
                    .mt_2()
                    .text_sm()
                    .text_color(rgb(palette.text2))
                    .child(t(
                        self.lang,
                        ferripost_core::i18n::StringKey::HelpSingleKeysOff,
                    )),
            );
        }

        // The two-column group grid.
        let mut grid = div().flex().flex_wrap().w_full().mt_4().gap_x_8().gap_y_2();
        for group in &groups {
            let mut section = div().flex().flex_col().w(px(280.)).mb_2().child(
                div()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(palette.text3))
                    .child(group.label.clone()),
            );
            for row in &group.rows {
                section = section.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .w_full()
                        .py_1()
                        .border_b_1()
                        .border_color(rgb(palette.border))
                        .child(
                            div()
                                .flex_none()
                                .child(kbd_hint(&row.keys, palette, control)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(palette.text2))
                                .child(row.label.clone()),
                        ),
                );
            }
            grid = grid.child(section);
        }
        card = card.child(grid);

        // The 5a legend: what the rank ticks in the list mean.
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_8()
                .mt_2()
                .child(legend_row(
                    palette.accent,
                    t(self.lang, ferripost_core::i18n::StringKey::HelpPrio5),
                    palette,
                ))
                .child(legend_row(
                    palette.text,
                    t(self.lang, ferripost_core::i18n::StringKey::HelpPrio4),
                    palette,
                )),
        );

        // The italic signoff.
        card = card.child(
            div()
                .mt_3()
                .italic()
                .text_xs()
                .text_color(rgb(palette.text3))
                .child(t(self.lang, ferripost_core::i18n::StringKey::HelpSignoff)),
        );

        div()
            .debug_selector(|| "help-overlay".into())
            .id("help-scrim")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                this.closed = true;
                cx.notify();
                cx.propagate();
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.closed = true;
                cx.notify();
                // The shell owns the overlay state; route the scrim close
                // through its escape cascade.
                window.dispatch_action(Box::new(EscapeCascade), cx);
            }))
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(56.))
            .bg(gpui::black().opacity(0.32))
            .child(card)
    }
}

/// One legend row: a 3 × 9 px tick and its label.
fn legend_row(color: u32, label: &str, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .py_1()
        .text_xs()
        .text_color(rgb(palette.text3))
        .child(div().w(px(3.)).h(px(9.)).flex_none().bg(rgb(color)))
        .child(label.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};

    #[test]
    fn help_groups_cover_all_five_groups() {
        let groups = help_groups(Language::En, true);
        assert_eq!(groups.len(), 5);
        let total_rows: usize = groups.iter().map(|g| g.rows.len()).sum();
        assert_eq!(total_rows, SHORTCUTS.len());
    }

    #[test]
    fn single_keys_off_hides_single_key_rows() {
        let full = help_groups(Language::En, true);
        let reduced = help_groups(Language::En, false);
        assert!(reduced.len() <= full.len());
        let full_rows: usize = full.iter().map(|g| g.rows.len()).sum();
        let reduced_rows: usize = reduced.iter().map(|g| g.rows.len()).sum();
        assert!(reduced_rows < full_rows);
        // Every remaining row keeps at least one chord, and no bare
        // character chord survives: only ⌘ chords and the WCAG-exempt keys
        // (Esc, ↵, ⌫, ⌦, arrows) remain.
        for group in &reduced {
            for row in &group.rows {
                assert!(!row.keys.is_empty());
                for chord in row.keys.split(" / ") {
                    let exempt = matches!(chord, "Esc" | "↵" | "⌫" | "⌦" | "←" | "→" | "↑" | "↓");
                    assert!(
                        chord.contains('⌘') || exempt,
                        "unexpected chord {chord} with single keys off"
                    );
                }
            }
        }
        // The read group is entirely single-key (j/k, S, i, 0/1…9) and
        // disappears; the write group keeps its ⌘ chords and Esc/↵.
        assert!(
            reduced.iter().all(|g| g.group != ShortcutGroup::Read),
            "read group must hide entirely"
        );
        let write = reduced
            .iter()
            .find(|g| g.group == ShortcutGroup::Write)
            .expect("write group survives");
        assert!(write.rows.iter().any(|row| row.keys.contains('⌘')));
    }

    #[test]
    fn chords_are_formatted_with_glyphs() {
        let groups = help_groups(Language::En, true);
        let write = groups
            .iter()
            .find(|g| g.group == ShortcutGroup::Write)
            .expect("write group");
        let new_mail = write
            .rows
            .iter()
            .find(|row| row.label == t(Language::En, ferripost_core::i18n::StringKey::HelpNewMail))
            .expect("new mail row");
        assert_eq!(new_mail.keys, "⌘N");
    }

    #[gpui::test]
    fn scrim_click_closes_the_overlay(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let overlay =
                HelpOverlay::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            window.focus(overlay.focus.as_ref().expect("focus handle"));
            overlay
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        let scrim = cx.debug_bounds("help-overlay").expect("scrim");
        let corner = scrim.origin + gpui::point(px(8.), px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |overlay, _| overlay.closed));
    }

    #[gpui::test]
    fn help_overlay_renders_in_both_themes_and_key_modes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            for single_keys in [true, false] {
                let (view, cx) = cx.add_window_view(|window, cx| {
                    let mut overlay =
                        HelpOverlay::new(theme, Mode::Light, Language::De).with_focus(cx);
                    overlay.single_keys = single_keys;
                    window.focus(overlay.focus.as_ref().expect("focus handle"));
                    overlay
                });
                cx.simulate_resize(size(px(1440.), px(900.)));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("help-overlay").is_some(),
                    "help overlay must render {theme:?} single_keys={single_keys}"
                );
                cx.dispatch_action(EscapeCascade);
                view.read_with(cx, |overlay, _| assert!(overlay.closed));
                view.update(cx, |overlay, cx| {
                    overlay.closed = false;
                    cx.notify();
                });
                cx.run_until_parked();
            }
        }
    }
}
