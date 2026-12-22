//! Settings › Privacy & security and Settings › Help.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, rgb};

use ferripost_core::i18n::{StringKey, fmt, t};

use crate::theme::Palette;

use super::rows::{
    NoteTone, block_row, link_text, note_line, org_locked_badge, page_head, section_header,
    segment, segmented_track, setting_row, sub_row, switch_track,
};
use super::{SettingsState, SettingsView};

/// The app-lock idle timeout choices in minutes (`APP_LOCK_MINUTES`).
pub const APP_LOCK_MINUTES: [u32; 5] = [0, 1, 5, 15, 60];

/// A setting with a few named choices, or the badge of the organization that
/// decides it.
#[allow(clippy::too_many_arguments)]
fn choice_row<T: Copy + PartialEq + 'static>(
    s: &SettingsState,
    p: &'static Palette,
    (id, expert): (&'static str, bool),
    (label, note): (StringKey, StringKey),
    choices: &[(T, StringKey)],
    current: T,
    set: fn(&mut SettingsState, T),
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = s.language;
    let control = if s.is_locked(id) {
        org_locked_badge(p, lang).into_any_element()
    } else {
        let choices = choices
            .iter()
            .enumerate()
            .map(|(i, &(value, label))| {
                let name = SharedString::from(format!("{id}-{i}"));
                div()
                    .id(name.clone())
                    .debug_selector(move || name.to_string())
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        set(&mut view.state, value);
                        cx.notify();
                    }))
                    .child(segment(p, s.theme, t(lang, label), value == current, false))
                    .into_any_element()
            })
            .collect();
        segmented_track(p, s.theme, choices).into_any_element()
    };
    setting_row(
        p,
        lang,
        id,
        t(lang, label),
        Some(t(lang, note)),
        expert,
        s.focused_setting == id,
        Some(control),
        None,
    )
    .into_any_element()
}

/// A toggle row: label left, switch right.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    s: &SettingsState,
    p: &'static Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
    expert: bool,
    checked: bool,
    disabled: bool,
    locked: bool,
    on_toggle: impl Fn(&mut SettingsView) + 'static + Clone,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = s.language;
    let control: AnyElement = if locked {
        org_locked_badge(p, lang).into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("toggle-{id}")))
            .cursor_pointer()
            .when(!disabled, |el| {
                el.on_click(cx.listener(move |view, _, _, cx| {
                    on_toggle(view);
                    cx.notify();
                }))
            })
            .child(switch_track(p, checked, disabled))
            .into_any_element()
    };
    setting_row(
        p,
        lang,
        id,
        label,
        desc,
        expert,
        s.focused_setting == id,
        Some(control),
        None,
    )
    .into_any_element()
}

/// Render the Privacy page.
pub fn render_privacy(
    view: &SettingsView,
    p: &'static Palette,
    _window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let expert = s.expert;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetPrivacy),
        t(lang, StringKey::SetPrivacyPageSub),
    ));

    // ── Local only kill-switch ──────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetLocalOnlyHead),
        false,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "localOnly",
        t(lang, StringKey::SetLocalOnly),
        Some(t(lang, StringKey::SetLocalOnlyDesc)),
        false,
        s.local_only,
        false,
        false,
        |view| view.state.local_only = !view.state.local_only,
        cx,
    ));

    // ── Email privacy ───────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetEmailsHead),
        false,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "remoteImages",
        t(lang, StringKey::SetBlockImages),
        Some(t(lang, StringKey::SetBlockImagesDesc)),
        false,
        s.block_images,
        false,
        false,
        |view| view.state.block_images = !view.state.block_images,
        cx,
    ));
    if s.block_images {
        page = page.child(sub_row(toggle_row(
            s,
            p,
            "verifiedOnly",
            t(lang, StringKey::SetVerifiedOnly),
            Some(t(lang, StringKey::SetVerifiedOnlyDesc)),
            false,
            s.verified_only,
            false,
            false,
            |view| view.state.verified_only = !view.state.verified_only,
            cx,
        )));
    }
    page = page.child(toggle_row(
        s,
        p,
        "linkTracking",
        t(lang, StringKey::SetLinkTracking),
        Some(t(lang, StringKey::SetLinkTrackingDesc)),
        false,
        s.strip_tracking,
        false,
        false,
        |view| view.state.strip_tracking = !view.state.strip_tracking,
        cx,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "hideNotify",
        t(lang, StringKey::SetHideNotify),
        Some(t(lang, StringKey::SetHideNotifyDesc)),
        false,
        s.hide_notify,
        false,
        false,
        |view| view.state.hide_notify = !view.state.hide_notify,
        cx,
    ));

    // ── Encryption ──────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetEncryption),
        false,
    ));
    page = page.child(block_row(
        p,
        "pgpKeys",
        s.focused_setting == "pgpKeys",
        view.pgp_keys(p, cx).into_any_element(),
    ));
    page = page.child(choice_row(
        s,
        p,
        ("pgp.encryptDefault", false),
        (StringKey::PgpEncryptHead, StringKey::PgpEncryptNote),
        &[
            (true, StringKey::PgpEncryptAuto),
            (false, StringKey::PgpEncryptAsk),
        ],
        s.pgp_encrypt_default,
        |s, value| s.pgp_encrypt_default = value,
        cx,
    ));
    const ON_OFF: [(bool, StringKey); 2] = [(true, StringKey::PgpOn), (false, StringKey::PgpOff)];
    if expert && !view.own_pgp_keys.is_empty() {
        page = page.child(choice_row(
            s,
            p,
            ("pgp.autocrypt", true),
            (StringKey::PgpAutocryptHead, StringKey::PgpAutocryptNote),
            &ON_OFF,
            s.pgp_autocrypt,
            |s, value| s.pgp_autocrypt = value,
            cx,
        ));
        page = page.child(choice_row(
            s,
            p,
            ("pgp.postQuantum", true),
            (StringKey::PgpPqHead, StringKey::PgpPqNote),
            &ON_OFF,
            s.pgp_post_quantum,
            |s, value| s.pgp_post_quantum = value,
            cx,
        ));
    }
    if expert {
        page = page.child(choice_row(
            s,
            p,
            ("pgp.keyLookup", true),
            (StringKey::PgpLookupHead, StringKey::PgpLookupNote),
            &[
                (2, StringKey::PgpLookupAll),
                (1, StringKey::PgpLookupWkd),
                (0, StringKey::PgpLookupOff),
            ],
            s.pgp_key_lookup,
            |s, value| s.pgp_key_lookup = value,
            cx,
        ));
        page = page.child(choice_row(
            s,
            p,
            ("pgp.aiPolicy", true),
            (StringKey::PgpAiHead, StringKey::PgpAiNote),
            &[
                (1, StringKey::PgpAiLocal),
                (0, StringKey::PgpAiOff),
                (2, StringKey::PgpAiAll),
            ],
            s.pgp_ai_policy,
            |s, value| s.pgp_ai_policy = value,
            cx,
        ));
        page = page.child(choice_row(
            s,
            p,
            ("smime.sign", true),
            (StringKey::SmimeSignHead, StringKey::SmimeSignNote),
            &ON_OFF,
            s.smime_sign,
            |s, value| s.smime_sign = value,
            cx,
        ));
        page = page.child(block_row(
            p,
            "smime",
            s.focused_setting == "smime",
            view.smime_certificates(p, cx).into_any_element(),
        ));
    }

    // ── App lock ────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetLockHead),
        false,
    ));
    for r in super::app_lock::render_app_lock_rows(view, p, _window, cx) {
        page = page.child(r.into_any_element());
    }

    // ── Expert: network connections ─────────────────────────────
    if expert {
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetConnectionsHead),
            true,
        ));
        page = page.child(
            block_row(
                p,
                "connections",
                s.focused_setting == "connections",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .fs_sm()
                            .text_color(rgb(p.text2))
                            .child(t(lang, StringKey::TechNetTitle)),
                    )
                    .child(
                        div()
                            .fs_sm()
                            .text_color(rgb(p.text3))
                            .child(t(lang, StringKey::TechNetCap)),
                    )
                    .child(super::network_diag::render_network_connections_table(
                        view, p,
                    ))
                    .into_any_element(),
            )
            .into_any_element(),
        );
    }

    let _ = APP_LOCK_MINUTES;
    page.into_any_element()
}

/// Render the Help page.
pub fn render_help(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let expert = s.expert;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetHelp),
        t(lang, StringKey::SetHelpSub),
    ));

    // ── Help ────────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetHelpHead),
        false,
    ));
    // Keyboard shortcuts.
    page = page.child(
        setting_row(
            p,
            lang,
            "shortcuts",
            t(lang, StringKey::SetShortcuts),
            Some(t(lang, StringKey::SetShortcutsDesc)),
            false,
            s.focused_setting == "shortcuts",
            Some(
                div()
                    .id("show-shortcuts")
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.help_open = true;
                        cx.notify();
                    }))
                    .child(link_text(p, t(lang, StringKey::SetShow), false, false))
                    .into_any_element(),
            ),
            None,
        )
        .into_any_element(),
    );
    // Report a problem (with scrubbed error count).
    let report_desc = if s.error_count > 0 {
        format!(
            "{} {}",
            t(lang, StringKey::ReportSettingsText),
            fmt(
                lang,
                StringKey::ReportSettingsCount,
                &[("n", &s.error_count.to_string())],
            )
        )
    } else {
        t(lang, StringKey::ReportSettingsText).to_owned()
    };
    page = page.child(
        setting_row(
            p,
            lang,
            "report",
            t(lang, StringKey::ReportTitle),
            Some(&report_desc),
            false,
            s.focused_setting == "report",
            Some(
                div()
                    .id("report-problem")
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.report_open = true;
                        cx.notify();
                    }))
                    .child(link_text(p, t(lang, StringKey::SetReport), false, false))
                    .into_any_element(),
            ),
            None,
        )
        .into_any_element(),
    );

    // ── Expert: diagnostics ─────────────────────────────────────
    if expert {
        page = page.child(section_header(p, lang, t(lang, StringKey::DiagTitle), true));
        page = page.child(
            block_row(
                p,
                "diagnostics",
                s.focused_setting == "diagnostics",
                super::network_diag::render_diagnostics_panel(view, p, cx).into_any_element(),
            )
            .into_any_element(),
        );
    }

    let _ = note_line;
    let _ = NoteTone::Plain;
    page.into_any_element()
}
