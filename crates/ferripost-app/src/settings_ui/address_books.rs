//! CardDAV AddressBooksPanel rendered inside each CalDAV account card

use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::{CalAccountCardView, SettingsAction};
use super::rows::{MIN_FONT, switch_track};
use crate::theme::Palette;

pub fn render_address_books_panel(
    view: &SettingsView,
    account: &CalAccountCardView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let acc_id = account.id;
    let enabled = account.carddav_enabled;

    let mut panel = div()
        .debug_selector(move || format!("address-books-{acc_id}"))
        .mt_2()
        .pt_2()
        .border_t_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text2))
                        .child(t(lang, StringKey::CardSync)),
                )
                .child(
                    switch_track(p, view.state.theme, enabled, false)
                        .id(("carddav-sync", acc_id as u64))
                        .cursor_pointer()
                        .debug_selector(move || format!("carddav-sync-{acc_id}"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(a) = v.cal_account_cards.iter_mut().find(|a| a.id == acc_id)
                            {
                                a.carddav_enabled = !enabled;
                            }
                            cx.emit(SettingsAction::SetCardDavSync {
                                account_id: acc_id,
                                enabled: !enabled,
                            });
                            cx.notify();
                        })),
                ),
        );

    if let Some(err) = &account.carddav_error {
        panel = panel.child(
            div()
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.danger))
                .child(err.clone()),
        );
    }

    if enabled {
        for book in &account.address_books {
            let bid = book.id;
            let b_en = book.enabled;
            let count_txt = i18n::fmt(
                lang,
                StringKey::CardCount,
                &[("n", &book.contact_count.to_string())],
            );
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pl_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(p.text))
                                    .child(book.display_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(p.text3))
                                    .child(count_txt),
                            ),
                    )
                    .child(
                        switch_track(p, view.state.theme, b_en, false)
                            .id(("carddav-book", bid as u64))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                for a in &mut v.cal_account_cards {
                                    if let Some(b) =
                                        a.address_books.iter_mut().find(|b| b.id == bid)
                                    {
                                        b.enabled = !b_en;
                                    }
                                }
                                cx.emit(SettingsAction::SetAddressBookEnabled {
                                    addressbook_id: bid,
                                    enabled: !b_en,
                                });
                                cx.notify();
                            })),
                    ),
            );
        }
        panel = panel.child(
            div()
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.text3))
                .child(t(lang, StringKey::CardNote)),
        );
    }

    panel
}
