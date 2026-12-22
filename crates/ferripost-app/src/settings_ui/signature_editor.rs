//! Interactive structured signature builder for Settings › Accounts

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{
    ALL_SIGNATURE_BLOCKS, SIGNATURE_BG_SWATCHES, SignatureConfig, SignatureImagePos,
    SignatureImageShape, render_signature_text,
};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::MIN_FONT;
use crate::text_edit::TextField;
use crate::theme::Palette;

fn block_label(lang: ferripost_core::Language, kind: &str) -> &'static str {
    match kind {
        "name" => t(lang, StringKey::SigBlockName),
        "title" => t(lang, StringKey::SigBlockTitle),
        "studio" => t(lang, StringKey::SigBlockStudio),
        "phone" => t(lang, StringKey::SigBlockPhone),
        "website" => t(lang, StringKey::SigBlockWebsite),
        "address" => t(lang, StringKey::SigBlockAddress),
        "claim" => t(lang, StringKey::SigBlockClaim),
        "rule" => t(lang, StringKey::SigBlockRule),
        _ => t(lang, StringKey::SigBlockName),
    }
}

pub fn render_signature_editor(
    view: &SettingsView,
    account_id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let cfg = view
        .signature_configs
        .get(&account_id)
        .cloned()
        .unwrap_or_else(|| {
            let name = view
                .state
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .map(|a| a.name.as_str())
                .unwrap_or("");
            SignatureConfig::with_default_name(name)
        });
    let active_block = view.sig_editing_block.clone();
    let preview_lines = render_signature_text(&cfg);

    let mut box_el = div()
        .debug_selector(move || format!("sig-editor-{account_id}"))
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .mt_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised));

    // Active blocks list with reorder ↑ / ↓, inline text edit, and remove ×.
    for (idx, block) in cfg.blocks.iter().enumerate() {
        let block_id = block.clone();
        let val = cfg.value(block).to_owned();
        let is_editing = active_block.as_ref() == Some(&(account_id, block.clone()));
        let len = cfg.blocks.len();

        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .w(px(84.))
                    .text_size(px(MIN_FONT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text3))
                    .child(block_label(lang, block)),
            );

        if block == "rule" {
            row = row.child(div().flex_1().h(px(1.)).bg(rgb(p.border)));
        } else {
            let b_click = block_id.clone();
            let b_key = block_id.clone();
            let display = if val.is_empty() {
                block_label(lang, block).to_owned()
            } else {
                val.clone()
            };
            row = row.child(
                div()
                    .id(("sig-field", (account_id * 32) + idx as u64))
                    .flex_1()
                    .map(|el| {
                        if is_editing {
                            el.on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                                v.handle_sig_block_key(ev, cx);
                            }))
                            .child(
                                TextField::bound(&view.sig_field_focus, &val, p, cx, {
                                    move |v, text, cx| v.set_sig_value(account_id, &b_key, text, cx)
                                })
                                .placeholder(block_label(lang, block))
                                .boxed(),
                            )
                        } else {
                            el.px_2p5()
                                .py_1p5()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .bg(rgb(p.raised))
                                .text_sm()
                                .text_color(rgb(if val.is_empty() { p.text3 } else { p.text }))
                                .cursor_text()
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    v.focus_sig_block(account_id, b_click.clone(), window, cx);
                                }))
                                .child(display)
                        }
                    }),
            );
        }

        // Move up / down / remove buttons
        row = row
            .child(
                div()
                    .id(("sig-up", (account_id * 32) + idx as u64))
                    .cursor_pointer()
                    .px_1()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if idx > 0 { p.text2 } else { p.text3 }))
                    .when(idx > 0, |el| {
                        el.on_click(cx.listener(move |v, _, _, cx| {
                            v.move_sig_block(account_id, idx, -1, cx);
                        }))
                    })
                    .child("↑"),
            )
            .child(
                div()
                    .id(("sig-dn", (account_id * 32) + idx as u64))
                    .cursor_pointer()
                    .px_1()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if idx + 1 < len { p.text2 } else { p.text3 }))
                    .when(idx + 1 < len, |el| {
                        el.on_click(cx.listener(move |v, _, _, cx| {
                            v.move_sig_block(account_id, idx, 1, cx);
                        }))
                    })
                    .child("↓"),
            )
            .child(
                div()
                    .id(("sig-rm", (account_id * 32) + idx as u64))
                    .cursor_pointer()
                    .px_1()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.danger))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.remove_sig_block(account_id, idx, cx);
                    }))
                    .child("×"),
            );

        box_el = box_el.child(row);
    }

    // Add-block pills for unused blocks.
    let available: Vec<&'static str> = ALL_SIGNATURE_BLOCKS
        .iter()
        .copied()
        .filter(|b| *b == "rule" || !cfg.blocks.iter().any(|x| x == b))
        .collect();
    if !available.is_empty() {
        box_el = box_el.child(div().flex().flex_wrap().gap_1p5().pt_1().children(
            available.into_iter().enumerate().map(|(i, kind)| {
                div()
                    .id(("sig-add", (account_id * 16) + i as u64))
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(p.border))
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.accent))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.add_sig_block(account_id, kind, cx);
                    }))
                    .child(format!("+ {}", block_label(lang, kind)))
            }),
        ));
    }

    // Image / logo controls: toggle, pick image, shape, position, background swatches.
    let img_on = cfg.img;
    let has_img = cfg.img_data.is_some();
    box_el = box_el.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .pt_1()
            .child(
                div()
                    .id(("sig-img-toggle", account_id))
                    .cursor_pointer()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(if img_on { p.accent } else { p.border }))
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if img_on { p.accent } else { p.text2 }))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.mutate_sig(account_id, |c| c.img = !c.img, cx);
                    }))
                    .child(t(lang, StringKey::SigBlockImg)),
            )
            .when(img_on, |el| {
                el.child(
                    div()
                        .id(("sig-img-pick", account_id))
                        .cursor_pointer()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SettingsAction::PickSignatureImage {
                                account_id: account_id as i64,
                            });
                        }))
                        .child(if has_img {
                            t(lang, StringKey::SetReplace)
                        } else {
                            t(lang, StringKey::SigImgHint)
                        }),
                )
                .child(
                    div()
                        .id(("sig-img-shape", account_id))
                        .cursor_pointer()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text2))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.mutate_sig(
                                account_id,
                                |c| {
                                    c.img_shape = match c.img_shape {
                                        SignatureImageShape::Circle => SignatureImageShape::Rounded,
                                        SignatureImageShape::Rounded => SignatureImageShape::Rect,
                                        SignatureImageShape::Rect => SignatureImageShape::Circle,
                                    };
                                },
                                cx,
                            );
                        }))
                        .child(match cfg.img_shape {
                            SignatureImageShape::Circle => t(lang, StringKey::SigShapeCircle),
                            SignatureImageShape::Rounded => t(lang, StringKey::SigShapeRounded),
                            SignatureImageShape::Rect => t(lang, StringKey::SigShapeRect),
                        }),
                )
                .child(
                    div()
                        .id(("sig-img-pos", account_id))
                        .cursor_pointer()
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text2))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.mutate_sig(
                                account_id,
                                |c| {
                                    c.img_pos = match c.img_pos {
                                        SignatureImagePos::Left => SignatureImagePos::Top,
                                        SignatureImagePos::Top => SignatureImagePos::Bottom,
                                        SignatureImagePos::Bottom => SignatureImagePos::Left,
                                    };
                                },
                                cx,
                            );
                        }))
                        .child(match cfg.img_pos {
                            SignatureImagePos::Left => t(lang, StringKey::SigPosLeft),
                            SignatureImagePos::Top => t(lang, StringKey::SigPosTop),
                            SignatureImagePos::Bottom => t(lang, StringKey::SigPosBottom),
                        }),
                )
                .children(SIGNATURE_BG_SWATCHES.iter().enumerate().map(|(si, sw)| {
                    let selected = cfg.img_background.as_deref() == *sw;
                    let hex_owned = sw.map(str::to_owned);
                    let fill = sw
                        .and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok())
                        .unwrap_or(p.content);
                    div()
                        .id(("sig-bg", (account_id * 16) + si as u64))
                        .cursor_pointer()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded_full()
                        .bg(rgb(fill))
                        .border_1()
                        .border_color(rgb(if selected { p.accent } else { p.border }))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let next = hex_owned.clone();
                            v.mutate_sig(account_id, |c| c.img_background = next.clone(), cx);
                        }))
                }))
            }),
    );

    // Live preview block.
    box_el = box_el.child(
        div()
            .debug_selector(move || format!("sig-preview-{account_id}"))
            .mt_1()
            .pt_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(t(lang, StringKey::SigPreview)),
            )
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if preview_lines.is_empty() {
                        p.text3
                    } else {
                        p.text
                    }))
                    .child(if preview_lines.is_empty() {
                        t(lang, StringKey::SetSignatureNone).to_owned()
                    } else {
                        preview_lines
                    }),
            ),
    );

    box_el
}
