//! The row data types and row widgets of the mail list, split from
//! `inbox_list.rs` to keep every file well under 800 lines: the row model
//! (`MailRowData`, `SentEcho`, `MailboxCounts`, `Density`), the main row
//! renderer, the optimistic sent-echo renderer and the shared
//! quick-action/chip widgets. The list view itself lives in `inbox_list.rs`.

use crate::calendar_ui::day_and_time;
use crate::corners::Corners as _;
use crate::lists::inbox_list::InboxActionEvent;
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{Button, ButtonKind};
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::i18n::{StringKey, fmt, format_row_time, t};

use crate::chrome::command_bar::Mbox;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::lists::inbox_list::{InboxList, RowAction};
use crate::lists::{account_badge, priority_tick, selection_bar};
use crate::ui_kit::Look;

/// The row density (`data-density`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Density {
    Comfortable,
    Compact,
}

impl Density {
    /// The space above and below the lines of a row.
    fn padding(self) -> (f32, f32) {
        match self {
            Self::Comfortable => (10., 11.),
            Self::Compact => (6., 7.),
        }
    }
}

/// One mail row (`ThreadListItem`, as far as the list reads it).
#[derive(Clone, Debug, PartialEq)]
pub struct MailRowData {
    pub thread_key: String,
    pub account_id: u64,
    /// The account label; its first character is the badge initial.
    pub account_label: String,
    /// The account color as 24-bit sRGB.
    pub account_color: u32,
    /// The sender (or the recipient in Sent).
    pub sender: String,
    pub subject: String,
    pub date_ms: Option<i64>,
    pub unread: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub ai_priority: Option<u8>,
    pub ai_summary: Option<String>,
    /// The task chip text (with due date), when the thread suggests a task.
    pub task_chip: Option<String>,
    pub draft_chip: bool,
    /// When a snoozed mail returns, or since when it is back.
    pub wake_chip: Option<String>,
}

/// The send state of an optimistic echo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EchoState {
    Sending,
    /// Waits for the time the user chose.
    Planned(i64),
    /// Waits until the mail server can be reached.
    Offline,
    Failed,
    Unknown,
}

/// What the user can do with a mail that waits for its time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlannedAction {
    Edit,
    ChangeTime,
    SendNow,
}

/// A freshly sent mail shown immediately until the server copy arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct SentEcho {
    pub outbox_id: i64,
    pub account_label: String,
    pub account_color: u32,
    pub to_name: String,
    pub subject: String,
    /// The mail server it goes out through.
    pub server: String,
    pub state: EchoState,
}

/// The per-mailbox counts of the tabs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MailboxCounts {
    pub inbox: usize,
    pub sent: usize,
    pub spam: usize,
    pub snoozed: usize,
}

impl InboxList {
    /// A mail that was just sent, until the server's copy arrives.
    pub(crate) fn render_echo(
        &self,
        echo: &SentEcho,
        look: Look,
        entity: &Entity<Self>,
    ) -> AnyElement {
        let palette = look.palette;
        let status = match echo.state {
            EchoState::Sending => t(self.lang, StringKey::EchoSending).to_owned(),
            EchoState::Planned(at) => day_and_time(self.lang, at),
            EchoState::Offline => t(self.lang, StringKey::EchoOffline).to_owned(),
            EchoState::Failed => t(self.lang, StringKey::EchoSendFailed).to_owned(),
            EchoState::Unknown => t(self.lang, StringKey::EchoSendUnknown).to_owned(),
        };
        let waits = matches!(echo.state, EchoState::Planned(_) | EchoState::Offline);
        let status_color = match echo.state {
            EchoState::Sending | EchoState::Planned(_) | EchoState::Offline => palette.text2,
            EchoState::Failed | EchoState::Unknown => palette.accent,
        };
        let initial: String = echo.account_label.chars().take(1).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .w_full()
            .px(px(18.))
            .py(px(10.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .line_tight()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(account_badge(&initial, echo.account_color, palette))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_md()
                            .text_color(rgb(palette.text2))
                            .child(one_line(fmt(
                                self.lang,
                                StringKey::ToName,
                                &[("name", &echo.to_name)],
                            ))),
                    )
                    .when(waits, |el| {
                        el.child(icon_with_stroke(
                            IconKind::Clock,
                            13.,
                            1.75,
                            rgb(palette.text2),
                        ))
                    })
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .text_color(rgb(status_color))
                            .child(status),
                    ),
            )
            .when(echo.state == EchoState::Unknown, |el| {
                el.child(
                    div()
                        .fs_sm()
                        .text_color(rgb(palette.accent))
                        .child(t(self.lang, StringKey::EchoSendUnknownHint)),
                )
            })
            .when(echo.state == EchoState::Offline, |el| {
                el.child(div().fs_sm().text_color(rgb(palette.text2)).child(fmt(
                    self.lang,
                    StringKey::EchoOfflineHint,
                    &[("server", &echo.server)],
                )))
            })
            .when(!echo.subject.trim().is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .fs_sm()
                        .text_color(rgb(palette.text3))
                        .child(one_line(echo.subject.clone())),
                )
            })
            .when(echo.state == EchoState::Unknown, |el| {
                let outbox_id = echo.outbox_id;
                let button = |id: &'static str, label, arrived| {
                    let entity = entity.clone();
                    Button::new(look, ButtonKind::Quiet, id, t(self.lang, label)).on_click(
                        move |_, cx| {
                            entity.update(cx, |_, cx| {
                                cx.emit(InboxActionEvent::Settle { outbox_id, arrived });
                            });
                        },
                    )
                };
                el.child(
                    div()
                        .id(("echo-settle", outbox_id.unsigned_abs()))
                        .flex()
                        .gap(px(6.))
                        .child(button("echo-arrived", StringKey::EchoArrived, true))
                        .child(button("echo-draft", StringKey::ToastOpenDraft, false)),
                )
            })
            .when(waits, |el| {
                el.child(self.waiting_actions(echo, look, entity))
            })
            .into_any_element()
    }

    fn waiting_actions(&self, echo: &SentEcho, look: Look, entity: &Entity<Self>) -> AnyElement {
        let outbox_id = echo.outbox_id;
        let mut buttons = vec![
            ("edit", StringKey::PlannedEdit, PlannedAction::Edit),
            ("time", StringKey::PlannedChange, PlannedAction::ChangeTime),
            ("now", StringKey::ToastSendNow, PlannedAction::SendNow),
        ];
        if echo.state == EchoState::Offline {
            // No other time helps, and it goes out as soon as it can.
            buttons.truncate(1);
        }
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            // The labels line up with the text above.
            .ml(px(-7.))
            .children(buttons.into_iter().map(|(name, label, action)| {
                let entity = entity.clone();
                let id = format!("planned-{name}-{outbox_id}");
                Button::new(look, ButtonKind::Quiet, id, t(self.lang, label)).on_click(
                    move |_, cx| {
                        entity.update(cx, |_, cx| {
                            cx.emit(InboxActionEvent::Planned { outbox_id, action });
                        });
                    },
                )
            }))
            .into_any_element()
    }

    /// The buttons that appear over a row under the pointer.
    fn row_actions(&self, row: &MailRowData, look: Look, entity: &Entity<Self>) -> AnyElement {
        let palette = look.palette;
        let flag = if row.flagged {
            StringKey::BarUnflag
        } else {
            StringKey::BarFlag
        };
        let actions = [
            (
                RowAction::File,
                IconKind::Archive,
                StringKey::BarArchive,
                "E",
            ),
            (
                RowAction::Snooze,
                IconKind::Clock,
                if self.mbox == Mbox::Snoozed {
                    StringKey::SnoozeAgain
                } else {
                    StringKey::Snooze
                },
                "B",
            ),
            (
                RowAction::Delete,
                IconKind::Trash,
                StringKey::BarDelete,
                "⌫",
            ),
            (RowAction::ToggleFlag, IconKind::Flag, flag, "S"),
        ];
        div()
            .id("mail-row-actions")
            .absolute()
            .top(px(8.))
            .right(px(10.))
            .invisible()
            .group_hover("mail-row", |el| el.visible())
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .border_1()
            .border_color(rgb(palette.border))
            .rounded(look.control())
            .bg(rgb(palette.raised))
            // A button never opens the mail under it.
            .on_click(|_, _, cx: &mut App| cx.stop_propagation())
            .children(
                actions
                    .into_iter()
                    .filter(|(action, ..)| {
                        self.mbox.holds_inbox_mail()
                            || !matches!(action, RowAction::File | RowAction::Snooze)
                    })
                    .map(|(action, kind, label, key)| {
                        let key = (self.single_keys || key == "⌫").then_some(key);
                        let entity = entity.clone();
                        let thread = row.thread_key.clone();
                        look.icon_button(
                            SharedString::from(format!("row-{action:?}")),
                            kind,
                            16.,
                            28.,
                            false,
                        )
                        .tooltip(tooltip_for(t(self.lang, label).to_owned(), key, self.lang))
                        .on_click(move |_, _, cx: &mut App| {
                            cx.stop_propagation();
                            entity.update(cx, |list, cx| {
                                // Over a picked row the button means all of them.
                                let threads = if list.group.contains(&thread) {
                                    list.group.keys()
                                } else {
                                    vec![thread.clone()]
                                };
                                list.emit_row_action(threads, action, cx);
                            });
                        })
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn render_row(
        &self,
        row: &MailRowData,
        entity: &Entity<Self>,
        look: Look,
    ) -> AnyElement {
        let palette = look.palette;
        let selected = self.selected_key.as_deref() == Some(row.thread_key.as_str());
        let picking = !self.group.is_empty();
        let filled = if picking {
            self.group.contains(&row.thread_key)
        } else {
            selected
        };
        let initial: String = row.account_label.chars().take(1).collect();
        let time = format_row_time(self.lang, row.date_ms, self.now);
        let (above, below) = self.density.padding();
        let summary = row
            .ai_summary
            .clone()
            .filter(|_| self.density == Density::Comfortable);
        let weight =
            |unread: f32, seen: f32| gpui::FontWeight(if row.unread { unread } else { seen });
        let has_chips = row.task_chip.is_some() || row.draft_chip || row.wake_chip.is_some();
        let list = entity.clone();
        let key = row.thread_key.clone();

        div()
            .id(SharedString::from(row.thread_key.clone()))
            .debug_selector({
                let key = row.thread_key.clone();
                move || format!("mail-row-{key}")
            })
            .group("mail-row")
            .relative()
            .flex()
            .gap(px(10.))
            .w_full()
            .pt(px(above))
            .pr(px(16.))
            .pb(px(below))
            .pl(px(12.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .map(|el| {
                if filled {
                    el.bg(rgb(palette.selected))
                } else {
                    el.hover(|el| el.bg(rgb(palette.hover)))
                }
            })
            .on_click(move |event: &gpui::ClickEvent, _, cx: &mut App| {
                let keys = event.modifiers();
                list.update(cx, |list, cx| list.click_row(&key, keys, cx));
            })
            .when(selected, |el| el.child(selection_bar(palette)))
            .child(
                div()
                    .flex_none()
                    .w(px(8.))
                    .pt(px(7.))
                    .when(row.unread && !picking, |el| {
                        el.child(
                            div()
                                .size(px(8.))
                                .rounded_full()
                                .bg(rgb(palette.unread))
                                .group_hover("mail-row", |el| el.invisible()),
                        )
                    }),
            )
            .child(self.row_box(&row.thread_key, look, entity))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(priority_tick(row.ai_priority, self.lang, palette))
                            .child(account_badge(&initial, row.account_color, palette))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .fs_md()
                                    .line_tight()
                                    .font_weight(weight(650., 500.))
                                    .text_color(rgb(palette.text))
                                    .child(one_line(row.sender.clone())),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .fs_xs()
                                    .font_weight(weight(600., 400.))
                                    .text_color(rgb(if row.unread {
                                        palette.accent
                                    } else {
                                        palette.text2
                                    }))
                                    .child(time),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .fs_sm()
                                    .line_tight()
                                    .font_weight(weight(600., 400.))
                                    .text_color(rgb(palette.text))
                                    .child(one_line(if row.subject.is_empty() {
                                        "—".to_owned()
                                    } else {
                                        row.subject.clone()
                                    })),
                            )
                            .when(row.flagged, |el| {
                                el.child(icon_with_stroke(
                                    IconKind::Flag,
                                    14.,
                                    2.,
                                    rgb(palette.flag),
                                ))
                            })
                            .when(row.has_attachments, |el| {
                                el.child(icon_with_stroke(
                                    IconKind::Clip,
                                    14.,
                                    2.,
                                    rgb(palette.text3),
                                ))
                            }),
                    )
                    .children(summary.map(|summary| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .fs_sm()
                            .text_color(rgb(palette.text2))
                            .child(icon_with_stroke(
                                IconKind::Sparkle,
                                12.,
                                2.,
                                rgb(palette.accent),
                            ))
                            .child(div().flex_1().min_w_0().child(one_line(summary)))
                    }))
                    .when(has_chips, |el| {
                        el.child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .mt(px(4.))
                                .children(
                                    row.wake_chip.clone().map(|text| {
                                        chip(text, palette.text, palette.accent_subtle)
                                    }),
                                )
                                .children(
                                    row.task_chip.clone().map(|text| {
                                        chip(text, palette.text, palette.accent_subtle)
                                    }),
                                )
                                .when(row.draft_chip, |el| {
                                    let text = t(self.lang, StringKey::ChipDraftReady).to_owned();
                                    el.child(chip(text, palette.ferris, palette.ferris_bg))
                                }),
                        )
                    }),
            )
            .child(self.row_actions(row, look, entity))
            .into_any_element()
    }
}

/// A small label under a mail.
fn chip(text: String, color: u32, fill: u32) -> AnyElement {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(1.))
        .corner(10.)
        .bg(rgb(fill))
        .fs_xs()
        .line_tight()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(color))
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}
