//! Settings › Accounts: every connected address with its colour, signature,
//! writing style, sync range, credentials and the 2-step armed disconnect.
//!
//! . The shell has no account
//! service yet, so the page renders the synthetic fixture accounts of
//! [`SettingsState`]; the interaction shapes (inline name edit, pastel color
//! picker, expandable signature, armed disconnect) mirror the renderer.

use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, px, rgb};

use ferripost_core::i18n::{StringKey, t};

use crate::chrome::font_size;
use crate::text_edit::TextField;
use crate::theme::Palette;

use super::events::SettingsAction;
use super::rows::{
    MIN_FONT, NoteTone, avatar, color_dot, link_text, note_line, page_head, section_header,
    setting_row,
};
use super::signature_editor::render_signature_editor;
use super::writing_style::render_writing_style_rows;
use super::{AccountEntry, ConfirmEvent, SettingsView, SyncState};

/// The pastel account colors.
pub const PASTEL_COLORS: [u32; 8] = [
    0xf5c6aa, 0xf5e0aa, 0xd4f5aa, 0xaaf5d4, 0xaad4f5, 0xc6aaf5, 0xf5aac6, 0xd4d4d4,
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
    let renaming = view.rename_account_id == Some(id);
    let rename_val = if renaming {
        view.rename_draft.clone()
    } else {
        account.name.clone()
    };
    let mut section = div()
        .debug_selector(move || format!("account-{id}"))
        .flex()
        .flex_col()
        .w_full()
        .mb_4();

    // ── Head: avatar, inline rename + real message count, sync state pill ──
    let pill_color = if failed { p.danger } else { p.success };
    section = section.child(
        div()
            .flex()
            .items_center()
            .gap_3()
            .w_full()
            .py_2()
            .child(avatar(p, account.color, &initial(account), 40.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_1()
                    .child(
                        div()
                            .id(("account-name", id))
                            .debug_selector(move || format!("account-name-{id}"))
                            .text_size(px(font_size::MD))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .cursor_text()
                            .map(|el| {
                                if !renaming {
                                    return el
                                        .on_click(cx.listener(move |v, _, window, cx| {
                                            v.start_rename_account(id, window, cx);
                                        }))
                                        .child(rename_val);
                                }
                                el.on_key_down(cx.listener(
                                    move |v, ev: &gpui::KeyDownEvent, _, cx| {
                                        v.handle_rename_key(id, ev, cx);
                                    },
                                ))
                                .child(
                                    TextField::bound(
                                        &view.rename_focus,
                                        &view.rename_draft,
                                        p,
                                        cx,
                                        |v, text, _| v.rename_draft = text.to_owned(),
                                    )
                                    .max_chars(40)
                                    .boxed(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text3))
                            .child(format!(
                                "{} · {} {}",
                                account.email,
                                account.message_count,
                                t(lang, StringKey::MailCount)
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(if failed {
                        p.danger_subtle
                    } else {
                        p.success_subtle
                    }))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(pill_color)))
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(pill_color))
                            .child(sync_state_label(account.sync_state, lang)),
                    ),
            ),
    );

    // ── Rows ────────────────────────────────────────────────────
    let mut rows = div().flex().flex_col().w_full();

    // Color picker (persists to DB).
    let mut dots = div().flex().items_center().gap_2();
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
                    cx.emit(SettingsAction::SetAccountColor {
                        account_id: id as i64,
                        color,
                    });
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
        let range_label = sync_range_label(account.sync_days, lang);
        let cur_idx = SYNC_RANGES
            .iter()
            .position(|r| *r == account.sync_days)
            .unwrap_or(0);
        let next_days = SYNC_RANGES[(cur_idx + 1) % SYNC_RANGES.len()];
        rows = rows.child(
            setting_row(
                p,
                lang,
                "syncRange",
                t(lang, StringKey::SyncRangeLabel),
                Some(t(lang, StringKey::SetSyncRangeDesc)),
                true,
                s.focused_setting == "syncRange",
                Some(
                    div()
                        .id(SharedString::from(format!("sync-range-{id}")))
                        .debug_selector(move || format!("sync-range-{id}"))
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(a) = v.state.accounts.iter_mut().find(|a| a.id == id) {
                                a.sync_days = next_days;
                            }
                            cx.emit(SettingsAction::SetAccountSyncDays {
                                account_id: id as i64,
                                sync_days: next_days,
                            });
                            cx.notify();
                        }))
                        .child(range_label)
                        .into_any_element(),
                ),
                None,
            )
            .into_any_element(),
        );
    }

    // Credentials (re-auth: OAuth browser flow or inline IMAP password form).
    let cred_expert = !failed;
    if !cred_expert || s.expert {
        let is_oauth = account.oauth;
        let pw_open = view.reauth_pw_account == Some(id);
        let oauth_busy = view.reauth_oauth_account == Some(id);
        let pw_below = (!is_oauth && pw_open).then(|| {
            let masked = "•".repeat(view.reauth_pw_draft.chars().count());
            let has_pw = !view.reauth_pw_draft.is_empty();
            div()
                .flex()
                .items_center()
                .gap_2()
                .mt_1()
                .child(
                    div()
                        .id(("reauth-pw-in", id))
                        .track_focus(&view.reauth_pw_focus)
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.accent))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(if has_pw { p.text } else { p.text3 }))
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| {
                            window.focus(&v.reauth_pw_focus);
                        }))
                        .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "enter" && !v.reauth_pw_draft.is_empty() {
                                cx.stop_propagation();
                                v.submit_reauth_password(id, cx);
                                return;
                            }
                            if crate::keyboard::edit_form_field(&mut v.reauth_pw_draft, ev, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(if has_pw {
                            masked
                        } else {
                            t(lang, StringKey::ImapPassPh).to_owned()
                        }),
                )
                .child(
                    div()
                        .id(("reauth-pw-save", id))
                        .when(has_pw, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.submit_reauth_password(id, cx);
                                }))
                        })
                        .child(link_text(p, t(lang, StringKey::CvSave), false, !has_pw)),
                )
                .into_any_element()
        });
        rows = rows.child(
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
                cred_expert,
                s.focused_setting == "credentials",
                Some(
                    div()
                        .id(SharedString::from(format!("credentials-{id}")))
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if is_oauth {
                                if oauth_busy {
                                    v.reauth_oauth_account = None;
                                    cx.emit(SettingsAction::CancelReauthOAuth);
                                } else {
                                    v.reauth_oauth_account = Some(id);
                                    cx.emit(SettingsAction::ReauthOAuth {
                                        account_id: id as i64,
                                    });
                                }
                            } else if v.reauth_pw_account == Some(id) {
                                v.reauth_pw_account = None;
                                v.reauth_pw_draft = zeroize::Zeroizing::new(String::new());
                            } else {
                                v.reauth_pw_account = Some(id);
                                v.reauth_pw_draft = zeroize::Zeroizing::new(String::new());
                                window.focus(&v.reauth_pw_focus);
                            }
                            cx.notify();
                        }))
                        .child(link_text(
                            p,
                            t(
                                lang,
                                if oauth_busy {
                                    StringKey::Cancel
                                } else if is_oauth {
                                    StringKey::CredSignInAgain
                                } else {
                                    StringKey::CredReenter
                                },
                            ),
                            false,
                            false,
                        ))
                        .into_any_element(),
                ),
                pw_below,
            )
            .into_any_element(),
        );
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

    section = section.child(rows);
    section.into_any_element()
}

/// Render the Accounts page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    _window: &mut Window,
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

    // Add account button.
    page = page.child(
        div()
            .debug_selector(|| "setting-accounts".into())
            .flex()
            .items_center()
            .gap_2()
            .py(px(super::rows::ROW_PY))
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
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.text3))
                    .child(t(lang, StringKey::SetAddAccountDesc)),
            ),
    );

    let _ = section_header; // used by sibling pages
    page.into_any_element()
}
