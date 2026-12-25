//! The virtualized inbox list.
//!
//! Only the rows in view are built, so a mailbox can be as long as it likes.
//! Rows are as high as their content: some have a summary, some have chips.
//!
//! Row actions, pagination and the inbox filters emit [`InboxActionEvent`];
//! reload and thread selection stay on the original [`InboxEvent`] so existing
//! subscribers keep compiling unchanged.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, Entity, FocusHandle, IntoElement,
    ListAlignment, ListOffset, ListState, Render, SharedString, Window, div, list, prelude::*, px,
    rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::chrome::command_bar::Mbox;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke, turned_icon};
use crate::keyboard::{
    AccountHotkey, AccountHotkey0, AccountHotkey1, AccountHotkey2, AccountHotkey3, AccountHotkey4,
    AccountHotkey5, AccountHotkey6, AccountHotkey7, AccountHotkey8, AccountHotkey9, ArchiveMail,
    DeleteMail, ToggleFlag, ToggleNeedsYou, account_filter_for_hotkey,
};
use crate::lists::account_filter::{AccountFilter, AccountFilterEvent};
use crate::lists::empty_state;
use crate::lists::mail_row::{Density, MailRowData, MailboxCounts, PlannedAction, SentEcho};
use crate::lists::row_group::RowGroup;
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;

/// How long the refresh arrows turn after a click.
const REFRESH_SPIN: Duration = Duration::from_millis(2500);

/// What can be done with one or several threads, from the hover quick actions,
/// the bar of a group or the mail keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowAction {
    File,
    Snooze,
    /// Bring snoozed mail back to the inbox now.
    Wake,
    Delete,
    Spam,
    NotSpam,
    ToggleRead,
    ToggleFlag,
}

/// Actions the list emits beyond reload and selection: row actions, the
/// scroll-near-bottom page request and the inbox filter changes. They live on
/// their own enum so the original [`InboxEvent`] subscribers (which match it
/// exhaustively) keep compiling unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum InboxActionEvent {
    /// Do something with these threads.
    RowAction {
        thread_keys: Vec<String>,
        action: RowAction,
    },
    /// Add everything from the senders of the picked mails, or of the open one.
    GroupSenders,
    /// The user settles what became of a mail of unknown fate.
    Settle { outbox_id: i64, arrived: bool },
    /// A button of a mail that waits for its time.
    Planned {
        outbox_id: i64,
        action: PlannedAction,
    },
    /// The list was scrolled near the bottom: load the next page.
    LoadMore,
    /// The "Needs you" inbox filter was toggled.
    FilterNeedsYou(bool),
    /// All inbox filters were cleared.
    ClearFilters,
}

/// The inbox list view.
pub struct InboxList {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub mbox: Mbox,
    pub density: Density,
    pub single_keys: bool,
    pub rows: Arc<Vec<MailRowData>>,
    pub echoes: Arc<Vec<SentEcho>>,
    pub selected_key: Option<String>,
    /// Several mails picked at once.
    pub(crate) group: RowGroup,
    pub account_filter: AccountFilter,
    pub counts: MailboxCounts,
    /// The header label of the current location.
    pub location_label: String,
    /// Folder navigation replaces the account filter and mailbox tabs.
    pub show_folders: bool,
    /// The folder name shown in the header while a folder is open; the
    /// account filter and mailbox tabs hide while it is set.
    pub folder_label: Option<String>,
    pub needs_you_only: bool,
    /// The exact unread count over the unfiltered rows, when the host has
    /// wired it (`app/mailbox.rs`); `None` counts the loaded rows.
    pub unfiltered_unread: Option<usize>,
    /// The exact total row count over the unfiltered rows for the filter
    /// menu; `None` uses the loaded row count.
    pub total_rows: Option<usize>,
    /// The clock for relative row times.
    pub now: DateTime<Local>,
    /// Whether the inbox filter popover is open.
    pub(crate) filter_menu_open: bool,
    /// Whether reaching the last row asks for more mail.
    load_more_armed: bool,
    /// Keeps the arrows turning for a moment after a click.
    refreshing: Option<gpui::Task<()>>,
    /// The rows the row list knows, and what else their height depends on.
    drawn: Arc<Vec<MailRowData>>,
    drawn_with: Option<(Density, usize)>,
    focus: Option<FocusHandle>,
    scroll: ListState,
}

pub(crate) enum InboxEvent {
    Reload,
    Select(String),
    /// Look for new mail on the server.
    Refresh,
}
impl gpui::EventEmitter<InboxEvent> for InboxList {}
impl gpui::EventEmitter<InboxActionEvent> for InboxList {}
impl gpui::EventEmitter<AccountFilterEvent> for InboxList {}

impl InboxList {
    pub(crate) fn move_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let index = self
            .rows
            .iter()
            .position(|row| Some(&row.thread_key) == self.selected_key.as_ref())
            .map_or(0, |i| {
                i.saturating_add_signed(step).min(self.rows.len() - 1)
            });
        self.reveal_row(index);
        self.select(self.rows[index].thread_key.clone(), cx);
    }

    pub(super) fn reveal_row(&self, index: usize) {
        self.scroll.scroll_to_reveal_item(index + self.echoes.len());
    }

    pub(crate) fn select(&mut self, key: String, cx: &mut Context<Self>) {
        self.selected_key = Some(key.clone());
        cx.emit(InboxEvent::Select(key));
        cx.notify();
    }

    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            mbox: Mbox::Inbox,
            density: Density::Comfortable,
            single_keys: true,
            rows: Arc::new(Vec::new()),
            echoes: Arc::new(Vec::new()),
            selected_key: None,
            group: RowGroup::default(),
            account_filter: AccountFilter::default(),
            counts: MailboxCounts::default(),
            location_label: String::new(),
            show_folders: false,
            folder_label: None,
            needs_you_only: false,
            unfiltered_unread: None,
            total_rows: None,
            now: Local::now(),
            filter_menu_open: false,
            load_more_armed: true,
            refreshing: None,
            drawn: Arc::new(Vec::new()),
            drawn_with: None,
            focus: None,
            // Rows a screen further down are ready before they are seen.
            scroll: ListState::new(0, ListAlignment::Top, px(600.)),
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// The combined item count: optimistic echoes above the server rows.
    pub fn item_count(&self) -> usize {
        self.echoes.len() + self.rows.len()
    }

    /// The unread count over the unfiltered rows: the host-provided exact
    /// count when wired, otherwise the loaded rows.
    pub fn unread_count(&self) -> usize {
        self.unfiltered_unread
            .unwrap_or_else(|| self.rows.iter().filter(|row| row.unread).count())
    }

    /// The total row count for the filter menu: the host-provided exact
    /// count when wired, otherwise the loaded rows.
    pub fn total_row_count(&self) -> usize {
        self.total_rows.unwrap_or(self.rows.len())
    }

    /// The rows matching the "Needs you" filter (priority 4+), counted over
    /// the loaded rows for the filter menu (`filterCounts`).
    pub fn needs_you_match_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.ai_priority.is_some_and(|p| p >= 4))
            .count()
    }

    /// Emit a row action for the owning shell.
    pub(crate) fn emit_row_action(
        &mut self,
        thread_keys: Vec<String>,
        action: RowAction,
        cx: &mut Context<Self>,
    ) {
        cx.emit(InboxActionEvent::RowAction {
            thread_keys,
            action,
        });
    }

    /// The row action of a mail key, applied to the group or the open thread.
    fn row_action_on_selection(&mut self, action: RowAction, cx: &mut Context<Self>) {
        self.emit_row_action(self.targets(), action, cx);
    }

    /// Toggle the "Needs you" filter and let the shell reload.
    pub(crate) fn set_needs_you(&mut self, on: bool, cx: &mut Context<Self>) {
        self.needs_you_only = on;
        cx.emit(InboxActionEvent::FilterNeedsYou(on));
        cx.emit(InboxEvent::Reload);
        cx.notify();
    }

    /// Shows another mailbox without its filters.
    pub(super) fn show(&mut self, mbox: Mbox, cx: &mut Context<Self>) {
        self.mbox = mbox;
        self.needs_you_only = false;
        self.filter_menu_open = false;
        cx.emit(InboxEvent::Reload);
        cx.notify();
    }

    /// Clear every inbox filter ("Show all" / "Clear all").
    pub(crate) fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.needs_you_only = false;
        cx.emit(InboxActionEvent::ClearFilters);
        cx.emit(InboxEvent::Reload);
        cx.notify();
    }

    /// Apply an account hotkey (0 = all, 1–9 = the nth account) while the
    /// account menu is open.
    fn apply_account_hotkey(&mut self, digit: usize, cx: &mut Context<Self>) {
        if !self.account_filter.open || !self.account_filter.selectable() {
            return;
        }
        let key = digit.to_string();
        match account_filter_for_hotkey(&key, self.account_filter.accounts.len()) {
            AccountHotkey::All => self.select_account(None, cx),
            AccountHotkey::Account(index) => {
                let id = self.account_filter.accounts.get(index).map(|a| a.id);
                if let Some(id) = id {
                    self.select_account(Some(id), cx);
                }
            }
            AccountHotkey::Other => {}
        }
    }

    /// Select an account filter value, close the menu and emit the change.
    fn select_account(&mut self, account_id: Option<u64>, cx: &mut Context<Self>) {
        self.account_filter.filter = account_id;
        self.account_filter.open = false;
        cx.emit(AccountFilterEvent::Select(account_id));
        cx.notify();
    }

    /// Dismiss the open popovers (outside click or Escape).
    fn dismiss_popovers(&mut self, cx: &mut Context<Self>) -> bool {
        if self.account_filter.open || self.filter_menu_open {
            self.account_filter.open = false;
            self.filter_menu_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Tells the row list which rows changed, so it keeps its place and
    /// measures only what is new.
    fn sync_rows(&mut self) {
        let key = (self.density, Arc::as_ptr(&self.echoes) as usize);
        if self.drawn_with != Some(key) {
            self.drawn_with = Some(key);
            let place = self.scroll.logical_scroll_top();
            self.scroll.reset(self.item_count());
            self.scroll.scroll_to(place);
            self.load_more_armed = true;
        } else if !Arc::ptr_eq(&self.drawn, &self.rows) {
            let same = |(old, new): (&MailRowData, &MailRowData)| old == new;
            let above = self
                .drawn
                .iter()
                .zip(self.rows.iter())
                .take_while(|p| same(*p));
            let above = above.count();
            let rest = (&self.drawn[above..], &self.rows[above..]);
            let below = rest.0.iter().rev().zip(rest.1.iter().rev());
            let below = below.take_while(|p| same(*p)).count();
            let offset = self.echoes.len() + above;
            let place = self.scroll.logical_scroll_top();
            let at_top = place.item_ix == 0 && place.offset_in_item == px(0.);
            self.scroll
                .splice(offset..offset + rest.0.len() - below, rest.1.len() - below);
            // The list keeps the rows on screen in place. At the top the newest
            // mail is what the reader wants to see.
            if at_top {
                self.scroll.scroll_to(ListOffset::default());
            }
            if self.drawn.len() != self.rows.len() {
                self.load_more_armed = true;
            }
        }
        self.drawn = self.rows.clone();
    }

    /// The last row came into view: ask for more, once per visit.
    fn reached_the_end(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.load_more_armed) {
            cx.emit(InboxActionEvent::LoadMore);
        }
    }

    /// Where the mail comes from, the filters and the mailbox tabs. An open
    /// folder and the folder view replace the account filter and the tabs.
    fn controls(&self, look: Look, entity: &Entity<Self>) -> AnyElement {
        let palette = look.palette;
        let unread = self.unread_count();
        let folder_view = self.show_folders || self.folder_label.is_some();
        let title = self
            .folder_label
            .clone()
            .unwrap_or_else(|| self.location_label.clone());
        let refresh = entity.clone();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(14.))
            .px(px(16.))
            .pb(px(10.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .fs_lg()
                            .line_tight()
                            .font_weight(gpui::FontWeight(650.))
                            .child(one_line(title)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .fs_sm()
                            .whitespace_nowrap()
                            .text_color(rgb(palette.text2))
                            .when(unread > 0, |el| {
                                el.child(fmt(
                                    self.lang,
                                    StringKey::FrameUnread,
                                    &[("n", &unread.to_string())],
                                ))
                            }),
                    )
                    .child(
                        div()
                            .id("refresh")
                            .debug_selector(|| "refresh".into())
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(33.))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .rounded(look.small())
                            .bg(rgb(palette.content))
                            .cursor_pointer()
                            .hover(|el| el.bg(rgb(palette.hover)))
                            .tooltip(tooltip_for(
                                t(self.lang, StringKey::RefreshTitle).to_owned(),
                                None,
                                self.lang,
                            ))
                            .on_click(move |_, _, cx| {
                                refresh.update(cx, |list, cx| list.refresh(cx));
                            })
                            .child(self.refresh_icon(palette)),
                    ),
            )
            .when(!folder_view, |el| {
                el.child(self.account_filter.render(self.lang, look, entity))
                    .child(self.mailbox_tabs(palette, entity))
            })
            .when(self.mbox.holds_inbox_mail(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(22.))
                        .when(self.mbox == Mbox::Inbox, |el| {
                            el.child(div().flex_1().child(self.filter_menu(look, entity)))
                        })
                        .children(self.snoozed_toggle(look, entity)),
                )
            })
            .into_any_element()
    }

    fn mailbox_tabs(&self, palette: &Palette, entity: &Entity<Self>) -> AnyElement {
        let tabs = [
            (Mbox::Inbox, StringKey::MboxInbox, self.counts.inbox),
            (Mbox::Sent, StringKey::MboxSent, self.counts.sent),
            (Mbox::Spam, StringKey::MboxSpam, self.counts.spam),
        ];
        div()
            .relative()
            .flex()
            .gap(px(18.))
            // The line under all tabs; the active tab draws over it.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(rgb(palette.border)),
            )
            .children(tabs.map(|(mbox, label, count)| {
                // Snoozed mail is a part of the inbox and has no tab of its own.
                let active =
                    self.mbox == mbox || (mbox == Mbox::Inbox && self.mbox == Mbox::Snoozed);
                let entity = entity.clone();
                let id = format!("tab-{label:?}").to_lowercase();
                let selector = id.clone();
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector)
                    .flex()
                    .items_baseline()
                    .gap(px(4.))
                    .pt(px(4.))
                    .pb(px(8.))
                    .border_b_2()
                    .border_color(if active {
                        gpui::Hsla::from(rgb(palette.accent))
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .fs_md()
                    .line_tight()
                    .font_weight(gpui::FontWeight(if active { 650. } else { 500. }))
                    .text_color(rgb(if active { palette.text } else { palette.text2 }))
                    .hover(|el| el.text_color(rgb(palette.text)))
                    .on_click(move |_, _, cx: &mut App| {
                        entity.update(cx, |this, cx| this.show(mbox, cx));
                    })
                    .child(t(self.lang, label))
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(palette.text2))
                            .child(count.to_string()),
                    )
            }))
            .into_any_element()
    }

    /// Looks for new mail. The turning arrows only answer the click: new mail
    /// arrives on its own.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.emit(InboxEvent::Refresh);
        self.refreshing = Some(cx.spawn(async move |list, cx| {
            cx.background_executor().timer(REFRESH_SPIN).await;
            let _ = list.update(cx, |list, cx| {
                list.refreshing = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_icon(&self, palette: &Palette) -> AnyElement {
        let color = rgb(palette.text2);
        if self.refreshing.is_none() {
            return icon_with_stroke(IconKind::Refresh, 13., 1.5, color).into_any_element();
        }
        div()
            .size(px(13.))
            .with_animation(
                "refresh-spin",
                Animation::new(Duration::from_millis(900)).repeat(),
                move |el, turn| el.child(turned_icon(IconKind::Refresh, 13., 1.5, color, turn)),
            )
            .into_any_element()
    }
}

impl Render for InboxList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let look = Look::new(self.theme, palette);
        let entity = cx.entity();
        self.sync_rows();

        let rows: AnyElement = if self.item_count() == 0 {
            let (line, sub) = if self.mbox == Mbox::Inbox && self.needs_you_only {
                (StringKey::NeedsYouZero, StringKey::NeedsYouZeroSub)
            } else if self.mbox == Mbox::Snoozed {
                (StringKey::SnoozedZero, StringKey::SnoozedZeroSub)
            } else {
                (StringKey::InboxZero, StringKey::InboxZeroSub)
            };
            empty_state(t(self.lang, line), t(self.lang, sub), palette)
        } else {
            list(
                self.scroll.clone(),
                cx.processor(move |this: &mut Self, index: usize, _window, cx| {
                    if index + 1 == this.item_count() {
                        this.reached_the_end(cx);
                    }
                    let echoes = this.echoes.len();
                    if let Some(echo) = this.echoes.get(index) {
                        this.render_echo(echo, look, &cx.entity())
                    } else if let Some(row) = this.rows.get(index - echoes) {
                        this.render_row(row, &cx.entity(), look)
                    } else {
                        div().into_any_element()
                    }
                }),
            )
            .size_full()
            .into_any_element()
        };

        div()
            .debug_selector(|| "inbox-list".into())
            .id("inbox-list-view")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            // Bounded height even when the view is the window root (tests):
            // the virtualized list needs a real viewport to lay out rows.
            .h_full()
            .bg(rgb(palette.pane))
            // Outside click dismisses the open popovers; clicks inside the
            // filter controls stop propagation before reaching this handler.
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_popovers(cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" && this.dismiss_popovers(cx) {
                    cx.stop_propagation();
                } else if this.account_filter.open && this.account_filter.selectable() {
                    let digit = key.parse::<usize>().ok();
                    if let Some(digit) = digit.filter(|_| key.chars().count() == 1) {
                        this.apply_account_hotkey(digit, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &ArchiveMail, _, cx| {
                this.row_action_on_selection(RowAction::File, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteMail, _, cx| {
                this.row_action_on_selection(RowAction::Delete, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFlag, _, cx| {
                this.row_action_on_selection(RowAction::ToggleFlag, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleNeedsYou, _, cx| {
                let next = !this.needs_you_only;
                this.set_needs_you(next, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey0, _, cx| {
                this.apply_account_hotkey(0, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey1, _, cx| {
                this.apply_account_hotkey(1, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey2, _, cx| {
                this.apply_account_hotkey(2, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey3, _, cx| {
                this.apply_account_hotkey(3, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey4, _, cx| {
                this.apply_account_hotkey(4, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey5, _, cx| {
                this.apply_account_hotkey(5, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey6, _, cx| {
                this.apply_account_hotkey(6, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey7, _, cx| {
                this.apply_account_hotkey(7, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey8, _, cx| {
                this.apply_account_hotkey(8, cx);
            }))
            .on_action(cx.listener(|this, _: &AccountHotkey9, _, cx| {
                this.apply_account_hotkey(9, cx);
            }))
            .child(self.controls(look, &entity))
            .child(div().flex_1().min_h_0().child(rows))
            .children(self.group_bar(look, &entity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lists::mail_row::EchoState;
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn synthetic_rows(count: usize) -> Vec<MailRowData> {
        (0..count)
            .map(|i| MailRowData {
                thread_key: format!("thread-{i}"),
                account_id: (i % 3) as u64,
                account_label: format!("Account{}", i % 3),
                account_color: 0xc3b8e0,
                sender: format!("Sender {i} <sender{i}@example.com>"),
                subject: format!("Subject line number {i}"),
                date_ms: Some(1_700_000_000_000 + i as i64 * 60_000),
                unread: i % 2 == 0,
                flagged: i % 7 == 0,
                has_attachments: i % 5 == 0,
                ai_priority: match i % 6 {
                    0 => Some(5),
                    1 => Some(4),
                    _ => None,
                },
                ai_summary: (i % 3 == 0).then(|| format!("AI summary for thread {i}")),
                task_chip: (i % 11 == 0).then(|| format!("Task · due {i}")),
                draft_chip: i % 13 == 0,
                wake_chip: (i % 17 == 0).then(|| "Back since 08:00".to_owned()),
            })
            .collect()
    }

    fn collect_actions(
        view: &Entity<InboxList>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Rc<RefCell<Vec<InboxActionEvent>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &InboxActionEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    #[gpui::test]
    fn inbox_list_virtualizes_a_thousand_rows_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            for density in [Density::Comfortable, Density::Compact] {
                let (view, cx) = cx.add_window_view(|window, cx| {
                    let mut list = InboxList::new(theme, Mode::Light, Language::En).with_focus(cx);
                    list.rows = Arc::new(synthetic_rows(1000));
                    list.location_label = "Inbox".to_owned();
                    list.counts = MailboxCounts {
                        inbox: 1000,
                        sent: 12,
                        spam: 3,
                        snoozed: 1,
                    };
                    list.selected_key = Some("thread-5".to_owned());
                    window.focus(list.focus.as_ref().expect("focus handle"));
                    list
                });
                cx.simulate_resize(size(px(1440.), px(900.)));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("inbox-list").is_some(),
                    "inbox list must render {theme:?} {density:?}"
                );
                assert_eq!(view.read_with(cx, |list, _| list.item_count()), 1000);
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
        }
    }

    #[gpui::test]
    fn new_mail_shows_at_the_top_but_never_moves_a_scrolled_list(cx: &mut TestAppContext) {
        let all = synthetic_rows(100);
        let (view, cx) = cx.add_window_view(|_, _| {
            let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En);
            list.rows = Arc::new(all[10..].to_vec());
            list
        });
        cx.simulate_resize(size(px(400.), px(700.)));
        cx.run_until_parked();
        let arrive = |from: usize, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |list, cx| {
                list.rows = Arc::new(all[from..].to_vec());
                cx.notify();
            });
            cx.run_until_parked();
            view.read_with(cx, |list, _| list.scroll.logical_scroll_top().item_ix)
        };
        assert_eq!(arrive(5, cx), 0);
        view.read_with(cx, |list, _| {
            list.scroll.scroll_to(ListOffset {
                item_ix: 20,
                offset_in_item: px(0.),
            });
        });
        assert_eq!(arrive(0, cx), 25);
    }

    #[gpui::test]
    fn empty_list_shows_the_empty_state(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list = InboxList::new(Theme::Paper, Mode::Dark, Language::De).with_focus(cx);
            list.location_label = "Posteingang".to_owned();
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("inbox-list").is_some());
        assert_eq!(view.read_with(cx, |list, _| list.item_count()), 0);
    }

    #[gpui::test]
    fn sent_echoes_render_above_the_rows(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Dark, Language::En).with_focus(cx);
            list.mbox = Mbox::Sent;
            list.rows = Arc::new(synthetic_rows(3));
            list.echoes = Arc::new(vec![
                SentEcho {
                    outbox_id: 1,
                    account_label: "A".to_owned(),
                    account_color: 0xc3b8e0,
                    to_name: "Ada".to_owned(),
                    subject: "Hello".to_owned(),
                    state: EchoState::Sending,
                },
                SentEcho {
                    outbox_id: 2,
                    account_label: "A".to_owned(),
                    account_color: 0xc3b8e0,
                    to_name: "Bob".to_owned(),
                    subject: String::new(),
                    state: EchoState::Unknown,
                },
            ]);
            list.location_label = "Sent".to_owned();
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("inbox-list").is_some());
        assert_eq!(view.read_with(cx, |list, _| list.item_count()), 5);
    }

    #[gpui::test]
    fn mail_keys_emit_row_actions_for_the_selected_thread(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = Arc::new(synthetic_rows(10));
            list.selected_key = Some("thread-3".to_owned());
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        let (events, _subscription) = collect_actions(&view, cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();

        cx.dispatch_action(ArchiveMail);
        cx.dispatch_action(DeleteMail);
        cx.dispatch_action(ToggleFlag);
        cx.run_until_parked();
        // Only the row actions are asserted; a fully visible short list also
        // fires one LoadMore on first layout.
        let row_actions: Vec<InboxActionEvent> = events
            .borrow()
            .iter()
            .filter(|e| matches!(e, InboxActionEvent::RowAction { .. }))
            .cloned()
            .collect();
        assert_eq!(
            row_actions,
            [
                InboxActionEvent::RowAction {
                    thread_keys: vec!["thread-3".to_owned()],
                    action: RowAction::File,
                },
                InboxActionEvent::RowAction {
                    thread_keys: vec!["thread-3".to_owned()],
                    action: RowAction::Delete,
                },
                InboxActionEvent::RowAction {
                    thread_keys: vec!["thread-3".to_owned()],
                    action: RowAction::ToggleFlag,
                },
            ]
        );
    }

    #[gpui::test]
    fn scrolling_near_the_bottom_emits_load_more_once_per_approach(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = Arc::new(synthetic_rows(40));
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        let (events, _subscription) = collect_actions(&view, cx);
        // A short viewport shows only the first rows: no request.
        cx.simulate_resize(size(px(1440.), px(400.)));
        cx.run_until_parked();
        assert!(events.borrow().is_empty());
        // A tall viewport reaches near the bottom: exactly one request, and
        // re-layouts while still near the bottom do not repeat it.
        cx.simulate_resize(size(px(1440.), px(4000.)));
        cx.run_until_parked();
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|e| matches!(e, InboxActionEvent::LoadMore))
                .count(),
            1
        );
    }

    #[gpui::test]
    fn filter_menu_opens_and_toggles_needs_you(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = Arc::new(synthetic_rows(12));
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        let (events, _subscription) = collect_actions(&view, cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("inbox-filter-trigger").is_some());
        assert!(cx.debug_bounds("inbox-filter-popover").is_none());

        // Open the popover through the view (click simulation needs hit
        // testing; the state transition is what this test pins).
        view.update(cx, |list, cx| {
            list.filter_menu_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("inbox-filter-popover").is_some());
        assert!(cx.debug_bounds("inbox-filter-all").is_some());
        assert!(cx.debug_bounds("inbox-filter-needsyou").is_some());

        // The needs-you checkbox toggles the filter and emits.
        view.update(cx, |list, cx| {
            let next = !list.needs_you_only;
            list.set_needs_you(next, cx);
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |list, _| list.needs_you_only));
        assert!(
            events
                .borrow()
                .contains(&InboxActionEvent::FilterNeedsYou(true))
        );
        assert!(cx.debug_bounds("inbox-filter-chip-needsyou").is_some());

        // Clear all resets and emits.
        view.update(cx, |list, cx| list.clear_filters(cx));
        cx.run_until_parked();
        assert!(!view.read_with(cx, |list, _| list.needs_you_only));
        assert!(events.borrow().contains(&InboxActionEvent::ClearFilters));
    }

    #[gpui::test]
    fn account_filter_opens_selects_and_dismisses_with_clicks(cx: &mut TestAppContext) {
        use crate::lists::account_filter::AccountFilterEntry;
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = Arc::new(synthetic_rows(6));
            list.account_filter.accounts = vec![
                AccountFilterEntry {
                    id: 1,
                    account_name: "Private".to_owned(),
                    email: "p@example.com".to_owned(),
                    color: 0xc3b8e0,
                },
                AccountFilterEntry {
                    id: 2,
                    account_name: "Work".to_owned(),
                    email: "w@example.com".to_owned(),
                    color: 0xb8e0c3,
                },
            ];
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &AccountFilterEvent, _| {
                captured.borrow_mut().push(*event);
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-filter-menu").is_none());

        // The trigger opens the menu.
        let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
        cx.simulate_click(trigger.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |list, _| list.account_filter.open));
        assert!(cx.debug_bounds("account-filter-menu").is_some());

        // A menu row selects the account, closes the menu and emits.
        let row = cx
            .debug_bounds("account-filter-option-2")
            .expect("work row");
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |list, _| {
            assert_eq!(list.account_filter.filter, Some(2));
            assert!(!list.account_filter.open);
        });
        assert_eq!(
            events.borrow().as_slice(),
            [AccountFilterEvent::Select(Some(2))]
        );

        // Reopen, then an outside click dismisses the menu.
        let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
        cx.simulate_click(trigger.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |list, _| list.account_filter.open));
        let refresh = cx.debug_bounds("refresh").expect("refresh");
        cx.simulate_click(refresh.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |list, _| list.account_filter.open));

        // Escape dismisses too.
        let trigger = cx.debug_bounds("account-filter-trigger").expect("trigger");
        cx.simulate_click(trigger.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |list, _| list.account_filter.open));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!view.read_with(cx, |list, _| list.account_filter.open));
    }

    #[gpui::test]
    fn folder_view_hides_the_account_filter_and_tabs(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                InboxList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = Arc::new(synthetic_rows(5));
            list.show_folders = true;
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-filter").is_none());
        assert!(cx.debug_bounds("tab-mboxinbox").is_none());
        // The filter menu still shows in the inbox mailbox.
        assert!(cx.debug_bounds("inbox-filter-trigger").is_some());
        view.update(cx, |list, cx| {
            list.show_folders = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-filter").is_some());
        // An open folder label hides them too.
        view.update(cx, |list, cx| {
            list.folder_label = Some("Projects".to_owned());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("account-filter").is_none());
        assert!(cx.debug_bounds("tab-mboxinbox").is_none());
    }

    #[test]
    fn unread_count_ignores_the_filter_state() {
        let mut list = InboxList::new(Theme::Ferripost, Mode::Light, Language::En);
        list.rows = Arc::new(synthetic_rows(10));
        let unread = list.unread_count();
        assert_eq!(unread, 5);
        list.needs_you_only = true;
        assert_eq!(list.unread_count(), unread);
        // Priority 4+ rows: indices 0, 1, 6, 7 of every six.
        assert_eq!(list.needs_you_match_count(), 4);
        // The host-provided exact counts win when wired.
        list.unfiltered_unread = Some(42);
        list.total_rows = Some(1000);
        assert_eq!(list.unread_count(), 42);
        assert_eq!(list.total_row_count(), 1000);
    }
}
