//! Writing style settings rows for Settings › Accounts

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, div, prelude::*, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{link_text, setting_row, switch_track};
use crate::text_edit::TextField;
use crate::theme::Palette;

pub fn render_writing_style_rows(
    view: &SettingsView,
    account_id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Vec<Div> {
    let s = &view.state;
    let lang = s.language;
    let style = view
        .writing_styles
        .get(&account_id)
        .cloned()
        .unwrap_or_default();

    let learn_desc = if style.sample_count > 0 {
        let mut parts = vec![i18n::fmt(
            lang,
            StringKey::Replies,
            &[("n", &style.sample_count.to_string())],
        )];
        if !style.traits.is_empty() {
            parts.push(
                style
                    .traits
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · "),
            );
        }
        parts.join(" — ")
    } else {
        t(lang, StringKey::NoProfileYet).to_owned()
    };

    let mut rows = Vec::new();

    // 1. Learn writing style switch
    let learn_on = style.learn_enabled;
    rows.push(setting_row(
        p,
        lang,
        "style",
        t(lang, StringKey::SetLearnStyle),
        Some(&learn_desc),
        false,
        s.focused_setting == "style",
        Some(
            switch_track(p, s.theme, learn_on, false)
                .id(("style-learn", account_id))
                .cursor_pointer()
                .debug_selector(move || format!("style-learn-{account_id}"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    let next = !learn_on;
                    v.writing_styles
                        .entry(account_id)
                        .or_default()
                        .learn_enabled = next;
                    cx.emit(SettingsAction::SetStyleLearn {
                        account_id: account_id as i64,
                        enabled: next,
                    });
                    cx.notify();
                }))
                .into_any_element(),
        ),
        None,
    ));

    // 2. Writing style instructions (editable)
    let editing_instr = view.style_instr_editing == Some(account_id);
    let instr_val = style.instructions.clone();
    rows.push(setting_row(
        p,
        lang,
        "styleRules",
        t(lang, StringKey::VoiceRulesLabel),
        Some(t(lang, StringKey::SetStyleRulesDesc)),
        false,
        s.focused_setting == "styleRules",
        Some(
            div()
                .id(("style-instr-toggle", account_id))
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.toggle_style_instructions(account_id, window, cx);
                }))
                .child(link_text(
                    p,
                    t(
                        lang,
                        if editing_instr {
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
        editing_instr.then(|| {
            div()
                .id(("style-instr-input", account_id))
                .debug_selector(move || format!("style-instr-input-{account_id}"))
                .w_full()
                .mt_1()
                .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                    v.handle_style_instr_key(account_id, ev, cx);
                }))
                .child(
                    TextField::bound(
                        &view.style_instr_focus,
                        &instr_val,
                        p,
                        cx,
                        move |v, text, _| {
                            let style = v.writing_styles.entry(account_id).or_default();
                            style.instructions = text.to_owned();
                        },
                    )
                    .placeholder(t(lang, StringKey::VoiceRulesPh))
                    .boxed(),
                )
                .into_any_element()
        }),
    ));

    // 3. Expert row: Sample reply + Relearn now
    if s.expert {
        let relearning = style.relearning;
        let preview_el = style
            .preview_reply
            .clone()
            .or(style.status_note.clone())
            .map(|txt| {
                div()
                    .w_full()
                    .mt_1()
                    .pl_3()
                    .py_1()
                    .border_l_2()
                    .border_color(rgb(p.accent))
                    .fs_sm()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(txt)
                    .into_any_element()
            });
        rows.push(setting_row(
            p,
            lang,
            "styleRelearn",
            t(lang, StringKey::SetStyleRelearn),
            Some(t(lang, StringKey::SetStyleRelearnDesc)),
            true,
            s.focused_setting == "styleRelearn",
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id(("style-preview", account_id))
                            .debug_selector(move || format!("style-preview-{account_id}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SettingsAction::PreviewStyle {
                                    account_id: account_id as i64,
                                });
                            }))
                            .child(link_text(
                                p,
                                t(lang, StringKey::SetSampleReply),
                                false,
                                false,
                            )),
                    )
                    .child(
                        div()
                            .id(("style-relearn", account_id))
                            .debug_selector(move || format!("style-relearn-{account_id}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if !relearning {
                                    v.writing_styles.entry(account_id).or_default().relearning =
                                        true;
                                    cx.emit(SettingsAction::RelearnStyle {
                                        account_id: account_id as i64,
                                    });
                                    cx.notify();
                                }
                            }))
                            .child(link_text(
                                p,
                                t(
                                    lang,
                                    if relearning {
                                        StringKey::SetChecking
                                    } else {
                                        StringKey::SetRelearnNow
                                    },
                                ),
                                false,
                                relearning,
                            )),
                    )
                    .into_any_element(),
            ),
            preview_el,
        ));
    }

    rows
}
