//! Account selector above the message list.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::keyboard::{AccountHotkey, account_filter_for_hotkey, account_hotkey_for_index};
use crate::lists::filter_controls::{filter_label, filter_popup, funnel_button};
use crate::lists::inbox_list::InboxList;
use crate::theme::Palette;
use crate::ui_kit::Look;

/// Events the account filter emits through the owning list. The filter itself is a plain field of the list, not
/// an entity, so the list re-emits for the shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AccountFilterEvent {
    /// The selected account; `None` is all accounts.
    Select(Option<u64>),
}

/// One account in the filter (`AccountSummary`, as far as the filter reads
/// it).
#[derive(Clone, Debug, PartialEq)]
pub struct AccountFilterEntry {
    pub id: u64,
    pub account_name: String,
    pub email: String,
    /// The account color as 24-bit sRGB.
    pub color: u32,
}

/// The color of the active account, or up to three overlapping colors for all
/// accounts.
fn filter_mark(
    accounts: &[AccountFilterEntry],
    active: Option<&AccountFilterEntry>,
    palette: &Palette,
) -> AnyElement {
    if let Some(account) = active {
        return div()
            .flex_none()
            .size(px(12.))
            .bg(rgb(account.color))
            .into_any_element();
    }
    let colors: Vec<u32> = if accounts.is_empty() {
        vec![palette.border]
    } else {
        accounts.iter().take(3).map(|a| a.color).collect()
    };
    div()
        .flex_none()
        .relative()
        .w(px(18.))
        .h(px(12.))
        .children(colors.into_iter().enumerate().map(|(index, color)| {
            div()
                .absolute()
                .top(px(1.))
                .left(px(index as f32 * 5.))
                .w(px(7.))
                .h(px(10.))
                .bg(rgb(color))
                .border_1()
                .border_color(rgb(palette.content))
        }))
        .into_any_element()
}

/// The account filter control.
#[derive(Clone, Debug, Default)]
pub struct AccountFilter {
    pub accounts: Vec<AccountFilterEntry>,
    pub loading: bool,
    /// The active account filter; `None` is all accounts.
    pub filter: Option<u64>,
    /// Whether the menu is open.
    pub open: bool,
}

impl AccountFilter {
    /// The account the value shows: the active one, or the single account when
    /// there is only one (`displayAccount`).
    pub fn display_account(&self) -> Option<&AccountFilterEntry> {
        let active = self
            .accounts
            .iter()
            .find(|account| Some(account.id) == self.filter);
        active.or(if self.accounts.len() == 1 {
            self.accounts.first()
        } else {
            None
        })
    }

    /// The value label (`activeLabel`).
    pub fn active_label(&self, lang: Language) -> String {
        if self.loading {
            return t(lang, StringKey::MailboxFilterLoading).to_owned();
        }
        if self.accounts.is_empty() {
            return t(lang, StringKey::MailboxFilterNone).to_owned();
        }
        match self.display_account() {
            Some(account) if !account.account_name.is_empty() => account.account_name.clone(),
            Some(account) => account.email.clone(),
            None => t(lang, StringKey::MailboxFilterAll).to_owned(),
        }
    }

    /// Whether the menu can open: loaded and more than one account.
    pub fn selectable(&self) -> bool {
        !self.loading && self.accounts.len() > 1
    }

    /// What a hotkey press in the open menu means for this filter.
    pub fn hotkey(&self, key: &str) -> AccountHotkey {
        account_filter_for_hotkey(key, self.accounts.len())
    }

    pub fn render(&self, lang: Language, look: Look, entity: &Entity<InboxList>) -> AnyElement {
        let palette = look.palette;
        let selectable = self.selectable();
        let toggle = entity.clone();
        div()
            .id("account-filter")
            .debug_selector(|| "account-filter".into())
            .relative()
            .flex()
            .items_center()
            .gap(px(5.))
            .min_h(px(24.))
            .fs_xs()
            .line_tight()
            .font_weight(gpui::FontWeight::MEDIUM)
            // Clicks inside the control never reach the list's
            // outside-click dismiss.
            .on_click(|_, _, cx: &mut App| cx.stop_propagation())
            .child(filter_label(t(lang, StringKey::MailboxFilterLabel), look))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .text_color(rgb(palette.text))
                    .child(filter_mark(&self.accounts, self.display_account(), palette))
                    .child(div().min_w_0().child(one_line(self.active_label(lang)))),
            )
            .child(
                funnel_button(
                    "account-filter-trigger",
                    self.open,
                    self.filter.is_some(),
                    look,
                )
                .when(selectable, |el| {
                    el.on_click(move |_, _, cx: &mut App| {
                        toggle.update(cx, |list, cx| {
                            list.account_filter.open = !list.account_filter.open;
                            cx.notify();
                        });
                    })
                }),
            )
            .when(self.open && selectable, |el| {
                el.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .top(px(28.))
                            .left_0()
                            .child(self.menu(lang, look, entity)),
                    )
                    .with_priority(1),
                )
            })
            .into_any_element()
    }

    fn menu(&self, lang: Language, look: Look, entity: &Entity<InboxList>) -> AnyElement {
        let all = MenuRow {
            account: None,
            title: t(lang, StringKey::MailboxFilterAll).to_owned(),
            subtitle: fmt(
                lang,
                StringKey::MailboxFilterCount,
                &[("n", &self.accounts.len().to_string())],
            ),
            key: Some("0".to_owned()),
        };
        let accounts = self
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| MenuRow {
                account: Some(account),
                title: if account.account_name.is_empty() {
                    account.email.clone()
                } else {
                    account.account_name.clone()
                },
                subtitle: account.email.clone(),
                key: account_hotkey_for_index(index).map(|key| key.to_string()),
            });
        filter_popup("account-filter-menu", 292., look)
            .children(
                std::iter::once(all)
                    .chain(accounts)
                    .map(|row| self.menu_row(row, look, entity)),
            )
            .into_any_element()
    }

    /// One choice: mark, name over address, key and check mark.
    fn menu_row(&self, row: MenuRow, look: Look, entity: &Entity<InboxList>) -> AnyElement {
        let palette = look.palette;
        let account_id = row.account.map(|account| account.id);
        let checked = self.filter == account_id;
        let id = match account_id {
            Some(id) => format!("account-filter-option-{id}"),
            None => "account-filter-option-all".to_owned(),
        };
        let selector = id.clone();
        let entity = entity.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(44.))
            .px(px(9.))
            .py(px(7.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .when(checked, |el| el.bg(rgb(palette.pane)))
            .hover(|el| el.bg(rgb(palette.selected)))
            .on_click(move |_, _, cx: &mut App| {
                entity.update(cx, |list, cx| {
                    list.account_filter.filter = account_id;
                    list.account_filter.open = false;
                    cx.emit(AccountFilterEvent::Select(account_id));
                    cx.notify();
                });
            })
            .child(div().flex_none().w(px(18.)).child(filter_mark(
                &self.accounts,
                row.account,
                palette,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text))
                            .child(one_line(row.title)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(palette.text2))
                            .child(one_line(row.subtitle)),
                    ),
            )
            .children(row.key.map(|key| look.kbd(key)))
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .fs_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.accent))
                    .when(checked, |el| el.child("✓")),
            )
            .into_any_element()
    }
}

/// One choice of the account menu; no account stands for all of them.
struct MenuRow<'a> {
    account: Option<&'a AccountFilterEntry>,
    title: String,
    subtitle: String,
    key: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: u64, name: &str) -> AccountFilterEntry {
        AccountFilterEntry {
            id,
            account_name: name.to_owned(),
            email: format!("user{id}@example.com"),
            color: 0xc3b8e0,
        }
    }

    #[test]
    fn label_follows_loading_empty_and_selection() {
        let mut filter = AccountFilter {
            loading: true,
            ..AccountFilter::default()
        };
        assert_eq!(filter.active_label(Language::En), "Loading…");
        assert_eq!(filter.active_label(Language::De), "Lädt…");
        filter.loading = false;
        assert_eq!(filter.active_label(Language::En), "No account");
        filter.accounts = vec![account(1, "Private")];
        // A single account shows even without an explicit filter.
        assert_eq!(filter.active_label(Language::En), "Private");
        filter.accounts.push(account(2, "Work"));
        assert_eq!(filter.active_label(Language::En), "All accounts");
        assert_eq!(filter.active_label(Language::De), "Alle Konten");
        filter.filter = Some(2);
        // Account names are data, not translated.
        assert_eq!(filter.active_label(Language::En), "Work");
        assert_eq!(filter.active_label(Language::De), "Work");
    }

    #[test]
    fn selectable_needs_two_loaded_accounts() {
        let mut filter = AccountFilter::default();
        assert!(!filter.selectable());
        filter.accounts = vec![account(1, "A")];
        assert!(!filter.selectable());
        filter.accounts.push(account(2, "B"));
        assert!(filter.selectable());
        filter.loading = true;
        assert!(!filter.selectable());
    }

    #[test]
    fn hotkeys_map_zero_to_all_and_digits_to_accounts() {
        let filter = AccountFilter {
            accounts: vec![account(1, "A"), account(2, "B")],
            ..AccountFilter::default()
        };
        assert_eq!(filter.hotkey("0"), AccountHotkey::All);
        assert_eq!(filter.hotkey("1"), AccountHotkey::Account(0));
        assert_eq!(filter.hotkey("2"), AccountHotkey::Account(1));
        assert_eq!(filter.hotkey("3"), AccountHotkey::Other);
    }
}
