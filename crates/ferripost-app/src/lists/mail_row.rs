//! The row data types and row widgets of the mail list, split from
//! `inbox_list.rs` to keep every file well under 800 lines: the row model
//! (`MailRowData`, `SentEcho`, `MailboxCounts`, `Density`), the main row
//! renderer, the optimistic sent-echo renderer and the shared
//! quick-action/chip widgets. The list view itself lives in `inbox_list.rs`.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::i18n::{StringKey, fmt, format_row_time, t};

use crate::chrome::command_bar::Mbox;
use crate::icons::{IconKind, icon};
use crate::lists::account_badge;
use crate::lists::inbox_list::{InboxList, RowAction};
use crate::lists::priority_tick;
use crate::theme::Palette;

/// The row density (`data-density`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Density {
    Comfortable,
    Compact,
}

impl Density {
    /// The fixed row height `uniform_list` lays out with.
    pub fn row_height(self) -> f32 {
        match self {
            Self::Comfortable => 76.,
            Self::Compact => 48.,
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
}

/// The send state of an optimistic echo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EchoState {
    Sending,
    Failed,
    Unknown,
}

/// A freshly sent mail shown immediately until the server copy arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct SentEcho {
    pub outbox_id: u64,
    pub account_label: String,
    pub account_color: u32,
    pub to_name: String,
    pub subject: String,
    pub state: EchoState,
}

/// The per-mailbox counts of the tabs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MailboxCounts {
    pub inbox: usize,
    pub sent: usize,
    pub spam: usize,
}

impl InboxList {
    /// The optimistic sent echo row: badge, recipient, send state and subject.
    pub(crate) fn render_echo(&self, echo: &SentEcho, palette: &Palette) -> AnyElement {
        let status = match echo.state {
            EchoState::Sending => t(self.lang, StringKey::EchoSending).to_owned(),
            EchoState::Failed => t(self.lang, StringKey::EchoSendFailed).to_owned(),
            EchoState::Unknown => t(self.lang, StringKey::EchoSendUnknown).to_owned(),
        };
        let status_color = if echo.state == EchoState::Sending {
            palette.text3
        } else {
            palette.accent
        };
        let initial: String = echo.account_label.chars().take(1).collect();
        div()
            .flex()
            .flex_col()
            .justify_center()
            .gap_1()
            .w_full()
            .h(px(self.density.row_height()))
            .px_4()
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(account_badge(&initial, echo.account_color, palette))
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .fs_md()
                            .text_color(rgb(palette.text2))
                            .child(fmt(
                                self.lang,
                                StringKey::MailHeadTo,
                                &[("name", &echo.to_name)],
                            )),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .flex_none()
                            .fs_xs()
                            .text_color(rgb(status_color))
                            .child(status),
                    ),
            )
            .when(echo.state == EchoState::Unknown, |el| {
                el.child(
                    div()
                        .fs_xs()
                        .text_color(rgb(palette.accent))
                        .child(t(self.lang, StringKey::EchoSendUnknownHint)),
                )
            })
            .when(!echo.subject.trim().is_empty(), |el| {
                el.child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .fs_xs()
                        .text_color(rgb(palette.text3))
                        .child(echo.subject.clone()),
                )
            })
            .into_any_element()
    }
}

/// One hover quick-action icon button.
pub(crate) fn quick_action(
    kind: IconKind,
    name: &str,
    palette: &Palette,
    radius: f32,
    on_press: impl Fn(&mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("quick-{name}")))
        .w(px(24.))
        .h(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(palette.raised)))
        .on_click(move |_, _, cx: &mut App| on_press(cx))
        .child(icon(kind, 16., rgb(palette.text3)))
        .into_any_element()
}

/// A small chip (`mail-chip`): task chips in accent subtle, the draft chip
/// quieter.
pub(crate) fn chip_view(text: &str, palette: &Palette, radius: f32, draft: bool) -> AnyElement {
    div()
        .flex_none()
        .px_1()
        .py_0()
        .rounded(px(radius.min(4.)))
        .border_1()
        .border_color(rgb(if draft {
            palette.border
        } else {
            palette.accent
        }))
        .bg(rgb(if draft {
            palette.raised
        } else {
            palette.accent_subtle
        }))
        .fs_xs()
        .text_color(rgb(if draft { palette.text3 } else { palette.accent }))
        .whitespace_nowrap()
        .child(text.to_owned())
        .into_any_element()
}

impl InboxList {
    pub(crate) fn render_row(
        &self,
        row: &MailRowData,
        entity: &Entity<Self>,
        palette: &Palette,
    ) -> AnyElement {
        let selected = self.selected_key.as_deref() == Some(row.thread_key.as_str());
        let radius = crate::chrome::control_radius(self.theme);
        let initial: String = row.account_label.chars().take(1).collect();
        let time = format_row_time(self.lang, row.date_ms, self.now);
        let compact = self.density == Density::Compact;
        let thread_key = row.thread_key.clone();

        // Hover quick actions (Archive/Delete/Flag); the archive action only
        // exists in the inbox mailbox. They emit the row action for the shell
        // and stop propagation so the row itself is not selected.
        let mut quick_actions = div()
            .id("mail-row-actions")
            .flex()
            .items_center()
            .gap_1()
            .flex_none()
            .opacity(0.)
            .group_hover("mail-row", |el| el.opacity(1.))
            .on_click(|_, _, cx: &mut App| cx.stop_propagation());
        if self.mbox == Mbox::Inbox {
            quick_actions = quick_actions.child(quick_action(
                IconKind::Archive,
                "archive",
                palette,
                radius,
                {
                    let entity = entity.clone();
                    let thread_key = thread_key.clone();
                    move |cx: &mut App| {
                        cx.update_entity(&entity, |this, cx| {
                            this.emit_row_action(thread_key.clone(), RowAction::File, cx);
                        });
                    }
                },
            ));
        }
        quick_actions = quick_actions
            .child(quick_action(IconKind::Trash, "delete", palette, radius, {
                let entity = entity.clone();
                let thread_key = thread_key.clone();
                move |cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| {
                        this.emit_row_action(thread_key.clone(), RowAction::Delete, cx);
                    });
                }
            }))
            .child(quick_action(IconKind::Flag, "flag", palette, radius, {
                let entity = entity.clone();
                let thread_key = thread_key.clone();
                move |cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| {
                        this.emit_row_action(thread_key.clone(), RowAction::ToggleFlag, cx);
                    });
                }
            }));

        let entity_click = entity.clone();
        let key_click = thread_key.clone();
        div()
            .id("mail-row")
            .group("mail-row")
            .relative()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(self.density.row_height()))
            .pl_3()
            .pr_2()
            .border_b_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(palette.selected)))
            .when(!selected, |el| el.hover(|el| el.bg(rgb(palette.hover))))
            .on_click(move |_, _, cx: &mut App| {
                cx.update_entity(&entity_click, |this, cx| {
                    this.select(key_click.clone(), cx);
                });
            })
            // The 3 px left accent bar when selected.
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .bottom(px(0.))
                        .w(px(3.))
                        .bg(rgb(palette.accent)),
                )
            })
            // Unread dot slot.
            .child(
                div()
                    .w(px(8.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .when(row.unread, |el| {
                        el.child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded_full()
                                .bg(rgb(palette.unread)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_1()
                    .flex_1()
                    .min_w(px(0.))
                    // Line 1: tick, badge, sender, time.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(priority_tick(row.ai_priority, palette))
                            .child(account_badge(&initial, row.account_color, palette))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .fs_md()
                                    .when(row.unread, |el| {
                                        el.font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.text))
                                    })
                                    .when(!row.unread, |el| el.text_color(rgb(palette.text2)))
                                    .child(row.sender.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .fs_xs()
                                    .text_color(rgb(palette.text3))
                                    .child(time),
                            ),
                    )
                    // Line 2: subject, flag, clip.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .fs_md()
                                    .text_color(rgb(palette.text2))
                                    .child(if row.subject.is_empty() {
                                        "—".to_owned()
                                    } else {
                                        row.subject.clone()
                                    }),
                            )
                            .when(row.flagged, |el| {
                                el.child(icon(IconKind::Flag, 14., rgb(palette.flag)))
                            })
                            .when(row.has_attachments, |el| {
                                el.child(icon(IconKind::Clip, 14., rgb(palette.text3)))
                            }),
                    )
                    // Line 3 (Comfortable only): the AI sparkle summary.
                    .when(!compact, |el| {
                        el.when_some(row.ai_summary.clone(), |el, summary| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(icon(IconKind::Sparkle, 12., rgb(palette.ferris)))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .fs_xs()
                                            .text_color(rgb(palette.text3))
                                            .child(summary),
                                    ),
                            )
                        })
                    })
                    // Chips: task and draft.
                    .when(row.task_chip.is_some() || row.draft_chip, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .when_some(row.task_chip.clone(), |el, chip| {
                                    el.child(chip_view(&chip, palette, radius, false))
                                })
                                .when(row.draft_chip, |el| {
                                    el.child(chip_view(
                                        t(self.lang, StringKey::ChipDraftReady),
                                        palette,
                                        radius,
                                        true,
                                    ))
                                }),
                        )
                    }),
            )
            .child(quick_actions)
            .into_any_element()
    }
}
