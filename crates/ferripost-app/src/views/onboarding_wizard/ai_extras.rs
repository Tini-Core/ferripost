//! Additional Onboarding AI-step UI blocks:
//! - Auto-detected local server radio list (`ai:detectLocal`) + "Search again"
//! - Interactive model pickers (triage & draft) when models are available
//! - Ollama `DecisionHint` (decision model selector or pull tip)
//! - Collapsible Dictation section (`Apple` / `Whisper` / `None`)

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::i18n::StringKey;
use gpui::{Context, Div, ElementId, FontWeight, div, prelude::*, rgb};

use super::{DictationChoice, EndpointKind, OnboardingWizard};

pub fn render_detected_local_servers(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> Div {
    let p = wiz.env.palette();
    let mut box_el = div()
        .debug_selector(|| "ob-ai-detect-local".into())
        .flex()
        .flex_col()
        .gap_1p5();

    if wiz.detecting_local {
        box_el = box_el.child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObAiDetecting)),
        );
    } else if !wiz.detected_servers.is_empty() {
        for (idx, srv) in wiz.detected_servers.iter().enumerate() {
            let selected = wiz.local_url.trim() == srv.base_url.trim();
            let id = ids.get();
            ids.set(id + 1);
            box_el = box_el.child(
                div()
                    .id(ElementId::Integer(id))
                    .debug_selector(move || format!("ob-local-srv-{idx}"))
                    .cursor_pointer()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if selected { p.accent } else { p.border }))
                    .bg(rgb(if selected { p.accent_subtle } else { p.raised }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_detected_server(idx, cx);
                    }))
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(format!("{} — {}", srv.label, srv.base_url)),
                    )
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(format!("{} models", srv.models.len())),
                    ),
            );
        }
    }

    let rescan_id = ids.get();
    ids.set(rescan_id + 1);
    box_el.child(
        div()
            .id(ElementId::Integer(rescan_id))
            .debug_selector(|| "ob-ai-search-again".into())
            .cursor_pointer()
            .fs_xs()
            .text_color(rgb(p.accent))
            .on_click(cx.listener(|this, _, _, cx| {
                this.trigger_detect_local(cx);
            }))
            .child(wiz.env.t(StringKey::ObAiSearchAgain)),
    )
}

pub fn render_model_pair(
    wiz: &OnboardingWizard,
    kind: EndpointKind,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> Option<Div> {
    let models = match kind {
        EndpointKind::Local => &wiz.local_models,
        EndpointKind::Custom => &wiz.custom_models,
    };
    if models.is_empty() {
        return None;
    }
    let p = wiz.env.palette();
    let (triage, draft) = match kind {
        EndpointKind::Local => (
            wiz.ai_state.local_triage_model.clone(),
            wiz.ai_state.local_draft_model.clone(),
        ),
        EndpointKind::Custom => (
            wiz.ai_state.custom_triage_model.clone(),
            wiz.ai_state.custom_draft_model.clone(),
        ),
    };
    let t_id = ids.get();
    ids.set(t_id + 1);
    let d_id = ids.get();
    ids.set(d_id + 1);

    Some(
        div()
            .debug_selector(|| "ob-ai-model-pair".into())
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
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(wiz.env.t(StringKey::ObAiScanLabel)),
                    )
                    .child(
                        div()
                            .id(ElementId::Integer(t_id))
                            .debug_selector(|| "ob-ai-pick-triage".into())
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .fs_xs()
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cycle_model(kind, true, cx);
                            }))
                            .child(if triage.is_empty() {
                                "—".into()
                            } else {
                                triage
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(wiz.env.t(StringKey::ObAiWriteLabel)),
                    )
                    .child(
                        div()
                            .id(ElementId::Integer(d_id))
                            .debug_selector(|| "ob-ai-pick-draft".into())
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .fs_xs()
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cycle_model(kind, false, cx);
                            }))
                            .child(if draft.is_empty() {
                                "—".into()
                            } else {
                                draft
                            }),
                    ),
            ),
    )
}

pub fn render_decision_hint(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> Option<Div> {
    if !wiz.ai_state.local_profile {
        return None;
    }
    let p = wiz.env.palette();
    let is_ollama = wiz.local_url.contains(":11434")
        || wiz
            .detected_servers
            .iter()
            .any(|s| s.base_url == wiz.local_url && s.label == "Ollama");

    if !wiz.local_decision_models.is_empty() {
        let id = ids.get();
        ids.set(id + 1);
        let current = if wiz.local_decision_model.is_empty() {
            wiz.env.t(StringKey::DecisionOff).to_owned()
        } else {
            wiz.local_decision_model.clone()
        };
        return Some(
            div()
                .debug_selector(|| "ob-ai-decision-hint".into())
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
                                .fs_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text))
                                .child(wiz.env.t(StringKey::ObAiDecisionLabel)),
                        )
                        .child(
                            div()
                                .id(ElementId::Integer(id))
                                .cursor_pointer()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(p.border))
                                .fs_xs()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cycle_decision_model(cx);
                                }))
                                .child(current),
                        ),
                )
                .child(
                    div()
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(wiz.env.t(StringKey::ObAiDecisionFound)),
                ),
        );
    }

    if is_ollama {
        return Some(
            div()
                .debug_selector(|| "ob-ai-decision-tip".into())
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObAiDecisionTip)),
        );
    }
    None
}

pub fn render_collapsible_dictation(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> Div {
    let p = wiz.env.palette();
    let toggle_id = ids.get();
    ids.set(toggle_id + 1);
    let open = wiz.dict_open;

    let mut sec = div()
        .debug_selector(|| "ob-ai-dictation".into())
        .mt_1()
        .pt_2()
        .border_t_1()
        .border_color(rgb(p.border))
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .id(ElementId::Integer(toggle_id))
                .debug_selector(|| "ob-ai-dictation-toggle".into())
                .cursor_pointer()
                .fs_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dict_open = !this.dict_open;
                    cx.notify();
                }))
                .child(format!(
                    "{} {}",
                    if open { "▾" } else { "▸" },
                    wiz.env.t(StringKey::ObAiDictation)
                )),
        );

    if !open {
        return sec;
    }

    let mut choices: Vec<(DictationChoice, &'static str)> = Vec::new();
    if wiz.ai_state.apple_available {
        choices.push((DictationChoice::Apple, "Apple"));
    }
    choices.push((
        DictationChoice::Whisper,
        wiz.env.t(StringKey::ObAiDictWhisper),
    ));
    choices.push((DictationChoice::None, wiz.env.t(StringKey::ObAiDictNone)));

    let mut row = div().flex().items_center().gap_2();
    for (choice, label) in choices {
        let id = ids.get();
        ids.set(id + 1);
        let active = wiz.dict_choice == choice;
        row = row.child(
            div()
                .id(ElementId::Integer(id))
                .cursor_pointer()
                .px_2()
                .py_0p5()
                .rounded_sm()
                .border_1()
                .border_color(rgb(if active { p.accent } else { p.border }))
                .bg(rgb(if active { p.accent_subtle } else { p.raised }))
                .fs_xs()
                .text_color(rgb(if active { p.accent } else { p.text2 }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dict_choice = choice;
                    cx.notify();
                }))
                .child(label),
        );
    }
    sec = sec.child(row);

    if wiz.dict_choice == DictationChoice::Whisper {
        let url_val = wiz.whisper_url.clone();
        let model_val = wiz.whisper_model.clone();
        sec = sec.child(
            div().flex().flex_col().gap_1().child(
                div()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(format!("Whisper: {url_val} · {model_val}")),
            ),
        );
    }

    sec
}
