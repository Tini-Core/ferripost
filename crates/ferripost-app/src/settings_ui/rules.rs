//! Mail RulesSection for Settings › Mail

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::SettingsView;
use super::events::{RuleAction, SettingsAction};
use super::rows::small_switch;
use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

pub fn render_rules_section(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let prompt_val = view.rule_prompt.clone();
    let drafting = view.rule_drafting;
    let can_draft = !drafting && !prompt_val.trim().is_empty();

    let mut sec = div()
        .debug_selector(|| "rules-section".into())
        .w_full()
        .flex()
        .flex_col()
        .mt(px(-4.));

    // Natural-language input + Draft button
    sec = sec.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .id("rule-prompt-input")
                    .debug_selector(|| "rule-prompt-input".into())
                    .flex_1()
                    .min_w_0()
                    .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "enter" {
                            cx.stop_propagation();
                            v.trigger_draft_rule(cx);
                        }
                    }))
                    .child(
                        TextField::bound(
                            &view.rule_prompt_focus,
                            &prompt_val,
                            p,
                            cx,
                            |v, text, _| {
                                v.rule_prompt = text.to_owned();
                            },
                        )
                        .placeholder(t(lang, StringKey::RulesPlaceholder))
                        .boxed(),
                    ),
            )
            .child(
                look.small_outline(
                    "rule-draft-btn",
                    t(
                        lang,
                        if drafting {
                            StringKey::RulesDrafting
                        } else {
                            StringKey::RulesDraftBtn
                        },
                    ),
                )
                .py(px(8.))
                .px(px(14.))
                .text_color(rgb(if can_draft { p.text } else { p.text2 }))
                .when(can_draft, |el| {
                    el.on_click(cx.listener(|v, _, _, cx| v.trigger_draft_rule(cx)))
                }),
            ),
    );

    if let Some(err) = &view.rule_error {
        sec = sec.child(
            div()
                .mt(px(8.))
                .fs_sm()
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
                .mt(px(12.))
                .px(px(14.))
                .py(px(12.))
                .rounded(look.control())
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.content))
                .child(
                    div()
                        .fs_md()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .fs_sm()
                        .line_height(relative(1.5))
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(desc.clone()),
                )
                .child(
                    div()
                        .id("rule-toggle-json")
                        .debug_selector(|| "rule-toggle-json".into())
                        .mt(px(9.))
                        .fs_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text2))
                        .cursor_pointer()
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.rule_draft_show_json = !v.rule_draft_show_json;
                            cx.notify();
                        }))
                        .child(t(
                            lang,
                            if show_json {
                                StringKey::RulesHideJson
                            } else {
                                StringKey::RulesShowJson
                            },
                        )),
                )
                .when(show_json, |el| {
                    el.child(
                        div()
                            .id("rule-json")
                            .mt(px(8.))
                            .px(px(10.))
                            .py(px(8.))
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.pane))
                            .fs_sm()
                            .line_height(relative(1.5))
                            .text_color(rgb(p.text2))
                            .child(pretty(&json)),
                    )
                })
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .mt(px(10.))
                        .child(
                            look.small_primary(
                                "rule-activate",
                                t(lang, StringKey::RulesActivate),
                                true,
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    cx.emit(SettingsAction::Rule(RuleAction::Save {
                                        name: name.clone(),
                                        description: desc.clone(),
                                        rule_json: json.clone(),
                                    }));
                                    v.rule_draft = None;
                                    v.rule_prompt.clear();
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            look.small_outline("rule-discard", t(lang, StringKey::RulesDiscard))
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.rule_draft = None;
                                    v.rule_error = None;
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }

    let count = view.rules.len();
    let needs_model = view.task_models.decision_model.is_empty();
    let chip = |text: String, color: u32| {
        div()
            .flex_none()
            .px(px(6.))
            .py(px(1.))
            .rounded(look.small())
            .border_1()
            .border_color(rgb(p.border))
            .fs_xs()
            .text_color(rgb(color))
            .child(text)
    };
    let mut list = div().mt(px(12.)).border_t_1().border_color(rgb(p.border));
    for (i, rule) in view.rules.iter().enumerate() {
        let id = rule.id;
        let enabled = rule.enabled;
        let tip = |key| tooltip_for(t(lang, key).to_owned(), None, lang);
        let ai_color = if needs_model { p.danger } else { p.text2 };
        list = list.child(
            div()
                .debug_selector(move || format!("rule-row-{i}"))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(2.))
                .py(px(9.))
                .when(i + 1 < count, |el| {
                    el.border_b_1().border_color(rgb(p.border))
                })
                .child(
                    small_switch(p, enabled)
                        .id(("rule-en", id as u64))
                        .debug_selector(move || format!("rule-en-{id}"))
                        .cursor_pointer()
                        .tooltip(tip(if enabled {
                            StringKey::RulesActive
                        } else {
                            StringKey::RulesInactive
                        }))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(r) = v.rules.iter_mut().find(|r| r.id == id) {
                                r.enabled = !enabled;
                            }
                            cx.emit(SettingsAction::Rule(RuleAction::Toggle {
                                id,
                                enabled: !enabled,
                            }));
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .fs_md()
                        .text_color(rgb(if enabled { p.text } else { p.text2 }))
                        .child(one_line(rule.name.clone())),
                )
                .when(rule.has_ai_condition, |el| {
                    el.child(chip(
                        t(lang, StringKey::RuleAiCondition).to_owned(),
                        ai_color,
                    ))
                })
                .when(rule.hit_count > 0, |el| {
                    let hits = rule.hit_count.to_string();
                    let text = fmt(lang, StringKey::RulesHits, &[("n", &hits)]);
                    el.child(
                        chip(format!("{hits}×"), p.text2)
                            .id(("rule-hits", id as u64))
                            .tooltip(tooltip_for(text, None, lang)),
                    )
                })
                .child(
                    div()
                        .id(("rule-del", id as u64))
                        .debug_selector(move || format!("rule-del-{id}"))
                        .flex_none()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(look.small())
                        .fs_sm()
                        .text_color(rgb(p.text3))
                        .hover(|el| el.bg(rgb(p.hover)))
                        .cursor_pointer()
                        .tooltip(tip(StringKey::RulesDelete))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.rules.retain(|r| r.id != id);
                            cx.emit(SettingsAction::Rule(RuleAction::Delete { id }));
                            cx.notify();
                        }))
                        .child("×"),
                ),
        );
    }
    if needs_model && view.rules.iter().any(|rule| rule.has_ai_condition) {
        list = list.child(
            div()
                .px(px(2.))
                .pt(px(6.))
                .fs_sm()
                .text_color(rgb(p.danger))
                .child(t(lang, StringKey::RuleAiNeedsModel)),
        );
    }
    if view.rules.is_empty() {
        list = list.child(
            div()
                .px(px(2.))
                .pt(px(9.))
                .fs_sm()
                .line_height(relative(1.55))
                .italic()
                .text_color(rgb(p.text3))
                .child(t(lang, StringKey::RulesEmpty)),
        );
    }
    sec.child(list)
}

/// The rule in several lines.
fn pretty(json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .and_then(|value| serde_json::to_string_pretty(&value))
        .unwrap_or_else(|_| json.to_owned())
}
