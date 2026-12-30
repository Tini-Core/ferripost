//! Several mails selected at once, and the bar that acts on them.
//!
//! The open mail and the group are separate: the arrows and `j`/`k` move
//! through the list without changing the group, a plain click ends it.

use std::collections::HashSet;

use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, IntoElement, Modifiers, div, prelude::*, px, rgb,
};

use crate::chrome::command_bar::Mbox;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::IconKind;
use crate::lists::MailRowData;
use crate::lists::inbox_list::{InboxActionEvent, InboxList, RowAction};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// The threads the user picked, by key.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RowGroup {
    keys: HashSet<String>,
    /// What was picked before the current range.
    base: HashSet<String>,
    /// Where a range starts and where it ends now.
    range: Option<(String, String)>,
}

impl RowGroup {
    pub(crate) fn of(keys: impl IntoIterator<Item = String>) -> Self {
        let keys: HashSet<String> = keys.into_iter().collect();
        Self {
            base: keys.clone(),
            keys,
            range: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        self.keys.iter().cloned().collect()
    }

    /// Lets go of threads that left the mailbox.
    pub(crate) fn remove(&mut self, gone: &HashSet<String>) {
        self.keys.retain(|key| !gone.contains(key));
        self.base.retain(|key| !gone.contains(key));
    }

    /// Picks a thread or lets go of it. The next range starts here.
    fn toggle(&mut self, key: &str) {
        if !self.keys.remove(key) {
            self.keys.insert(key.to_owned());
        }
        self.base.clone_from(&self.keys);
        self.range = Some((key.to_owned(), key.to_owned()));
    }

    /// Picks everything between the start of the range and `key`. The range
    /// replaces the one before, so it can shrink again. `open` is where a
    /// first range starts.
    fn extend_to(&mut self, key: &str, open: Option<&str>, rows: &[MailRowData]) {
        let index = |key: &str| rows.iter().position(|row| row.thread_key == key);
        let Some(to) = index(key) else {
            return;
        };
        let start = self.range.as_ref().map(|(start, _)| start.as_str());
        // The start may have left the list since.
        let from = [start, open].into_iter().flatten().find_map(index);
        let from = from.unwrap_or(to);
        self.range = Some((rows[from].thread_key.clone(), key.to_owned()));
        self.keys.clone_from(&self.base);
        let span = &rows[from.min(to)..=from.max(to)];
        self.keys
            .extend(span.iter().map(|row| row.thread_key.clone()));
    }
}

impl InboxList {
    /// What an action works on: the group, or else the open thread.
    pub(crate) fn targets(&self) -> Vec<String> {
        if self.group.is_empty() {
            self.selected_key.iter().cloned().collect()
        } else {
            self.group.keys()
        }
    }

    pub(crate) fn set_group(&mut self, group: RowGroup, cx: &mut Context<Self>) {
        if self.group != group {
            self.group = group;
            cx.notify();
        }
    }

    pub(crate) fn clear_group(&mut self, cx: &mut Context<Self>) {
        self.set_group(RowGroup::default(), cx);
    }

    /// Picks every mail the list has loaded.
    pub(crate) fn group_all(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows.iter().map(|row| row.thread_key.clone());
        self.set_group(RowGroup::of(rows), cx);
    }

    pub(crate) fn toggle_in_group(&mut self, key: &str, cx: &mut Context<Self>) {
        self.group.toggle(key);
        cx.notify();
    }

    /// Moves the end of the range by `step` rows, from the open mail at first.
    pub(crate) fn extend_group(&mut self, step: isize, cx: &mut Context<Self>) {
        let end = self.group.range.as_ref().map(|(_, end)| end);
        let index = |key: &String| self.rows.iter().position(|row| row.thread_key == *key);
        let from = [end, self.selected_key.as_ref()];
        let Some(from) = from.into_iter().flatten().find_map(index) else {
            return;
        };
        let to = from.saturating_add_signed(step).min(self.rows.len() - 1);
        self.reveal_row(to);
        let key = self.rows[to].thread_key.clone();
        self.extend_group_to(&key, cx);
    }

    fn extend_group_to(&mut self, key: &str, cx: &mut Context<Self>) {
        let rows = self.rows.clone();
        self.group
            .extend_to(key, self.selected_key.as_deref(), &rows);
        cx.notify();
    }

    /// A click on a row opens it, with ⌘ or ⇧ it picks the row as in Finder.
    pub(super) fn click_row(&mut self, key: &str, keys: Modifiers, cx: &mut Context<Self>) {
        if keys.shift {
            self.extend_group_to(key, cx);
        } else if keys.secondary(cx) {
            // The open mail is part of what is picked first.
            let open = self.selected_key.clone().filter(|open| open != key);
            if let Some(open) = open.filter(|_| self.group.is_empty()) {
                self.group.toggle(&open);
            }
            self.toggle_in_group(key, cx);
        } else {
            self.clear_group(cx);
            self.select(key.to_owned(), cx);
        }
    }

    /// The box at the left edge of a row. It takes the place of the unread
    /// dot under the pointer and while a group is picked.
    pub(super) fn row_box(&self, key: &str, look: Look, entity: &Entity<Self>) -> AnyElement {
        let entity = entity.clone();
        let selector = format!("row-box-{key}");
        let key = key.to_owned();
        let picking = !self.group.is_empty();
        div()
            .id("row-box")
            .debug_selector(move || selector)
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(28.))
            .pt(px(14.))
            .pl(px(9.))
            .child(
                look.check_box(self.group.contains(&key))
                    .when(!self.group.contains(&key), |el| {
                        el.bg(rgb(look.palette.content))
                    })
                    .when(!picking, |el| {
                        el.invisible().group_hover("mail-row", |el| el.visible())
                    }),
            )
            .on_click(move |event: &ClickEvent, _, cx: &mut App| {
                cx.stop_propagation();
                let shift = event.modifiers().shift;
                entity.update(cx, |list, cx| {
                    if shift {
                        list.extend_group_to(&key, cx);
                    } else {
                        list.toggle_in_group(&key, cx);
                    }
                });
            })
            .into_any_element()
    }

    /// The bar under the list while a group is picked. It is below the rows,
    /// so none of them moves away from the pointer.
    pub(super) fn group_bar(&self, look: Look, entity: &Entity<Self>) -> Option<AnyElement> {
        if self.group.is_empty() {
            return None;
        }
        let palette = look.palette;
        let on_list = |change: fn(&mut Self, &mut Context<Self>)| {
            let entity = entity.clone();
            move |_: &ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                entity.update(cx, change);
            }
        };
        let actions = match self.mbox {
            Mbox::Inbox => &[
                RowAction::File,
                RowAction::Snooze,
                RowAction::Move,
                RowAction::Delete,
                RowAction::Spam,
                RowAction::ToggleRead,
                RowAction::ToggleFlag,
            ][..],
            Mbox::Snoozed => &[
                RowAction::Wake,
                RowAction::Snooze,
                RowAction::File,
                RowAction::Move,
                RowAction::Delete,
                RowAction::ToggleRead,
                RowAction::ToggleFlag,
            ],
            Mbox::Sent => &[
                RowAction::Move,
                RowAction::Delete,
                RowAction::ToggleRead,
                RowAction::ToggleFlag,
            ],
            Mbox::Spam => &[
                RowAction::NotSpam,
                RowAction::Move,
                RowAction::Delete,
                RowAction::ToggleRead,
                RowAction::ToggleFlag,
            ],
        };
        let button = |action: RowAction| {
            let (icon, label, key) = match action {
                RowAction::File => (IconKind::Archive, StringKey::BarArchive, Some("E")),
                RowAction::Snooze if self.mbox == Mbox::Snoozed => {
                    (IconKind::Clock, StringKey::SnoozeAgain, Some("B"))
                }
                RowAction::Snooze => (IconKind::Clock, StringKey::Snooze, Some("B")),
                RowAction::Wake => (IconKind::Inbox, StringKey::SnoozeWakeNow, None),
                RowAction::Move => (IconKind::Folder, StringKey::Move, Some("O")),
                RowAction::Delete => (IconKind::Trash, StringKey::BarDelete, Some("⌫")),
                RowAction::Spam => (IconKind::Junk, StringKey::BarJunk, None),
                RowAction::NotSpam => (IconKind::NotJunk, StringKey::BarNotJunk, None),
                RowAction::ToggleRead => (IconKind::Unread, StringKey::HelpToggleRead, Some("U")),
                RowAction::ToggleFlag => (IconKind::Flag, StringKey::HelpFlag, Some("S")),
            };
            let key = key.filter(|key| self.single_keys || *key == "⌫");
            let entity = entity.clone();
            let id = format!("group-{action:?}");
            let selector = id.clone();
            look.icon_button(gpui::SharedString::from(id), icon, 16., 28., false)
                .debug_selector(move || selector)
                .tooltip(tooltip_for(t(self.lang, label).to_owned(), key, self.lang))
                .on_click(move |_, _, cx| {
                    entity.update(cx, |list, cx| {
                        let thread_keys = list.group.keys();
                        list.emit_row_action(thread_keys, action, cx);
                    });
                })
        };
        let senders = if self.group.len() == 1 {
            StringKey::GroupSender
        } else {
            StringKey::GroupSenders
        };
        let count = self.group.len().to_string();
        Some(
            div()
                .id("group-bar")
                .debug_selector(|| "group-bar".into())
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pt(px(8.))
                .pb(px(8.))
                .pl(px(10.))
                .pr(px(12.))
                .border_t_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.raised))
                .on_click(|_, _, cx: &mut App| cx.stop_propagation())
                .child(
                    // In a narrow list the buttons go below the number.
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            look.icon_button("group-clear", IconKind::X, 14., 28., false)
                                .debug_selector(|| "group-clear".into())
                                .tooltip(tooltip_for(
                                    t(self.lang, StringKey::GroupClear).to_owned(),
                                    Some("Esc"),
                                    self.lang,
                                ))
                                .on_click(on_list(Self::clear_group)),
                        )
                        .child(
                            div()
                                .flex_auto()
                                .fs_sm()
                                .line_tight()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.text))
                                .whitespace_nowrap()
                                .child(fmt(self.lang, StringKey::GroupCount, &[("n", &count)])),
                        )
                        .child(
                            div()
                                .debug_selector(|| "group-actions".into())
                                .flex()
                                .flex_none()
                                .gap(px(2.))
                                .children(actions.iter().copied().map(button)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .pl(px(30.))
                        .child(
                            look.text_button("group-all", t(self.lang, StringKey::GroupAll))
                                .on_click(on_list(Self::group_all)),
                        )
                        // All sent mail has the same sender.
                        .when(self.mbox != Mbox::Sent, |el| {
                            el.child(
                                look.text_button("group-senders", t(self.lang, senders))
                                    .on_click(on_list(|_, cx| {
                                        cx.emit(InboxActionEvent::GroupSenders);
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "row_group_tests.rs"]
mod tests;
