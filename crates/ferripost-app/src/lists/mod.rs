//! Virtualized inbox, waiting and task lists.
//!
//! GPUI's [`uniform_list`] replaces the renderer's windowed rows: only the
//! visible slice of a large mailbox is ever built into elements. Shared row
//! chrome (header, empty state, priority tick, account badge), the inbox
//! filter menu and the key-hints footer live here.

pub mod account_filter;
pub mod inbox_list;
pub mod mail_row;
pub mod tasks_list;
pub mod waiting_list;

pub use account_filter::{AccountFilter, AccountFilterEntry};
pub use inbox_list::InboxList;
pub use mail_row::{Density, EchoState, MailRowData, MailboxCounts, SentEcho};
pub use tasks_list::{TaskRow, TasksList};
pub use waiting_list::{WaitingList, WaitingRow};

pub use crate::chrome::command_bar::Mbox;

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::icons::{IconKind, icon};
use crate::theme::Palette;

/// The list header: a small caps label row
/// with an optional right side, over a hairline border.
pub fn list_header(left: &str, right: Option<AnyElement>, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .px_4()
        .pt_2()
        .pb_1()
        .border_b_1()
        .border_color(rgb(palette.border))
        .fs_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(palette.text3))
        .child(div().flex_1().child(left.to_owned()))
        .when_some(right, |el, right| el.child(right))
        .into_any_element()
}

/// The quiet empty state of a list: an italic
/// serif line over a mono sub line.
pub fn empty_state(line: &str, sub: &str, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .px_6()
        .py_12()
        .child(
            div()
                .italic()
                .fs_lg()
                .text_color(rgb(palette.text2))
                .child(line.to_owned()),
        )
        .child(
            div()
                .mt_2()
                .fs_xs()
                .text_color(rgb(palette.text3))
                .child(sub.to_owned()),
        )
        .into_any_element()
}

/// The 5a rank tick at the start of a row: rank 5 accent (rings), rank 4 ink,
/// everything below silent (`priorityTickTone`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TickTone {
    Accent,
    Ink,
}

pub fn tick_tone(ai_priority: Option<u8>) -> Option<TickTone> {
    match ai_priority {
        Some(5) => Some(TickTone::Accent),
        Some(4) => Some(TickTone::Ink),
        _ => None,
    }
}

/// The tick element itself (3 × 13 px); silent ranks leave an empty slot.
pub fn priority_tick(ai_priority: Option<u8>, palette: &Palette) -> AnyElement {
    div()
        .w(px(3.))
        .h(px(13.))
        .flex_none()
        .when_some(tick_tone(ai_priority), |el, tone| {
            el.bg(rgb(match tone {
                TickTone::Accent => palette.accent,
                TickTone::Ink => palette.text,
            }))
        })
        .into_any_element()
}

/// The account badge: a 13 px square in the account color with the initial.
pub fn account_badge(initial: &str, color: u32, palette: &Palette) -> AnyElement {
    div()
        .w(px(13.))
        .h(px(13.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.))
        .bg(rgb(color))
        .border_1()
        .border_color(rgb(palette.border_strong))
        .fs_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(contrast_on(color)))
        .child(initial.to_owned())
        .into_any_element()
}

/// The text color that contrasts on a colored badge: dark ink on light colors (luminance > 150), paper
/// on dark ones.
pub fn contrast_on(color: u32) -> u32 {
    let r = ((color >> 16) & 0xff) as f32;
    let g = ((color >> 8) & 0xff) as f32;
    let b = (color & 0xff) as f32;
    let luminance = 0.299 * r + 0.587 * g + 0.114 * b;
    if luminance > 150. { 0x17150f } else { 0xf4f1ea }
}

/// The pane of the list column, as far as the
/// key-hints footer reads it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListPaneKind {
    Inbox,
    Waiting,
    Tasks,
    Calendar,
    Chat,
}

/// The key hints of the footer as (key, label) pairs — the pure core of
/// [`key_hints_footer`], unit-tested without GPUI.
pub fn footer_hints(
    kind: ListPaneKind,
    single_keys: bool,
    lang: Language,
) -> Vec<(String, String)> {
    let help_key = if single_keys { "?" } else { "⌘/" };
    let hint = |key: &str, label: StringKey| (key.to_owned(), t(lang, label).to_owned());
    match kind {
        ListPaneKind::Inbox => {
            let mut hints = vec![hint(
                if single_keys { "j/k" } else { "↑/↓" },
                StringKey::KeyMove,
            )];
            if single_keys {
                hints.push(hint("e", StringKey::KeyFile));
            }
            hints.push(hint("⌘D", StringKey::KeyDictate));
            if single_keys {
                hints.push(hint("i", StringKey::KeyNeedsYou));
            }
            hints.push(hint(help_key, StringKey::KeyKeys));
            hints
        }
        ListPaneKind::Waiting | ListPaneKind::Tasks => {
            vec![
                hint("j/k", StringKey::KeyMove),
                hint("?", StringKey::KeyKeys),
            ]
        }
        ListPaneKind::Calendar => vec![
            hint("d/w/m", StringKey::CvKeyView),
            hint("t", StringKey::CvKeyToday),
            hint("n", StringKey::CvKeyNew),
            hint("?", StringKey::KeyKeys),
        ],
        ListPaneKind::Chat => {
            let mut hints = vec![
                hint("j/k", StringKey::KeyMove),
                hint("↵", StringKey::FerrisKeyOpen),
            ];
            if single_keys {
                hints.push(hint("n", StringKey::FerrisKeyNew));
            }
            hints.push(hint(help_key, StringKey::KeyKeys));
            hints
        }
    }
}

/// The key-hints footer of the list column: a quiet
/// mono row over a hairline that lists only the keys that work in the current
/// pane. Single-character hints hide when single keys are off (WCAG 2.1.4);
/// the help key is `?` then and `⌘/` otherwise.
pub fn key_hints_footer(
    kind: ListPaneKind,
    single_keys: bool,
    lang: Language,
    palette: &Palette,
) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_baseline()
        .gap_x_3()
        .gap_y_1()
        .w_full()
        .border_t_1()
        .border_color(rgb(palette.border))
        .px(px(18.))
        .py(px(10.))
        .fs_xs()
        .text_color(rgb(palette.text3))
        .children(
            footer_hints(kind, single_keys, lang)
                .into_iter()
                .map(|(key, label)| {
                    div()
                        .flex()
                        .items_baseline()
                        .gap_1()
                        .child(div().text_color(rgb(palette.text)).child(key))
                        .child(div().child(label))
                        .into_any_element()
                }),
        )
        .into_any_element()
}

impl InboxList {
    /// The inbox filter menu: a FILTER trigger, the
    /// active filter chips with their × and a popover with the priority
    /// legend, the "Show all" radio and the "Needs you" checkbox.
    fn filter_menu(&self, palette: &Palette, entity: &Entity<Self>) -> AnyElement {
        let radius = crate::chrome::control_radius(self.theme);
        let any_active = self.needs_you_only;
        let match_count = self.needs_you_match_count();

        let trigger = div()
            .id("inbox-filter-trigger")
            .debug_selector(|| "inbox-filter-trigger".into())
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(px(radius))
            .cursor_pointer()
            .border_1()
            .border_color(rgb(palette.border))
            .when(any_active, |el| {
                el.bg(rgb(palette.accent_subtle))
                    .text_color(rgb(palette.accent))
            })
            .when(!any_active, |el| {
                el.text_color(rgb(palette.text3))
                    .hover(|el| el.bg(rgb(palette.hover)))
            })
            .on_click({
                let entity = entity.clone();
                move |_, _, cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| {
                        this.filter_menu_open = !this.filter_menu_open;
                        cx.notify();
                    });
                }
            })
            .child(icon(IconKind::Alert, 14., rgb(palette.text3)))
            .child(
                div()
                    .fs_xs()
                    .child(t(self.lang, StringKey::NeedsYouFilterLabel)),
            );

        // The active filter chips (× removes) or the quiet "all" note.
        let chips: AnyElement = if any_active {
            div()
                .id("inbox-filter-chip-needsyou")
                .debug_selector(|| "inbox-filter-chip-needsyou".into())
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(radius.min(4.)))
                .border_1()
                .border_color(rgb(palette.accent))
                .bg(rgb(palette.accent_subtle))
                .fs_xs()
                .text_color(rgb(palette.accent))
                .cursor_pointer()
                .on_click({
                    let entity = entity.clone();
                    move |_, _, cx: &mut App| {
                        cx.update_entity(&entity, |this, cx| this.set_needs_you(false, cx));
                    }
                })
                .child(format!(
                    "{} · {match_count}",
                    t(self.lang, StringKey::NeedsYou)
                ))
                .child(div().child("×"))
                .into_any_element()
        } else {
            div()
                .fs_xs()
                .text_color(rgb(palette.text3))
                .child(t(self.lang, StringKey::NeedsYouAll))
                .into_any_element()
        };

        let clear = div()
            .id("inbox-filter-clear")
            .fs_xs()
            .text_color(rgb(if any_active {
                palette.accent
            } else {
                palette.text3
            }))
            .when(any_active, |el| {
                el.cursor_pointer().hover(|el| el.underline()).on_click({
                    let entity = entity.clone();
                    move |_, _, cx: &mut App| {
                        cx.update_entity(&entity, |this, cx| this.clear_filters(cx));
                    }
                })
            })
            .child(t(self.lang, StringKey::FilterClearAll));

        let mut col = div()
            .id("inbox-filter-menu")
            .flex()
            .flex_col()
            .w_full()
            .px_3()
            .py_1()
            .gap_1()
            // Clicks inside the menu never reach the list's outside-dismiss.
            .on_click(|_, _, cx: &mut App| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(trigger)
                    .child(chips)
                    .child(div().flex_1())
                    .child(clear),
            );

        if self.filter_menu_open {
            col = col.child(self.filter_popover(palette, entity, match_count));
        }
        col.into_any_element()
    }

    /// The open filter popover (`#inbox-filter-popover`): priority legend,
    /// the "Show all" radio with the total row count and the "Needs you"
    /// checkbox with its unfiltered match count and `I` hint.
    fn filter_popover(
        &self,
        palette: &Palette,
        entity: &Entity<Self>,
        match_count: usize,
    ) -> AnyElement {
        let radius = crate::chrome::control_radius(self.theme);
        let any_active = self.needs_you_only;

        let check_square = |checked: bool| {
            div()
                .w(px(12.))
                .h(px(12.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(rgb(palette.border_strong))
                .rounded(px(radius.min(3.)))
                .when(checked, |el| {
                    el.child(div().w(px(6.)).h(px(6.)).bg(rgb(palette.accent)))
                })
                .into_any_element()
        };

        let option_row = |id: &'static str,
                          checked: bool,
                          label: String,
                          note: Option<String>,
                          count: Option<usize>,
                          hotkey: Option<&'static str>,
                          on_press: Box<dyn Fn(&mut App)>| {
            div()
                .id(SharedString::from(id))
                .debug_selector(move || id.to_owned())
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .px_2()
                .py_1()
                .rounded(px(radius.min(6.)))
                .cursor_pointer()
                .hover(|el| el.bg(rgb(palette.hover)))
                .on_click(move |_, _, cx: &mut App| on_press(cx))
                .child(check_square(checked))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .fs_md()
                        .text_color(rgb(palette.text))
                        .child(label)
                        .when_some(note, |el, note| {
                            el.child(div().fs_xs().text_color(rgb(palette.text3)).child(note))
                        }),
                )
                .when_some(count, |el, count| {
                    el.child(
                        div()
                            .fs_xs()
                            .text_color(rgb(palette.text3))
                            .child(count.to_string()),
                    )
                })
                .when_some(hotkey, |el, hotkey| {
                    el.child(crate::chrome::top_bar::kbd_hint(hotkey, palette, radius))
                })
                .into_any_element()
        };

        let show_all = option_row(
            "inbox-filter-all",
            !any_active,
            t(self.lang, StringKey::FilterShowAll).to_owned(),
            None,
            Some(self.total_row_count()),
            None,
            Box::new({
                let entity = entity.clone();
                move |cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| this.clear_filters(cx));
                }
            }),
        );
        let needs_you = option_row(
            "inbox-filter-needsyou",
            any_active,
            t(self.lang, StringKey::NeedsYou).to_owned(),
            Some(t(self.lang, StringKey::NeedsYouRankNote).to_owned()),
            Some(match_count),
            Some("I"),
            Box::new({
                let entity = entity.clone();
                move |cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| {
                        let next = !this.needs_you_only;
                        this.set_needs_you(next, cx);
                    });
                }
            }),
        );

        div()
            .id("inbox-filter-popover")
            .debug_selector(|| "inbox-filter-popover".into())
            .flex()
            .flex_col()
            .w_full()
            .mt_1()
            .p_1()
            .gap_1()
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.raised))
            .shadow_sm()
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .fs_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(palette.text3))
                    .child(t(self.lang, StringKey::FilterSectPriority)),
            )
            .child(show_all)
            .child(needs_you)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_2()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .child(
                        div()
                            .id("inbox-filter-clear-all")
                            .fs_xs()
                            .when(any_active, |el| {
                                el.text_color(rgb(palette.accent))
                                    .cursor_pointer()
                                    .on_click({
                                        let entity = entity.clone();
                                        move |_, _, cx: &mut App| {
                                            cx.update_entity(&entity, |this, cx| {
                                                this.clear_filters(cx)
                                            });
                                        }
                                    })
                            })
                            .when(!any_active, |el| el.text_color(rgb(palette.text3)))
                            .child(t(self.lang, StringKey::FilterClearAll)),
                    )
                    .child(div().flex_1())
                    .child(div().fs_xs().text_color(rgb(palette.text3)).child("ESC")),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_footer_lists_only_working_keys() {
        let hints = footer_hints(ListPaneKind::Inbox, true, Language::En);
        let keys: Vec<&str> = hints.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["j/k", "e", "⌘D", "i", "?"]);
        // Single keys off: the character hints hide, ⌘ chords stay, and the
        // help key becomes ⌘/.
        let hints = footer_hints(ListPaneKind::Inbox, false, Language::En);
        let keys: Vec<&str> = hints.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["↑/↓", "⌘D", "⌘/"]);
    }

    #[test]
    fn other_panes_list_their_own_keys() {
        let hints = footer_hints(ListPaneKind::Waiting, true, Language::En);
        let keys: Vec<&str> = hints.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["j/k", "?"]);
        let hints = footer_hints(ListPaneKind::Calendar, true, Language::En);
        let keys: Vec<&str> = hints.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["d/w/m", "t", "n", "?"]);
        let hints = footer_hints(ListPaneKind::Chat, false, Language::En);
        let keys: Vec<&str> = hints.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["j/k", "↵", "⌘/"]);
    }

    #[test]
    fn contrast_on_picks_readable_ink() {
        assert_eq!(contrast_on(0xffffff), 0x17150f);
        assert_eq!(contrast_on(0x000000), 0xf4f1ea);
    }
}
