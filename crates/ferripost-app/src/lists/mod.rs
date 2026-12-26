//! Virtualized inbox, waiting and task lists.
//!
//! GPUI's [`uniform_list`] replaces the renderer's windowed rows: only the
//! visible slice of a large mailbox is ever built into elements. Shared row
//! chrome (header, empty state, priority tick, account badge), the inbox
//! filter menu and the key-hints footer live here.

pub mod account_filter;
pub mod filter_controls;
mod inbox_header;
pub mod inbox_list;
pub mod mail_row;
pub(crate) mod row_group;
pub mod task_suggestions;
pub mod tasks_list;
pub mod waiting_list;

pub use account_filter::{AccountFilter, AccountFilterEntry};
pub use inbox_list::InboxList;
pub use mail_row::{Density, EchoState, MailRowData, MailboxCounts, PlannedAction, SentEcho};
pub use tasks_list::{TaskRow, TasksList};
pub use waiting_list::{WaitingList, WaitingRow};

pub use crate::chrome::command_bar::Mbox;

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, Div, IntoElement, SharedString, Stateful, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::sidebar::tooltip_for;
use crate::theme::Palette;

/// The label row above a list, with an optional control on the right.
pub fn list_header(left: &str, right: Option<AnyElement>, palette: &Palette) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .w_full()
        .pt(px(9.))
        .px(px(18.))
        .pb(px(7.))
        .border_b_1()
        .border_color(rgb(palette.border))
        .fs_sm()
        .line_tight()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(palette.text2))
        .child(div().flex_1().child(left.to_owned()))
        .when_some(right, |el, right| el.child(right))
        .into_any_element()
}

/// The frame of a waiting or task row: an accent bar marks the selected one.
pub fn plain_row(id: String, selected: bool, palette: &Palette) -> Stateful<Div> {
    let hover = palette.hover;
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .w_full()
        .px(px(21.))
        .py(px(11.))
        .border_b_1()
        .border_color(rgb(palette.border))
        .cursor_pointer()
        .map(|el| {
            if selected {
                el.bg(rgb(palette.selected)).child(selection_bar(palette))
            } else {
                el.hover(move |el| el.bg(rgb(hover)))
            }
        })
}

/// The accent bar at the left edge of the selected row.
pub fn selection_bar(palette: &Palette) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .w(px(3.))
        .bg(rgb(palette.accent))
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
        .px(px(24.))
        .py(px(48.))
        .text_center()
        .child(
            div()
                .italic()
                .fs_lg()
                .line_tight()
                .text_color(rgb(palette.text2))
                .child(line.to_owned()),
        )
        .child(
            div()
                .mt(px(8.))
                .fs_sm()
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

/// The tick at the start of a row (3 × 13 px), only for the two top ranks.
pub fn priority_tick(
    ai_priority: Option<u8>,
    lang: Language,
    palette: &Palette,
) -> Option<AnyElement> {
    let (color, name) = match tick_tone(ai_priority)? {
        TickTone::Accent => (palette.accent, StringKey::PrioAria5),
        TickTone::Ink => (palette.text, StringKey::PrioAria4),
    };
    Some(
        div()
            .id("priority-tick")
            .flex_none()
            .w(px(3.))
            .h(px(13.))
            .bg(rgb(color))
            .tooltip(tooltip_for(t(lang, name).to_owned(), None, lang))
            .into_any_element(),
    )
}

/// The account badge: a 13 px square in the account color with the initial.
pub fn account_badge(initial: &str, color: u32, palette: &Palette) -> AnyElement {
    div()
        .size(px(13.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(color))
        .border_1()
        .border_color(rgb(mix(color, palette.text, 0.6)))
        .fs_xs()
        .line_height(px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(contrast_on(color)))
        .child(initial.to_owned())
        .into_any_element()
}

/// `share` of the first color, the rest of the second.
pub fn mix(first: u32, second: u32, share: f32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |mixed, shift| {
        let channel = |color: u32| ((color >> shift) & 0xff) as f32;
        let value = channel(first) * share + channel(second) * (1. - share);
        mixed | ((value.round() as u32).min(0xff) << shift)
    })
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
        .debug_selector(|| "key-hints".into())
        .flex_none()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(14.))
        .gap_y(px(4.))
        .w_full()
        .border_t_1()
        .border_color(rgb(palette.border))
        .px(px(18.))
        .py(px(10.))
        .fs_xs()
        .line_tight()
        .text_color(rgb(palette.text2))
        .children(
            footer_hints(kind, single_keys, lang)
                .into_iter()
                .map(|(key, label)| {
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(3.))
                        .whitespace_nowrap()
                        .child(div().text_color(rgb(palette.text)).child(key))
                        .child(label)
                }),
        )
        .into_any_element()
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
