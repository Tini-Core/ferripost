//! Mail RulesSection for Settings › Mail

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::SettingsView;
use super::events::{DraftRulePreview, RuleAction, RuleItemView, SettingsAction};
use super::rows::small_switch;
use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

/// The rules, and a field that turns a sentence into a new one.
pub fn render_rules_section(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let error = view.rule_error.as_ref().map(|error| {
        div()
            .mt(px(8.))
            .fs_sm()
            .text_color(rgb(p.danger))
            .child(error.clone())
    });
    div()
        .debug_selector(|| "rules-section".into())
        .w_full()
        .flex()
        .flex_col()
        .mt(px(-4.))
        .child(prompt(view, p, cx))
        .children(error)
        .children(
            view.rule_draft
                .as_ref()
                .map(|draft| draft_card(view, draft, p, cx)),
        )
        .child(rule_list(view, p, cx))
}

/// The rule in the user's own words and the button that drafts it.
fn prompt(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let drafting = view.rule_drafting;
    let can_draft = !drafting && !view.rule_prompt.trim().is_empty();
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
                        &view.rule_prompt,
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
        )
}

/// The drafted rule: name, description, its JSON on request, and whether to
/// keep it.
fn draft_card(
    view: &SettingsView,
    draft: &DraftRulePreview,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let show_json = view.rule_draft_show_json;
    let DraftRulePreview {
        name,
        description: desc,
        rule_json: json,
    } = draft.clone();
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
                    look.small_primary("rule-activate", t(lang, StringKey::RulesActivate), true)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.emit(SettingsAction::Rule(RuleAction::Save {
                                name: name.clone(),
                                description: desc.clone(),
                                rule_json: json.clone(),
                            }));
                            v.rule_draft = None;
                            v.rule_prompt.clear();
                            cx.notify();
                        })),
                )
                .child(
                    look.small_outline("rule-discard", t(lang, StringKey::RulesDiscard))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.rule_draft = None;
                            v.rule_error = None;
                            cx.notify();
                        })),
                ),
        )
}

/// A small framed word about a rule.
fn chip(p: &'static Palette, look: Look, text: String, color: u32) -> Div {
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
}

fn rule_list(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let lang = view.state.language;
    let count = view.rules.len();
    let needs_model = view.task_models.decision_model.is_empty()
        && view.rules.iter().any(|rule| rule.has_ai_condition);
    div()
        .mt(px(12.))
        .border_t_1()
        .border_color(rgb(p.border))
        .children(
            view.rules
                .iter()
                .enumerate()
                .map(|(i, rule)| rule_row(view, i, rule, i + 1 == count, p, cx)),
        )
        .when(needs_model, |el| {
            el.child(
                div()
                    .px(px(2.))
                    .pt(px(6.))
                    .fs_sm()
                    .text_color(rgb(p.danger))
                    .child(t(lang, StringKey::RuleAiNeedsModel)),
            )
        })
        .when(count == 0, |el| {
            el.child(
                div()
                    .px(px(2.))
                    .pt(px(9.))
                    .fs_sm()
                    .line_height(relative(1.55))
                    .italic()
                    .text_color(rgb(p.text3))
                    .child(t(lang, StringKey::RulesEmpty)),
            )
        })
}

fn rule_row(
    view: &SettingsView,
    i: usize,
    rule: &RuleItemView,
    last: bool,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let id = rule.id;
    let enabled = rule.enabled;
    let tip = |key| tooltip_for(t(lang, key).to_owned(), None, lang);
    let ai_color = if view.task_models.decision_model.is_empty() {
        p.danger
    } else {
        p.text2
    };
    div()
        .debug_selector(move || format!("rule-row-{i}"))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(2.))
        .py(px(9.))
        .when(!last, |el| el.border_b_1().border_color(rgb(p.border)))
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
                p,
                look,
                t(lang, StringKey::RuleAiCondition).to_owned(),
                ai_color,
            ))
        })
        .when(rule.hit_count > 0, |el| {
            let hits = rule.hit_count.to_string();
            let text = fmt(lang, StringKey::RulesHits, &[("n", &hits)]);
            el.child(
                chip(p, look, format!("{hits}×"), p.text2)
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
        )
}

/// The rule in several lines.
fn pretty(json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .and_then(|value| serde_json::to_string_pretty(&value))
        .unwrap_or_else(|_| json.to_owned())
}
