//! Mail RulesSection for Settings › Mail

use ferripost_core::i18n::{StringKey, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text, switch_track};
use crate::theme::Palette;

pub fn render_rules_section(
    view: &SettingsView,
    p: &Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let prompt_val = view.rule_prompt.clone();
    let drafting = view.rule_drafting;
    let can_draft = !drafting && !prompt_val.trim().is_empty();

    let mut sec = div()
        .debug_selector(|| "rules-section".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .mt_1();

    // Natural-language input + Draft button
    sec = sec.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("rule-prompt-input")
                    .debug_selector(|| "rule-prompt-input".into())
                    .flex_1()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(if prompt_val.is_empty() {
                        p.text3
                    } else {
                        p.text
                    }))
                    .track_focus(&view.rule_prompt_focus)
                    .cursor_text()
                    .on_click(cx.listener(|v, _, window, _| {
                        window.focus(&v.rule_prompt_focus);
                    }))
                    .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "enter" {
                            cx.stop_propagation();
                            v.trigger_draft_rule(cx);
                            return;
                        }
                        if crate::keyboard::edit_form_field(&mut v.rule_prompt, ev, cx) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(if prompt_val.is_empty() {
                        t(lang, StringKey::RulesPlaceholder).to_owned()
                    } else {
                        prompt_val
                    }),
            )
            .child(
                div()
                    .id("rule-draft-btn")
                    .debug_selector(|| "rule-draft-btn".into())
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .bg(rgb(if can_draft { p.accent } else { p.border }))
                    .text_size(px(MIN_FONT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if can_draft { p.on_accent } else { p.text3 }))
                    .when(can_draft, |el| {
                        el.cursor_pointer().on_click(cx.listener(|v, _, _, cx| {
                            v.trigger_draft_rule(cx);
                        }))
                    })
                    .child(if drafting {
                        t(lang, StringKey::RulesDrafting)
                    } else {
                        t(lang, StringKey::RulesDraftBtn)
                    }),
            ),
    );

    if let Some(err) = &view.rule_error {
        sec = sec.child(
            div()
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.danger))
                .child(err.clone()),
        );
    }

    // Draft preview card (name, description, collapsible JSON, Activate / Discard)
    if let Some(draft) = &view.rule_draft {
        let show_json = view.rule_draft_show_json;
        let name = draft.name.clone();
        let desc = draft.description.clone();
        let json = draft.rule_json.clone();
        sec = sec.child(
            div()
                .debug_selector(|| "rule-draft-card".into())
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.accent))
                .bg(rgb(p.raised))
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(MIN_FONT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .text_size(px(MIN_FONT))
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(desc.clone()),
                )
                .when(show_json, |el| {
                    el.child(
                        div()
                            .p_2()
                            .rounded_sm()
                            .bg(rgb(p.content))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .child(json.clone()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .pt_1()
                        .child(
                            div()
                                .id("rule-activate")
                                .debug_selector(|| "rule-activate".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_size(px(MIN_FONT))
                                .text_color(rgb(p.on_accent))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    cx.emit(SettingsAction::SaveRule {
                                        name: name.clone(),
                                        description: desc.clone(),
                                        rule_json: json.clone(),
                                    });
                                    v.rule_draft = None;
                                    v.rule_prompt.clear();
                                    cx.notify();
                                }))
                                .child(t(lang, StringKey::RulesActivate)),
                        )
                        .child(
                            div()
                                .id("rule-toggle-json")
                                .cursor_pointer()
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.rule_draft_show_json = !v.rule_draft_show_json;
                                    cx.notify();
                                }))
                                .child(link_text(
                                    p,
                                    t(
                                        lang,
                                        if show_json {
                                            StringKey::RulesHideJson
                                        } else {
                                            StringKey::RulesShowJson
                                        },
                                    ),
                                    false,
                                    false,
                                )),
                        )
                        .child(
                            div()
                                .id("rule-discard")
                                .cursor_pointer()
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.rule_draft = None;
                                    cx.notify();
                                }))
                                .child(link_text(
                                    p,
                                    t(lang, StringKey::RulesDiscard),
                                    false,
                                    false,
                                )),
                        ),
                ),
        );
    }

    // Existing rules list
    if view.rules.is_empty() {
        sec = sec.child(
            div()
                .text_size(px(MIN_FONT))
                .italic()
                .text_color(rgb(p.text3))
                .child(t(lang, StringKey::RulesEmpty)),
        );
    } else {
        for (i, rule) in view.rules.iter().enumerate() {
            let id = rule.id;
            let enabled = rule.enabled;
            let needs_model = rule.has_ai_condition && view.task_models.decision_model.is_empty();
            sec = sec.child(
                div()
                    .debug_selector(move || format!("rule-row-{i}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_1p5()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .child(
                                switch_track(p, view.state.theme, enabled, false)
                                    .id(("rule-en", id as u64))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(r) = v.rules.iter_mut().find(|r| r.id == id) {
                                            r.enabled = !enabled;
                                        }
                                        cx.emit(SettingsAction::ToggleRule {
                                            id,
                                            enabled: !enabled,
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(MIN_FONT))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(p.text))
                                            .child(rule.name.clone()),
                                    )
                                    .when(!rule.description.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(MIN_FONT))
                                                .text_color(rgb(p.text3))
                                                .child(rule.description.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(rule.has_ai_condition, |el| {
                                el.child(
                                    div()
                                        .text_size(px(MIN_FONT))
                                        .text_color(rgb(if needs_model {
                                            p.warning
                                        } else {
                                            p.accent
                                        }))
                                        .child(if needs_model {
                                            t(lang, StringKey::RuleAiNeedsModel)
                                        } else {
                                            t(lang, StringKey::RuleAiCondition)
                                        }),
                                )
                            })
                            .when(rule.hit_count > 0, |el| {
                                el.child(
                                    div()
                                        .text_size(px(MIN_FONT))
                                        .text_color(rgb(p.text3))
                                        .child(format!("{}×", rule.hit_count)),
                                )
                            })
                            .child(
                                div()
                                    .id(("rule-del", id as u64))
                                    .cursor_pointer()
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(p.danger))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.rules.retain(|r| r.id != id);
                                        cx.emit(SettingsAction::DeleteRule { id });
                                        cx.notify();
                                    }))
                                    .child("×"),
                            ),
                    ),
            );
        }
    }

    sec
}
