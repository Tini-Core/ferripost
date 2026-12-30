//! The virtualized inbox list.
//!
//! Only the rows in view are built, so a mailbox can be as long as it likes.
//! Rows are as high as their content: some have a summary, some have chips.
//!
//! Row actions, pagination and the inbox filters emit [`InboxActionEvent`];
//! reload and thread selection stay on the original [`InboxEvent`] so existing
//! subscribers keep compiling unchanged.

use std::sync::Arc;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, ListAlignment, ListOffset, ListState, Render,
    Window, div, list, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::command_bar::Mbox;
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

/// What can be done with one or several threads, from the hover quick actions,
/// the bar of a group or the mail keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowAction {
    File,
    Snooze,
    /// Bring snoozed mail back to the inbox now.
    Wake,
    /// Into a folder that the user is asked for.
    Move,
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
    pub(super) refreshing: Option<gpui::Task<()>>,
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

    fn account_hotkey<A, const DIGIT: usize>(
        &mut self,
        _: &A,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_account_hotkey(DIGIT, cx);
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
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey0, 0>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey1, 1>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey2, 2>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey3, 3>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey4, 4>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey5, 5>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey6, 6>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey7, 7>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey8, 8>))
            .on_action(cx.listener(Self::account_hotkey::<AccountHotkey9, 9>))
            .child(self.controls(look, &entity))
            .child(div().flex_1().min_h_0().child(rows))
            .children(self.group_bar(look, &entity))
    }
}

#[cfg(test)]
#[path = "inbox_list_tests.rs"]
mod tests;
