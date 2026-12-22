//! OpenPGP & S/MIME key/certificate management controls for Settings › Privacy

use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text};
use crate::theme::Palette;

fn short_fpr(fpr: &str) -> String {
    let tail: String = fpr
        .chars()
        .rev()
        .take(16)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    tail.as_bytes()
        .chunks(4)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn render_pgp_keys_panel(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let mut box_el = div()
        .debug_selector(|| "pgp-keys-panel".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_2();

    // Per-account own keys
    for acc in &view.state.accounts {
        let acc_id = acc.id as i64;
        let own = view
            .own_pgp_keys
            .iter()
            .find(|k| k.account_id == Some(acc_id));

        if let Some(key) = own {
            let fpr = key.fingerprint.clone();
            let fpr_b = fpr.clone();
            let fpr_p = fpr.clone();
            let fpr_e = fpr.clone();
            let fpr_d = fpr.clone();
            let armed = view.pgp_delete_armed.as_deref() == Some(fpr.as_str());

            box_el = box_el.child(
                div()
                    .debug_selector(move || format!("pgp-own-{acc_id}"))
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(MIN_FONT))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(p.text))
                                            .child(acc.email.clone()),
                                    )
                                    .when(key.has_pq, |el| {
                                        el.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(p.accent_subtle))
                                                .text_size(px(MIN_FONT))
                                                .text_color(rgb(p.accent))
                                                .child(t(lang, StringKey::PgpPqBadge)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(p.text3))
                                    .child(short_fpr(&fpr)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .id(("pgp-backup", acc.id))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SettingsAction::PgpExportBackup {
                                            fingerprint: fpr_b.clone(),
                                        });
                                    }))
                                    .child(link_text(
                                        p,
                                        t(lang, StringKey::PgpBackup),
                                        false,
                                        false,
                                    )),
                            )
                            .child(
                                div()
                                    .id(("pgp-export-pub", acc.id))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SettingsAction::PgpExportPublic {
                                            fingerprint: fpr_p.clone(),
                                        });
                                    }))
                                    .child(link_text(
                                        p,
                                        t(lang, StringKey::PgpExportPublic),
                                        false,
                                        false,
                                    )),
                            )
                            .when(key.expired || key.expires_label.is_some(), |el| {
                                el.child(
                                    div()
                                        .id(("pgp-extend", acc.id))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(SettingsAction::PgpExtend {
                                                fingerprint: fpr_e.clone(),
                                            });
                                        }))
                                        .child(link_text(
                                            p,
                                            t(lang, StringKey::PgpExtend),
                                            false,
                                            false,
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .id(("pgp-del", acc.id))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if armed {
                                            v.pgp_delete_armed = None;
                                            cx.emit(SettingsAction::PgpDeleteOwn {
                                                fingerprint: fpr_d.clone(),
                                            });
                                        } else {
                                            v.pgp_delete_armed = Some(fpr_d.clone());
                                        }
                                        cx.notify();
                                    }))
                                    .child(link_text(
                                        p,
                                        t(
                                            lang,
                                            if armed {
                                                StringKey::PgpDeleteConfirm
                                            } else {
                                                StringKey::PgpDelete
                                            },
                                        ),
                                        true,
                                        false,
                                    )),
                            ),
                    ),
            );
        } else {
            box_el = box_el.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_1()
                    .child(
                        div()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .child(acc.email.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .id(("pgp-gen", acc.id))
                                    .debug_selector(move || format!("pgp-gen-{acc_id}"))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SettingsAction::PgpGenerate { account_id: acc_id });
                                    }))
                                    .child(link_text(
                                        p,
                                        t(lang, StringKey::PgpGenerate),
                                        false,
                                        false,
                                    )),
                            )
                            .child(
                                div()
                                    .id(("pgp-imp-open", acc.id))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |v, _, window, cx| {
                                        v.pgp_import_account = Some(acc_id);
                                        v.pgp_import_armored.clear();
                                        v.pgp_import_pass = Zeroizing::new(String::new());
                                        window.focus(&v.pgp_import_focus[0]);
                                        cx.notify();
                                    }))
                                    .child(link_text(
                                        p,
                                        t(lang, StringKey::PgpImportOwn),
                                        false,
                                        false,
                                    )),
                            ),
                    ),
            );
        }
    }

    // Recovery code banner after backup export
    if let Some(code) = &view.pgp_recovery_code {
        box_el = box_el.child(
            div()
                .debug_selector(|| "pgp-recovery-banner".into())
                .p_2p5()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.accent))
                .bg(rgb(p.accent_subtle))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(MIN_FONT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(code.clone()),
                )
                .child(
                    div()
                        .id("pgp-recovery-done")
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.pgp_recovery_code = None;
                            cx.notify();
                        }))
                        .child(link_text(
                            p,
                            t(lang, StringKey::PgpRecoveryDone),
                            false,
                            false,
                        )),
                ),
        );
    }

    // Inline own-key import box
    if let Some(acc_id) = view.pgp_import_account {
        let masked = "•".repeat(view.pgp_import_pass.chars().count());
        let has_armor = !view.pgp_import_armored.trim().is_empty();
        box_el = box_el.child(
            div()
                .p_2p5()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.accent))
                .bg(rgb(p.content))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .id("pgp-imp-armor")
                        .track_focus(&view.pgp_import_focus[0])
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(if has_armor { p.text } else { p.text3 }))
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| {
                            window.focus(&v.pgp_import_focus[0]);
                        }))
                        .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                            if crate::keyboard::edit_form_field(&mut v.pgp_import_armored, ev, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(if has_armor {
                            "-----BEGIN PGP PRIVATE KEY BLOCK----- …".to_owned()
                        } else {
                            t(lang, StringKey::PgpImportOwn).to_owned()
                        }),
                )
                .child(
                    div()
                        .id("pgp-imp-pass")
                        .track_focus(&view.pgp_import_focus[1])
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(if masked.is_empty() { p.text3 } else { p.text }))
                        .cursor_text()
                        .on_click(cx.listener(|v, _, window, _| {
                            window.focus(&v.pgp_import_focus[1]);
                        }))
                        .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                            if crate::keyboard::edit_form_field(&mut v.pgp_import_pass, ev, cx) {
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(if masked.is_empty() {
                            t(lang, StringKey::IvOptional).to_owned()
                        } else {
                            masked
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .id("pgp-imp-submit")
                                .when(has_armor, |el| {
                                    el.cursor_pointer()
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            let armored = Zeroizing::new(std::mem::take(
                                                &mut v.pgp_import_armored,
                                            ));
                                            let pass = if v.pgp_import_pass.is_empty() {
                                                None
                                            } else {
                                                Some(std::mem::replace(
                                                    &mut v.pgp_import_pass,
                                                    Zeroizing::new(String::new()),
                                                ))
                                            };
                                            v.pgp_import_account = None;
                                            cx.emit(SettingsAction::PgpImportOwn {
                                                account_id: acc_id,
                                                armored,
                                                passphrase: pass,
                                            });
                                            cx.notify();
                                        }))
                                })
                                .child(link_text(
                                    p,
                                    t(lang, StringKey::PgpImportOwn),
                                    false,
                                    !has_armor,
                                )),
                        )
                        .child(
                            div()
                                .id("pgp-imp-cancel")
                                .cursor_pointer()
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.pgp_import_account = None;
                                    v.pgp_import_armored.clear();
                                    v.pgp_import_pass = Zeroizing::new(String::new());
                                    cx.notify();
                                }))
                                .child(link_text(p, t(lang, StringKey::Cancel), false, false)),
                        ),
                ),
        );
    }

    // Peer keys summary & toggle
    let peer_count = view.peer_pgp_keys.len();
    let peers_open = view.pgp_peers_open;
    box_el = box_el.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .pt_1()
            .child(
                div()
                    .id("pgp-peers-toggle")
                    .cursor_pointer()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.text2))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.pgp_peers_open = !v.pgp_peers_open;
                        cx.notify();
                    }))
                    .child(format!(
                        "{} {}",
                        if peers_open { "▾" } else { "▸" },
                        i18n::fmt(
                            lang,
                            StringKey::PgpPeerKeys,
                            &[("n", &peer_count.to_string())]
                        )
                    )),
            )
            .child(
                div()
                    .id("pgp-peer-import")
                    .cursor_pointer()
                    .on_click(cx.listener(|_, _, _, cx| {
                        if let Some(clip) = cx.read_from_clipboard().and_then(|c| c.text())
                            && !clip.trim().is_empty()
                        {
                            cx.emit(SettingsAction::PgpImportPeer { armored: clip });
                        }
                    }))
                    .child(link_text(
                        p,
                        t(lang, StringKey::PgpImportPeer),
                        false,
                        false,
                    )),
            ),
    );
    if peers_open {
        for peer in &view.peer_pgp_keys {
            box_el = box_el.child(
                div()
                    .pl_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(MIN_FONT))
                    .child(div().text_color(rgb(p.text)).child(peer.address.clone()))
                    .child(div().text_color(rgb(p.text3)).child(format!(
                        "{} · {}",
                        short_fpr(&peer.fingerprint),
                        peer.source
                    ))),
            );
        }
    }

    box_el
}

pub fn render_smime_certs_panel(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let mut panel = div()
        .debug_selector(|| "smime-certs-panel".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5();

    for (i, cert) in view.smime_certs.iter().enumerate() {
        let fpr = cert.fingerprint.clone();
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.raised))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(cert.subject.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.text3))
                                .child(format!("{} · {}", cert.issuer, cert.valid_until)),
                        ),
                )
                .child(
                    div()
                        .id(("smime-rm", i))
                        .cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SettingsAction::SmimeDelete {
                                fingerprint: fpr.clone(),
                            });
                        }))
                        .child(link_text(p, t(lang, StringKey::SmimeRemove), true, false)),
                ),
        );
    }

    let masked = "•".repeat(view.smime_pass.chars().count());
    panel.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("smime-p12-pass")
                    .track_focus(&view.smime_pass_focus)
                    .w(px(180.))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if masked.is_empty() { p.text3 } else { p.text }))
                    .cursor_text()
                    .on_click(cx.listener(|v, _, window, _| {
                        window.focus(&v.smime_pass_focus);
                    }))
                    .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                        if crate::keyboard::edit_form_field(&mut v.smime_pass, ev, cx) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(if masked.is_empty() {
                        t(lang, StringKey::CalPassPh).to_owned()
                    } else {
                        masked
                    }),
            )
            .child(
                div()
                    .id("smime-import")
                    .debug_selector(|| "smime-import".into())
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, _, cx| {
                        let pw =
                            std::mem::replace(&mut v.smime_pass, Zeroizing::new(String::new()));
                        cx.emit(SettingsAction::SmimeImportP12 { password: pw });
                        cx.notify();
                    }))
                    .child(link_text(p, t(lang, StringKey::SmimeImport), false, false)),
            ),
    )
}
