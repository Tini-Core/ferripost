//! Account selector above the message list.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, App, Entity, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::keyboard::{AccountHotkey, account_filter_for_hotkey, account_hotkey_for_index};
use crate::lists::inbox_list::InboxList;
use crate::theme::{Palette, Theme};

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

/// The color mark of the filter value: the active account's swatch, or a
/// stack of up to three account colors for "all" (`AccountFilterMark`).
fn filter_mark(
    accounts: &[AccountFilterEntry],
    active: Option<&AccountFilterEntry>,
    palette: &Palette,
) -> AnyElement {
    match active {
        Some(account) => div()
            .w(px(10.))
            .h(px(10.))
            .flex_none()
            .rounded_full()
            .bg(rgb(account.color))
            .into_any_element(),
        None => {
            let colors: Vec<u32> = if accounts.is_empty() {
                vec![palette.border]
            } else {
                accounts.iter().take(3).map(|a| a.color).collect()
            };
            div()
                .flex()
                .items_center()
                .flex_none()
                .children(colors.into_iter().enumerate().map(|(index, color)| {
                    div()
                        .w(px(8.))
                        .h(px(8.))
                        .rounded_full()
                        .bg(rgb(color))
                        .when(index > 0, |el| el.ml(px(-3.)))
                        .border_1()
                        .border_color(rgb(palette.pane))
                }))
                .into_any_element()
        }
    }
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

    pub fn render(
        &self,
        lang: Language,
        theme: Theme,
        palette: &Palette,
        entity: &Entity<InboxList>,
    ) -> AnyElement {
        let radius = crate::chrome::control_radius(theme);
        let label = self.active_label(lang);
        let selectable = self.selectable();
        let display = self.display_account().cloned();

        let mut control = div()
            .id("account-filter")
            .debug_selector(|| "account-filter".into())
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .px_3()
            .py_1()
            // Clicks inside the control never reach the list's
            // outside-click dismiss.
            .on_click(|_, _, cx: &mut App| cx.stop_propagation())
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(palette.text3))
                    .child(t(lang, StringKey::MailboxFilterLabel)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w(px(0.))
                    .child(filter_mark(&self.accounts, display.as_ref(), palette))
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(palette.text2))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(label.clone()),
                    ),
            )
            .child(
                div()
                    .id("account-filter-trigger")
                    .debug_selector(|| "account-filter-trigger".into())
                    .w(px(20.))
                    .h(px(20.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(radius))
                    .when(selectable, |el| {
                        el.cursor_pointer()
                            .text_color(rgb(if self.filter.is_some() {
                                palette.accent
                            } else {
                                palette.text3
                            }))
                            .hover(|el| el.bg(rgb(palette.hover)))
                            .on_click({
                                let entity = entity.clone();
                                move |_, _, cx: &mut App| {
                                    cx.update_entity(&entity, |list, cx| {
                                        let open = !list.account_filter.open;
                                        list.account_filter.open = open;
                                        cx.notify();
                                    });
                                }
                            })
                    })
                    .when(!selectable, |el| {
                        el.opacity(0.45).text_color(rgb(palette.text3))
                    })
                    .child("▾"),
            );

        if self.open && selectable {
            let mut menu = div()
                .id("account-filter-menu")
                .debug_selector(|| "account-filter-menu".into())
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
                .shadow_sm();
            menu = menu.child(self.menu_row(
                None,
                SharedString::from("account-filter-option-all"),
                t(lang, StringKey::MailboxFilterAll).to_owned(),
                fmt(
                    lang,
                    StringKey::MailboxFilterCount,
                    &[("n", &self.accounts.len().to_string())],
                ),
                Some("0"),
                palette,
                radius,
                entity,
            ));
            for (index, account) in self.accounts.iter().enumerate() {
                let hotkey = account_hotkey_for_index(index).map(|c| c.to_string());
                menu = menu.child(self.menu_row(
                    Some(account.id),
                    SharedString::from(format!("account-filter-option-{}", account.id)),
                    if account.account_name.is_empty() {
                        account.email.clone()
                    } else {
                        account.account_name.clone()
                    },
                    account.email.clone(),
                    hotkey.as_deref(),
                    palette,
                    radius,
                    entity,
                ));
            }
            control = control.child(menu);
        }

        div()
            .flex()
            .flex_col()
            .w_full()
            .child(control)
            .into_any_element()
    }

    /// One menu row (`account-filter-option`): mark, name over email, hotkey
    /// chip and check mark. Clicking selects the account, closes the menu and
    /// emits [`AccountFilterEvent::Select`].
    #[allow(clippy::too_many_arguments)]
    fn menu_row(
        &self,
        account_id: Option<u64>,
        id: SharedString,
        title: String,
        subtitle: String,
        hotkey: Option<&str>,
        palette: &Palette,
        radius: f32,
        entity: &Entity<InboxList>,
    ) -> AnyElement {
        let checked = self.filter == account_id;
        let account = account_id.and_then(|id| self.accounts.iter().find(|a| a.id == id));
        let selector = id.to_string();
        div()
            .id(id)
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .px_2()
            .py_1()
            .rounded(px(radius))
            .cursor_pointer()
            .when(checked, |el| el.bg(rgb(palette.selected)))
            .hover(|el| el.bg(rgb(palette.hover)))
            .on_click({
                let entity = entity.clone();
                move |_, _, cx: &mut App| {
                    cx.update_entity(&entity, |list, cx| {
                        list.account_filter.filter = account_id;
                        list.account_filter.open = false;
                        cx.emit(AccountFilterEvent::Select(account_id));
                        cx.notify();
                    });
                }
            })
            .child(filter_mark(&self.accounts, account, palette))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .fs_md()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(palette.text3))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(subtitle),
                    ),
            )
            .when_some(hotkey, |el, hotkey| {
                el.child(
                    div()
                        .border_1()
                        .border_color(rgb(palette.border))
                        .rounded(px(radius.min(4.)))
                        .px_1()
                        .fs_xs()
                        .text_color(rgb(palette.text3))
                        .child(hotkey.to_owned()),
                )
            })
            .child(
                div()
                    .w(px(12.))
                    .fs_xs()
                    .text_color(rgb(palette.accent))
                    .child(if checked { "✓" } else { "" }),
            )
            .into_any_element()
    }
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
