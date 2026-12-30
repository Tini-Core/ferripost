//! The address books of a calendar account.

use crate::calendar_ui::hhmm;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::{CalAccountCardView, CalendarAction, SettingsAction, provider_name};
use super::rows::{small_switch, stack};
use crate::theme::Palette;

pub fn render_address_books_panel(
    view: &SettingsView,
    account: &CalAccountCardView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let id = account.id;
    let on = account.carddav_enabled;
    let provider = provider_name(account.provider);
    let row = |name: &str, note: Option<(String, u32)>| {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(rgb(p.text))
            .child(name.to_owned())
            .children(note.map(|(text, color)| {
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(color))
                    .child(text)
            }))
    };
    let synced = account.carddav_last_sync.filter(|_| on).map(|at| {
        let text = i18n::fmt(lang, StringKey::CardSynced, &[("time", &hhmm(at))]);
        (text, p.text2)
    });
    let books: Vec<Div> = account
        .address_books
        .iter()
        .filter(|_| on)
        .map(|book| {
            let (bid, enabled) = (book.id, book.enabled);
            let count = enabled.then(|| {
                let n = book.contact_count.to_string();
                (i18n::fmt(lang, StringKey::CardCount, &[("n", &n)]), p.text3)
            });
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(
                    small_switch(p, enabled)
                        .id(("carddav-book", bid as u64))
                        .debug_selector(move || format!("carddav-book-{bid}"))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            for account in &mut v.cal_account_cards {
                                for book in &mut account.address_books {
                                    if book.id == bid {
                                        book.enabled = !enabled;
                                    }
                                }
                            }
                            cx.emit(SettingsAction::Calendar(
                                CalendarAction::SetAddressBookEnabled {
                                    addressbook_id: bid,
                                    enabled: !enabled,
                                },
                            ));
                            cx.notify();
                        })),
                )
                .child(row(&book.display_name, count))
        })
        .collect();

    stack()
        .debug_selector(move || format!("address-books-{id}"))
        .mt(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    small_switch(p, on)
                        .id(("carddav-sync", id as u64))
                        .debug_selector(move || format!("carddav-sync-{id}"))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(account) =
                                v.cal_account_cards.iter_mut().find(|a| a.id == id)
                            {
                                account.carddav_enabled = !on;
                            }
                            cx.emit(SettingsAction::Calendar(CalendarAction::SetContactsSync {
                                account_id: id,
                                enabled: !on,
                            }));
                            cx.notify();
                        })),
                )
                .child(row(
                    t(
                        lang,
                        match provider {
                            Some(_) => StringKey::CardSyncPlain,
                            None => StringKey::CardSync,
                        },
                    ),
                    synced,
                )),
        )
        .child(stack().pl(px(4.)).children(books))
        .children(
            account
                .carddav_error
                .clone()
                .filter(|_| on)
                .map(|error| div().italic().text_color(rgb(p.danger)).child(error)),
        )
        .child(
            div()
                .mt(px(2.))
                .text_color(rgb(p.text3))
                .child(match provider {
                    Some(name) => {
                        i18n::fmt(lang, StringKey::CardNoteProvider, &[("provider", name)])
                    }
                    None => t(lang, StringKey::CardNote).to_owned(),
                }),
        )
}
