//! Keyboard shortcut help, grouped by action.

use crate::type_scale::TypeScale as _;
use gpui::{
    Context, Div, FocusHandle, FontWeight, IntoElement, Render, Window, div, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::keyboard::{EscapeCascade, SHORTCUTS, ShortcutGroup, format_chord, visible_chords};
use crate::overlays::card::{card, group_label, scrim};
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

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
            HelpGroup { group, rows }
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

impl HelpOverlay {
    fn title(&self, look: Look) -> Div {
        let p = look.palette;
        div()
            .flex()
            .items_baseline()
            .gap(px(10.))
            .child(
                div()
                    .fs_xl()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(t(self.lang, StringKey::HelpTitle)),
            )
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(t(self.lang, StringKey::HelpSub)),
            )
    }

    fn group(&self, group: HelpGroup, look: Look) -> Div {
        let p = look.palette;
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(287.))
            .mb(px(10.))
            .child(group_label(t(self.lang, group.group.label()), look).py(px(4.)))
            .children(group.rows.into_iter().map(|row| {
                div()
                    .flex()
                    // Not on the baseline: a second line would push the key down.
                    .items_start()
                    .gap(px(10.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(look.kbd(row.keys))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pt(px(1.))
                            .fs_md()
                            .line_tight()
                            .text_color(rgb(p.text2))
                            .child(row.label),
                    )
            }))
    }

    /// What the bars before a sender in the mail list mean.
    fn legend_row(&self, color: u32, label: StringKey, look: Look) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .fs_xs()
            .text_color(rgb(look.palette.text2))
            .child(div().w(px(3.)).h(px(9.)).flex_none().bg(rgb(color)))
            .child(t(self.lang, label))
    }
}

impl Render for HelpOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::new(self.theme, self.palette());
        let p = look.palette;
        let window_height = window.viewport_size().height;
        // Two columns, filled row by row.
        let mut groups = help_groups(self.lang, self.single_keys).into_iter();
        let mut rows = Vec::new();
        while let Some(left) = groups.next() {
            rows.push(
                div()
                    .flex()
                    .items_start()
                    .gap(px(34.))
                    .child(self.group(left, look))
                    .children(groups.next().map(|right| self.group(right, look))),
            );
        }
        scrim("help-overlay", 56.)
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                this.closed = true;
                cx.notify();
                cx.propagate();
            }))
            .child(
                card("help-card", 660., look)
                    .max_h(window_height - px(96.))
                    .overflow_y_scroll()
                    .px(px(25.))
                    .py(px(22.))
                    .child(self.title(look))
                    .when(!self.single_keys, |el| {
                        el.child(
                            div()
                                .mt(px(10.))
                                .fs_sm()
                                .text_color(rgb(p.text2))
                                .child(t(self.lang, StringKey::HelpSingleKeysOff)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap(px(4.))
                            .mt(px(16.))
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .gap_x(px(34.))
                            .gap_y(px(4.))
                            .mt(px(6.))
                            .child(self.legend_row(p.accent, StringKey::HelpPrio5, look))
                            .child(self.legend_row(p.text, StringKey::HelpPrio4, look)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mt(px(14.))
                            .italic()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(t(self.lang, StringKey::HelpSignoff)),
                    ),
            )
    }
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
            .find(|row| row.label == t(Language::En, StringKey::HelpNewMail))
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
