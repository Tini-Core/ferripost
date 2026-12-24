//! Settings › Accounts: every connected address with its colour, signature,
//! writing style, sync range, credentials and the 2-step armed disconnect.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*, px, relative, rgb};

use ferripost_core::i18n::{self, StringKey, t};

use crate::chrome::control_radius;
use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::theme::Palette;

use super::events::{AccountAction, SettingsAction};
use super::rows::{NoteTone, avatar, color_dot, link_text, note_line, page_head, setting_row};
use super::signature_editor::render_signature_editor;
use super::writing_style::render_writing_style_rows;
use super::{AccountEntry, ConfirmEvent, SettingsView, SyncState};

/// The pastel account colors.
pub const PASTEL_COLORS: [u32; 10] = [
    0xe8b4b8, 0xb5c9a8, 0xc3b8e0, 0xe6cf9f, 0xa8c5d8, 0xe8c4a8, 0xa8d8c5, 0xd8a8c9, 0xd9d3a7,
    0xb8c4e0,
];

/// The sync ranges (`SYNC_RANGES`): empty = server default, 0 = all.
pub const SYNC_RANGES: [Option<u32>; 5] = [None, Some(30), Some(90), Some(365), Some(0)];

fn sync_state_label(state: SyncState, lang: ferripost_core::Language) -> &'static str {
    match state {
        SyncState::Synced => t(lang, StringKey::SetSynced),
        SyncState::Syncing => t(lang, StringKey::Indexing),
        SyncState::Failed => t(lang, StringKey::SyncFailed),
        SyncState::NeedsReauth => t(lang, StringKey::SyncNeedsReauth),
    }
}

fn sync_range_label(days: Option<u32>, lang: ferripost_core::Language) -> String {
    match days {
        None => t(lang, StringKey::SyncRangeStd).to_owned(),
        Some(0) => t(lang, StringKey::SyncRangeAll).to_owned(),
        Some(30) => t(lang, StringKey::SyncRange30).to_owned(),
        Some(90) => t(lang, StringKey::SyncRange90).to_owned(),
        Some(365) => t(lang, StringKey::SyncRange365).to_owned(),
        Some(n) => {
            ferripost_core::i18n::fmt(lang, StringKey::SyncRangeDays, &[("n", &n.to_string())])
        }
    }
}

/// Signing in again: in the browser, or with a new password right here.
fn sign_in_row(
    view: &SettingsView,
    account: &AccountEntry,
    failed: bool,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = view.state.language;
    let id = account.id;
    let is_oauth = account.oauth;
    let waiting = view.reauth_oauth_account == Some(id);
    let form = (!is_oauth && view.reauth_pw_account == Some(id))
        .then(|| password_form(view, id, p, cx).into_any_element());
    let error = view.reauth_error.as_ref().filter(|(of, _)| *of == id);
    let error = error.map(|(_, error)| {
        note_line(p, error, NoteTone::Danger)
            .debug_selector(|| "reauth-error".into())
            .mt_0()
            .pt(px(4.))
    });
    let below = (form.is_some() || error.is_some())
        .then(|| div().children(form).children(error).into_any_element());
    let link = link_text(
        p,
        t(
            lang,
            if waiting {
                StringKey::CredCancel
            } else if is_oauth {
                StringKey::CredSignInAgain
            } else {
                StringKey::CredReenter
            },
        ),
        false,
        false,
    )
    .id(("credentials", id))
    .debug_selector(move || format!("credentials-{id}"))
    .cursor_pointer()
    .on_click(cx.listener(move |v, _, window, cx| {
        let was_open = v.reauth_pw_account == Some(id);
        if waiting {
            v.reauth_oauth_account = None;
            cx.emit(SettingsAction::Account(AccountAction::CancelReauth));
        } else if is_oauth {
            v.reauth_oauth_account = Some(id);
            v.reauth_error = None;
            cx.emit(SettingsAction::Account(AccountAction::Reauth {
                account_id: id as i64,
            }));
        } else {
            v.close_reauth_form(cx);
            if !was_open {
                v.reauth_pw_account = Some(id);
                window.focus(&v.reauth_pw_focus);
            }
        }
        cx.notify();
    }));
    let control = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .when(waiting, |el| {
            let wait = t(lang, StringKey::WaitingForBrowser);
            el.child(link_text(p, wait, false, true))
        })
        .child(link);
    setting_row(
        p,
        lang,
        "credentials",
        t(lang, StringKey::SetSignIn),
        Some(t(
            lang,
            if failed {
                StringKey::SetSignInFailedDesc
            } else {
                StringKey::SetSignInDesc
            },
        )),
        !failed,
        view.state.focused_setting == "credentials",
        Some(control.into_any_element()),
        below,
    )
    .into_any_element()
}

fn password_form(
    view: &SettingsView,
    id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> gpui::Div {
    let lang = view.state.language;
    let checking = view.reauth_checking;
    let typed = !view.reauth_pw_draft.is_empty();
    div()
        .flex()
        .items_center()
        .gap_2()
        .mt_1()
        .child(
            div()
                .id(("reauth-pw-in", id))
                .debug_selector(|| "reauth-pw-in".into())
                .track_focus(&view.reauth_pw_focus)
                .flex_1()
                .px_2()
                .py_1()
                .corner(4.)
                .border_1()
                .border_color(rgb(p.accent))
                .bg(rgb(p.raised))
                .fs_sm()
                .text_color(rgb(if typed { p.text } else { p.text3 }))
                .cursor_text()
                .on_click(cx.listener(|v, _, window, _| {
                    window.focus(&v.reauth_pw_focus);
                }))
                .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                    let key = ev.keystroke.key.as_str();
                    if key == "escape" {
                        v.close_reauth_form(cx);
                    } else if key == "enter" {
                        v.submit_reauth_password(id, cx);
                    } else if checking
                        || !crate::keyboard::edit_form_field(&mut v.reauth_pw_draft, ev, cx)
                    {
                        return;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(if typed {
                    "•".repeat(view.reauth_pw_draft.chars().count())
                } else {
                    t(lang, StringKey::CredNewPassword).to_owned()
                }),
        )
        .child(
            link_text(
                p,
                t(
                    lang,
                    if checking {
                        StringKey::CredChecking
                    } else {
                        StringKey::CredSave
                    },
                ),
                false,
                !typed || checking,
            )
            .id(("reauth-pw-save", id))
            .debug_selector(|| "reauth-pw-save".into())
            .when(typed && !checking, |el| {
                el.cursor_pointer()
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.submit_reauth_password(id, cx);
                    }))
            }),
        )
}

/// A count with the thousands separator of the language.
pub(crate) fn grouped(lang: ferripost_core::Language, n: u64) -> String {
    let digits = n.to_string();
    let mark = match lang {
        ferripost_core::Language::En => ',',
        ferripost_core::Language::De => '.',
    };
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(mark);
        }
        out.push(digit);
    }
    out
}

/// A clock time, with the date when it was not today.
pub(crate) fn short_time(lang: ferripost_core::Language, at: i64) -> String {
    let time = chrono::DateTime::from_timestamp_millis(at)
        .unwrap_or_default()
        .with_timezone(&chrono::Local);
    if time.date_naive() == chrono::Local::now().date_naive() {
        return time.format("%H:%M").to_string();
    }
    let format = match lang {
        ferripost_core::Language::En => "%-d/%-m, %H:%M",
        ferripost_core::Language::De => "%-d.%-m., %H:%M",
    };
    time.format(format).to_string()
}

/// The first letter of the account name, as the avatar shows it.
fn initial(account: &AccountEntry) -> String {
    account
        .name
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .filter(|s: &String| !s.is_empty())
        .unwrap_or_else(|| "@".to_owned())
}

/// One account section: avatar, name, sync pill, then color, signature,
/// style, sync range, credentials and disconnect rows.
fn account_section(
    account: &AccountEntry,
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let id = account.id;
    let failed = matches!(
        account.sync_state,
        SyncState::Failed | SyncState::NeedsReauth
    );
    let typed = view.account_name.as_ref().filter(|edit| edit.account == id);
    let name = typed.map_or(account.name.as_str(), |edit| edit.text.as_str());
    let name_state = typed.map(|edit| match edit.saved {
        true => (StringKey::AccountNameSaved, p.success),
        false => (StringKey::AccountNameSaving, p.text3),
    });
    let count = grouped(lang, account.message_count);
    let meta = i18n::fmt(lang, StringKey::MailCount, &[("n", &count)]);
    let (dot, state_color) = if failed {
        (p.danger, p.danger)
    } else {
        (p.success, p.text2)
    };

    let head = div()
        .flex()
        .items_center()
        .gap(px(14.))
        .w_full()
        .pb(px(12.))
        .child(avatar(account.color, &initial(account), 40.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(10.))
                        .child(
                            div()
                                .id(("account-name", id))
                                .debug_selector(move || format!("account-name-{id}"))
                                .tooltip(tooltip_for(
                                    t(lang, StringKey::AccountNameEditHint).to_owned(),
                                    None,
                                    lang,
                                ))
                                .w(px(260.))
                                .ml(px(-4.))
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(control_radius(s.theme)))
                                .hover(|el| el.bg(rgb(p.hover)))
                                .fs_lg()
                                .line_height(relative(1.3))
                                .font_weight(gpui::FontWeight::BOLD)
                                .on_key_down(cx.listener(
                                    move |v, ev: &gpui::KeyDownEvent, window, cx| {
                                        v.account_name_key(ev, window, cx);
                                    },
                                ))
                                .child(
                                    TextField::bound(
                                        &view.field(format!("account-name-{id}"), cx),
                                        name,
                                        p,
                                        cx,
                                        move |v, text, cx| v.type_account_name(id, text, cx),
                                    )
                                    .max_chars(40),
                                ),
                        )
                        .children(name_state.map(|(key, color)| {
                            div().fs_sm().text_color(rgb(color)).child(t(lang, key))
                        })),
                )
                .child(
                    div()
                        .fs_md()
                        .line_height(relative(1.45))
                        .text_color(rgb(p.text2))
                        .child(one_line(format!("{} · {meta}", account.email))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .fs_md()
                .text_color(rgb(state_color))
                .child(div().size(px(8.)).rounded_full().bg(rgb(dot)))
                .child(sync_state_label(account.sync_state, lang))
                .when(failed, |el| {
                    el.child(
                        link_text(p, t(lang, StringKey::SetRetry), false, false)
                            .id(("account-retry", id))
                            .debug_selector(move || format!("account-retry-{id}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SettingsAction::Account(AccountAction::Sync {
                                    account_id: id as i64,
                                }));
                            })),
                    )
                }),
        );
    let section = div()
        .debug_selector(move || format!("account-{id}"))
        .flex()
        .flex_col()
        .w_full()
        .mt(px(36.))
        .mb(px(8.))
        .child(head)
        .children(
            account
                .error
                .as_deref()
                .filter(|_| failed)
                .map(|error| note_line(p, error, NoteTone::Danger).mt_0().mb(px(10.))),
        );

    // ── Rows ────────────────────────────────────────────────────
    let mut rows = div()
        .flex()
        .flex_col()
        .w_full()
        .border_t_1()
        .border_color(rgb(p.border));

    // Color picker (persists to DB).
    let mut dots = div().flex().items_center().gap(px(8.));
    for color in PASTEL_COLORS {
        let selected = account.color == color;
        dots = dots.child(
            div()
                .id(SharedString::from(format!("color-{id}-{color:06x}")))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(a) = view.state.accounts.iter_mut().find(|a| a.id == id) {
                        a.color = color;
                    }
                    cx.emit(SettingsAction::Account(AccountAction::SetColor {
                        account_id: id as i64,
                        color,
                    }));
                    cx.notify();
                }))
                .child(color_dot(color, selected, p)),
        );
    }
    rows = rows.child(
        setting_row(
            p,
            lang,
            "accountColor",
            t(lang, StringKey::AccountColor),
            None,
            false,
            s.focused_setting == "accountColor",
            Some(dots.into_any_element()),
            None,
        )
        .into_any_element(),
    );

    // Signature (expandable structured SignatureEditor builder).
    let editing = s.is_signature_editing(id);
    let first_line = account.signature.lines().next().unwrap_or("");
    let sig_desc = if first_line.is_empty() {
        t(lang, StringKey::SetSignatureNone)
    } else {
        first_line
    };
    let sig_below = editing.then(|| render_signature_editor(view, id, p, cx).into_any_element());
    rows = rows.child(
        setting_row(
            p,
            lang,
            "signature",
            t(lang, StringKey::SetSignature),
            Some(sig_desc),
            false,
            s.focused_setting == "signature",
            Some(
                div()
                    .id(SharedString::from(format!("sig-edit-{id}")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.toggle_signature_editing(id);
                        cx.notify();
                    }))
                    .child(link_text(
                        p,
                        t(
                            lang,
                            if editing {
                                StringKey::SetDone
                            } else {
                                StringKey::SetEdit
                            },
                        ),
                        false,
                        false,
                    ))
                    .into_any_element(),
            ),
            sig_below,
        )
        .into_any_element(),
    );

    // Writing style rows (only when Ferris is on).
    if s.ferris_mode != super::FerrisMode::Off {
        for r in render_writing_style_rows(view, id, p, cx) {
            rows = rows.child(r.into_any_element());
        }
    }

    // Sync range (expert, interactive selector).
    if s.expert {
        // A range set elsewhere stays in the list.
        let mut ranges = SYNC_RANGES.to_vec();
        if !ranges.contains(&account.sync_days) {
            ranges.insert(0, account.sync_days);
        }
        let choice = view.select(
            format!("sync-range-{id}"),
            p,
            ranges
                .iter()
                .map(|days| sync_range_label(*days, lang).into())
                .collect(),
            ranges.iter().position(|days| *days == account.sync_days),
            cx,
            move |v, i, cx| {
                if let Some(a) = v.state.accounts.iter_mut().find(|a| a.id == id) {
                    a.sync_days = ranges[i];
                }
                cx.emit(SettingsAction::Account(AccountAction::SetSyncDays {
                    account_id: id as i64,
                    sync_days: ranges[i],
                }));
            },
        );
        rows = rows.child(
            setting_row(
                p,
                lang,
                "syncRange",
                t(lang, StringKey::SyncRangeLabel),
                Some(t(lang, StringKey::SetSyncRangeDesc)),
                true,
                s.focused_setting == "syncRange",
                Some(choice.into_any_element()),
                None,
            )
            .into_any_element(),
        );
    }

    if failed || s.expert {
        rows = rows.child(sign_in_row(view, account, failed, p, cx));
    }

    // Disconnect: 2-step armed confirmation.
    let armed = s.is_disconnect_armed(id);
    let disconnect_control: AnyElement = if armed {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id(SharedString::from(format!("disconnect-yes-{id}")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.disconnect_event(id, ConfirmEvent::Confirm);
                        if let Ok(id) = i64::try_from(id) {
                            cx.emit(super::DisconnectAccount(id));
                        }
                        cx.notify();
                    }))
                    .child(link_text(p, t(lang, StringKey::DisconnectYes), true, false)),
            )
            .child(
                div()
                    .id(SharedString::from(format!("disconnect-keep-{id}")))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.disconnect_event(id, ConfirmEvent::Keep);
                        cx.notify();
                    }))
                    .child(link_text(
                        p,
                        t(lang, StringKey::DisconnectKeep),
                        false,
                        false,
                    )),
            )
            .into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("disconnect-{id}")))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.state.disconnect_event(id, ConfirmEvent::Arm);
                cx.notify();
            }))
            .child(link_text(p, t(lang, StringKey::Disconnect), true, false))
            .into_any_element()
    };
    rows = rows.child(
        setting_row(
            p,
            lang,
            "disconnect",
            t(lang, StringKey::SetDisconnect),
            Some(t(lang, StringKey::SetDisconnectDesc)),
            false,
            s.focused_setting == "disconnect",
            Some(disconnect_control),
            None,
        )
        .into_any_element(),
    );

    section.child(rows).into_any_element()
}

/// Render the Accounts page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetAccounts),
        t(lang, StringKey::SetAccountsPageSub),
    ));

    if s.accounts.is_empty() {
        page = page.child(note_line(
            p,
            t(lang, StringKey::SetNoAccounts),
            NoteTone::Plain,
        ));
    } else {
        for account in &s.accounts {
            page = page.child(account_section(account, view, p, cx));
        }
    }

    page.child(
        div()
            .debug_selector(|| "setting-accounts".into())
            .flex()
            .items_center()
            .gap(px(12.))
            // Covers the line of the last account.
            .mt(px(-9.))
            .pt(px(52. + super::rows::ROW_PY))
            .pb(px(super::rows::ROW_PY))
            .bg(rgb(p.content))
            .child(
                div()
                    .id("add-account")
                    .cursor_pointer()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::app::menus::OpenAddAccount), cx);
                    })
                    .child(link_text(
                        p,
                        &format!("+ {}", t(lang, StringKey::SetAddAccount)),
                        false,
                        false,
                    )),
            )
            .child(
                div()
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .child(t(lang, StringKey::SetAddAccountDesc)),
            ),
    )
    .into_any_element()
}
