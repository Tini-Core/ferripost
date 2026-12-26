//! Settings › Privacy & security and Settings › Help.

use gpui::{Context, Div, SharedString, Window, prelude::*};

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AiPolicy, KeyLookup};

use crate::theme::Palette;

use super::app_lock::render_app_lock_rows;
use super::diagnostics_panel;
use super::events::SettingsAction;
use super::network_connections::render_network_connections_table;
use super::page::{
    Group, SettingRow, block, choice, expert_section, page, section, setting, toggle,
};
use super::rows::{link_button, sub_row};
use super::{SettingsState, SettingsView};

/// Render the Privacy page.
pub fn render_privacy(
    view: &SettingsView,
    p: &'static Palette,
    window: &Window,
    cx: &mut Context<SettingsView>,
) -> Div {
    let s = &view.state;
    page(s, StringKey::SetPrivacy, StringKey::SetPrivacyPageSub)
        .children(local_only(s, cx))
        .children(emails(s, cx))
        .children(encryption(view, p, cx))
        .children(
            section(s, StringKey::SetLockHead).children(render_app_lock_rows(view, p, window, cx)),
        )
        .when(s.expert, |el| {
            el.children(
                expert_section(s, StringKey::SetConnectionsHead).child(block(
                    s,
                    "connections",
                    render_network_connections_table(view, p),
                )),
            )
        })
}

fn local_only(s: &SettingsState, cx: &mut Context<SettingsView>) -> Group {
    section(s, StringKey::SetLocalOnlyHead).child(toggle(
        s,
        "localOnly",
        (StringKey::SetLocalOnly, StringKey::SetLocalOnlyDesc),
        s.local_only,
        |s| &mut s.local_only,
        cx,
    ))
}

/// What a sender can learn from a mail that is opened.
fn emails(s: &SettingsState, cx: &mut Context<SettingsView>) -> Group {
    section(s, StringKey::SetEmailsHead)
        .child(toggle(
            s,
            "remoteImages",
            (StringKey::SetBlockImages, StringKey::SetBlockImagesDesc),
            s.block_images,
            |s| &mut s.block_images,
            cx,
        ))
        .when(s.block_images, |el| {
            el.child(sub_row(toggle(
                s,
                "verifiedOnly",
                (StringKey::SetVerifiedOnly, StringKey::SetVerifiedOnlyDesc),
                s.verified_only,
                |s| &mut s.verified_only,
                cx,
            )))
        })
        .child(toggle(
            s,
            "linkTracking",
            (StringKey::SetLinkTracking, StringKey::SetLinkTrackingDesc),
            s.strip_tracking,
            |s| &mut s.strip_tracking,
            cx,
        ))
        .child(toggle(
            s,
            "hideNotify",
            (StringKey::SetHideNotify, StringKey::SetHideNotifyDesc),
            s.hide_notify,
            |s| &mut s.hide_notify,
            cx,
        ))
}

/// A setting of the encryption with a few named choices.
fn key_choice<T: Copy + PartialEq + 'static>(
    s: &SettingsState,
    id: &'static str,
    (label, note): (StringKey, StringKey),
    choices: &[(T, StringKey)],
    current: T,
    pick: fn(&mut SettingsView, T, &mut Context<SettingsView>),
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    setting(s, id, t(s.language, label))
        .desc(t(s.language, note))
        .control(choice(s, id, choices, current, pick, cx))
}

const ON_OFF: [(bool, StringKey); 2] = [(true, StringKey::PgpOn), (false, StringKey::PgpOff)];

fn encryption(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    section(s, StringKey::SetEncryption)
        .child(block(s, "pgpKeys", view.pgp_keys(p, cx)))
        .child(key_choice(
            s,
            "pgp.encryptDefault",
            (StringKey::PgpEncryptHead, StringKey::PgpEncryptNote),
            &[
                (true, StringKey::PgpEncryptAuto),
                (false, StringKey::PgpEncryptAsk),
            ],
            s.pgp_encrypt_default,
            |view, on, _| view.state.pgp_encrypt_default = on,
            cx,
        ))
        .when(s.expert && !view.own_pgp_keys.is_empty(), |el| {
            el.children(own_key_choices(s, cx))
        })
        .when(s.expert, |el| {
            el.children(expert_key_choices(s, cx)).child(block(
                s,
                "smime",
                view.smime_certificates(p, cx),
            ))
        })
}

/// What only matters to someone with an OpenPGP key.
fn own_key_choices(s: &SettingsState, cx: &mut Context<SettingsView>) -> [SettingRow; 2] {
    [
        key_choice(
            s,
            "pgp.autocrypt",
            (StringKey::PgpAutocryptHead, StringKey::PgpAutocryptNote),
            &ON_OFF,
            s.pgp_autocrypt,
            |view, on, _| view.state.pgp_autocrypt = on,
            cx,
        )
        .expert(),
        key_choice(
            s,
            "pgp.postQuantum",
            (StringKey::PgpPqHead, StringKey::PgpPqNote),
            &ON_OFF,
            s.pgp_post_quantum,
            |view, on, _| view.state.pgp_post_quantum = on,
            cx,
        )
        .expert(),
    ]
}

fn expert_key_choices(s: &SettingsState, cx: &mut Context<SettingsView>) -> [SettingRow; 3] {
    [
        key_choice(
            s,
            "pgp.keyLookup",
            (StringKey::PgpLookupHead, StringKey::PgpLookupNote),
            &[
                (KeyLookup::WkdAndKeyserver, StringKey::PgpLookupAll),
                (KeyLookup::Wkd, StringKey::PgpLookupWkd),
                (KeyLookup::Off, StringKey::PgpLookupOff),
            ],
            s.pgp_key_lookup,
            |view, lookup, _| view.state.pgp_key_lookup = lookup,
            cx,
        )
        .expert(),
        key_choice(
            s,
            "pgp.aiPolicy",
            (StringKey::PgpAiHead, StringKey::PgpAiNote),
            &[
                (AiPolicy::Local, StringKey::PgpAiLocal),
                (AiPolicy::Off, StringKey::PgpAiOff),
                (AiPolicy::All, StringKey::PgpAiAll),
            ],
            s.pgp_ai_policy,
            |view, policy, _| view.state.pgp_ai_policy = policy,
            cx,
        )
        .expert(),
        key_choice(
            s,
            "smime.sign",
            (StringKey::SmimeSignHead, StringKey::SmimeSignNote),
            &ON_OFF,
            s.smime_sign,
            |view, on, _| view.state.smime_sign = on,
            cx,
        )
        .expert(),
    ]
}

/// Render the Help page.
pub fn render_help(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let s = &view.state;
    page(s, StringKey::SetHelp, StringKey::SetHelpSub)
        .children(help(s, p, cx))
        .when(s.expert, |el| {
            el.children(expert_section(s, StringKey::DiagTitle).child(block(
                s,
                "diagnostics",
                diagnostics_panel::render(view, p, cx),
            )))
        })
}

fn help(s: &SettingsState, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let lang = s.language;
    let shortcuts = link_button(p, "show-shortcuts", t(lang, StringKey::SetShow))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsAction::ShowHelp)));
    let report = link_button(p, "report-problem", t(lang, StringKey::SetReport))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsAction::ReportProblem)));
    let report_text = t(lang, StringKey::ReportSettingsText);
    let report_desc: SharedString = if s.error_count > 0 {
        let count = [("n", &*s.error_count.to_string())];
        let errors = fmt(lang, StringKey::ReportSettingsCount, &count);
        format!("{report_text} {errors}").into()
    } else {
        report_text.into()
    };
    section(s, StringKey::SetHelpHead)
        .child(
            setting(s, "shortcuts", t(lang, StringKey::SetShortcuts))
                .desc(t(lang, StringKey::SetShortcutsDesc))
                .control(shortcuts),
        )
        .child(
            setting(s, "report", t(lang, StringKey::ReportTitle))
                .desc(report_desc)
                .control(report),
        )
}
