//! Settings › Privacy & security and Settings › Help.

use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, px, rgb};

use ferripost_core::i18n::{StringKey, fmt, t};

use crate::theme::Palette;

use super::rows::{
    MIN_FONT, NoteTone, block_row, link_text, note_line, org_locked_badge, page_head,
    section_header, segment, segmented_track, setting_row, switch_track,
};
use super::{SettingsState, SettingsView};

/// The app-lock idle timeout choices in minutes (`APP_LOCK_MINUTES`).
pub const APP_LOCK_MINUTES: [u32; 5] = [0, 1, 5, 15, 60];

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
            .child(switch_track(p, s.theme, checked, disabled))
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
        page = page.child(toggle_row(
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
        ));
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
    // OpenPGP own keys & peer keys with interactive actions + PQ badge.
    page = page.child(
        block_row(
            p,
            "pgpKeys",
            s.focused_setting == "pgpKeys",
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.text2))
                                .child(t(lang, StringKey::PgpIntro)),
                        )
                        .child(
                            div()
                                .px_1()
                                .rounded(px(3.))
                                .bg(rgb(p.accent_subtle))
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.accent))
                                .child(t(lang, StringKey::PgpPqBadge)),
                        ),
                )
                .child(super::encryption::render_pgp_keys_panel(view, p, cx))
                .into_any_element(),
        )
        .into_any_element(),
    );
    // Encrypt-by-default: org-policy lockable.
    let encrypt_locked = s.is_locked("pgp.encryptDefault");
    page = page.child(toggle_row(
        s,
        p,
        "pgp.encryptDefault",
        t(lang, StringKey::PgpEncryptHead),
        None,
        false,
        s.pgp_encrypt_default,
        encrypt_locked,
        encrypt_locked,
        |view| view.state.pgp_encrypt_default = !view.state.pgp_encrypt_default,
        cx,
    ));
    if expert {
        let autocrypt_locked = s.is_locked("pgp.autocrypt");
        page = page.child(toggle_row(
            s,
            p,
            "pgp.autocrypt",
            t(lang, StringKey::PgpAutocryptHead),
            Some(t(lang, StringKey::PgpAutocryptNote)),
            true,
            s.pgp_autocrypt,
            autocrypt_locked,
            autocrypt_locked,
            |view| view.state.pgp_autocrypt = !view.state.pgp_autocrypt,
            cx,
        ));
        let pq_locked = s.is_locked("pgp.postQuantum");
        page = page.child(toggle_row(
            s,
            p,
            "pgp.postQuantum",
            t(lang, StringKey::PgpPqHead),
            Some(t(lang, StringKey::PgpPqNote)),
            true,
            s.pgp_post_quantum,
            pq_locked,
            pq_locked,
            |view| view.state.pgp_post_quantum = !view.state.pgp_post_quantum,
            cx,
        ));
        // OpenPGP key lookup (WKD/keyserver): org-policy lockable enum.
        let lookup_locked = s.is_locked("pgp.keyLookup");
        let lookup_options: Vec<AnyElement> = [
            (2u8, StringKey::PgpLookupAll),
            (1u8, StringKey::PgpLookupWkd),
            (0u8, StringKey::PgpLookupOff),
        ]
        .into_iter()
        .map(|(value, label_key)| {
            let selected = s.pgp_key_lookup == value;
            div()
                .id(SharedString::from(format!("lookup-{value}")))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.state.pgp_key_lookup = value;
                    cx.notify();
                }))
                .child(segment(
                    p,
                    s.theme,
                    t(lang, label_key),
                    selected,
                    lookup_locked,
                ))
                .into_any_element()
        })
        .collect();
        page = page.child(
            setting_row(
                p,
                lang,
                "pgp.keyLookup",
                t(lang, StringKey::PgpLookupHead),
                Some(t(lang, StringKey::PgpLookupNote)),
                true,
                s.focused_setting == "pgp.keyLookup",
                if lookup_locked {
                    Some(org_locked_badge(p, lang).into_any_element())
                } else {
                    Some(segmented_track(p, s.theme, lookup_options).into_any_element())
                },
                None,
            )
            .into_any_element(),
        );
        // AI policy for encrypted mail (Off / Local / All): org-policy lockable.
        let ai_policy_locked = s.is_locked("pgp.aiPolicy");
        let ai_policy_options: Vec<AnyElement> = [
            (0u8, StringKey::PgpAiOff),
            (1u8, StringKey::PgpAiLocal),
            (2u8, StringKey::PgpAiAll),
        ]
        .into_iter()
        .map(|(value, label_key)| {
            let selected = s.pgp_ai_policy == value;
            div()
                .id(SharedString::from(format!("ai-policy-{value}")))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.state.pgp_ai_policy = value;
                    cx.notify();
                }))
                .child(segment(
                    p,
                    s.theme,
                    t(lang, label_key),
                    selected,
                    ai_policy_locked,
                ))
                .into_any_element()
        })
        .collect();
        page = page.child(
            setting_row(
                p,
                lang,
                "pgp.aiPolicy",
                t(lang, StringKey::PgpAiHead),
                Some(t(lang, StringKey::PgpAiNote)),
                true,
                s.focused_setting == "pgp.aiPolicy",
                if ai_policy_locked {
                    Some(org_locked_badge(p, lang).into_any_element())
                } else {
                    Some(segmented_track(p, s.theme, ai_policy_options).into_any_element())
                },
                None,
            )
            .into_any_element(),
        );
        page = page.child(toggle_row(
            s,
            p,
            "smime.sign",
            t(lang, StringKey::SmimeSignHead),
            Some(t(lang, StringKey::SmimeSignNote)),
            true,
            s.smime_sign,
            false,
            false,
            |view| view.state.smime_sign = !view.state.smime_sign,
            cx,
        ));
        // S/MIME certificates.
        page = page.child(
            block_row(
                p,
                "smime",
                s.focused_setting == "smime",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .child(t(lang, StringKey::SmimeCertsHead)),
                    )
                    .child(super::encryption::render_smime_certs_panel(view, p, cx))
                    .into_any_element(),
            )
            .into_any_element(),
        );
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
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .child(t(lang, StringKey::TechNetTitle)),
                    )
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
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
