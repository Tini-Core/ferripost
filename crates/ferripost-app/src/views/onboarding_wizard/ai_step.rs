//! Step 3 of the onboarding wizard („Where should the AI run?"), split from
//! `onboarding_wizard.rs` to keep every file well under the 800-line limit.
//! A child module: it sees the wizard's private fields.
//!
//! : four option cards — local server
//! (recommended), Apple Intelligence, cloud (OpenRouter or custom), skip —
//! plus the „Local only" switch; in org mode the organization's managed
//! profiles replace the choice.

use std::cell::Cell;

use ferripost_core::i18n::StringKey;
use gpui::{ClickEvent, Context, ElementId, div, prelude::*, rgb};

use super::super::input_box;
use super::super::onboarding::{AiChoice, CloudKind};
use super::{EndpointKind, OnboardingWizard};

/// Renders step 3. Returns the card content (the root div).
pub(super) fn render(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let org_mode = wiz.org_mode();
    let mut card = div()
        .debug_selector(|| "ob-ai".into())
        .flex()
        .flex_col()
        .child(
            div()
                .text_xs()
                .text_color(rgb(p.accent))
                .child(wiz.env.t(StringKey::ObStep3)),
        )
        .child(
            div()
                .mt_2()
                .text_2xl()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(wiz.env.t(if org_mode {
                    StringKey::ObOrgHead
                } else {
                    StringKey::ObAiHead
                })),
        )
        .child(
            div()
                .mt_1()
                .text_sm()
                .italic()
                .text_color(rgb(p.text2))
                .child(wiz.env.t(if org_mode {
                    StringKey::ObOrgSub
                } else {
                    StringKey::ObAiSub
                })),
        );
    if org_mode {
        card = card.child(render_org_profiles(wiz, cx, ids));
    } else {
        card = card.child(render_choices(wiz, cx, ids));
    }
    card.child(render_actions(wiz, cx, ids))
}

fn render_actions(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let cta_id = ids.get();
    ids.set(cta_id + 1);
    let skip_id = ids.get();
    ids.set(skip_id + 1);
    let ready = wiz.ai_ready();
    let label = if wiz.committing {
        "···".to_owned()
    } else if wiz.org_mode() {
        wiz.env.t(StringKey::ObTrainCta).to_owned()
    } else if wiz.ai_choice == AiChoice::Skip {
        wiz.env.t(StringKey::ObAiContinueSkip).to_owned()
    } else if wiz.ai_trains() {
        wiz.env.t(StringKey::ObTrainCta).to_owned()
    } else {
        wiz.env.t(StringKey::ObContinue).to_owned()
    };
    let mut row = div()
        .debug_selector(|| "ob-actions".into())
        .mt_4()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .debug_selector(|| "ob-ai-cta".into())
                .id(ElementId::Integer(cta_id))
                .cursor_pointer()
                .px_3()
                .py_2()
                .rounded_md()
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .when(ready, |el| {
                    el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                })
                .when(!ready, |el| {
                    el.border_1()
                        .border_color(rgb(p.border))
                        .text_color(rgb(p.text3))
                })
                .on_click(cx.listener(|this, _, _, cx| this.continue_from_ai(cx)))
                .child(label),
        );
    if wiz.org_mode() {
        row = row.child(
            div()
                .debug_selector(|| "ob-key-skip".into())
                .id(ElementId::Integer(skip_id))
                .cursor_pointer()
                .text_xs()
                .text_color(rgb(p.text3))
                .hover(|el| el.underline())
                .on_click(cx.listener(|this, _, _, cx| this.skip_to_paused_training(cx)))
                .child(wiz.env.t(StringKey::ObKeySkip)),
        );
    }
    row.when_some(wiz.ai_error.clone(), |el, error| {
        el.child(
            div()
                .debug_selector(|| "ob-ai-error".into())
                .mt_2()
                .text_xs()
                .text_color(rgb(p.danger))
                .child(error),
        )
    })
}

fn render_org_profiles(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let profiles = wiz.org_profiles();
    let mut list = div()
        .debug_selector(|| "ob-org-profiles".into())
        .mt_4()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
        .p_3()
        .child(
            div()
                .text_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObOrgProfilesLabel)),
        );
    if profiles.is_empty() {
        list = list.child(
            div()
                .mt_2()
                .text_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObOrgNoProfiles)),
        );
    }
    for profile in profiles {
        let save_id = ids.get();
        ids.set(save_id + 1);
        let ready = profile.is_local || profile.has_key;
        let status = if profile.has_key {
            wiz.env.t(StringKey::ObOrgKeySaved)
        } else if profile.is_local {
            wiz.env.t(StringKey::ObOrgNoKeyNeeded)
        } else {
            "—"
        };
        let host = profile
            .base_url
            .strip_prefix("https://")
            .or_else(|| profile.base_url.strip_prefix("http://"))
            .unwrap_or(&profile.base_url);
        let mut row = div()
            .debug_selector(move || format!("ob-org-profile-{}", profile.id))
            .mt_2()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .pt_2()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(profile.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(host.to_owned()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if ready { p.text } else { p.text3 }))
                            .child(status.to_owned()),
                    ),
            );
        if !profile.is_local {
            let profile_id = profile.id.clone();
            let editing = wiz.org_key_profile.as_deref() == Some(profile.id.as_str());
            let key_value = if editing {
                wiz.org_key_input.to_string()
            } else {
                String::new()
            };
            let box_id = ids.get();
            ids.set(box_id + 1);
            row = row.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id(ElementId::Integer(box_id))
                            .flex_1()
                            .cursor_text()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !editing {
                                    this.select_org_key_input(&profile_id, cx);
                                }
                                window.focus(&this.inputs[10]);
                            }))
                            .child({
                                let input = input_box(
                                    &wiz.env,
                                    wiz.env.t(StringKey::ProfileKeyPh),
                                    &key_value,
                                    true,
                                    ids,
                                );
                                if editing {
                                    super::super::editable(input, &wiz.inputs[10], cx, |v| {
                                        &mut v.org_key_input
                                    })
                                } else {
                                    input.show()
                                }
                            }),
                    )
                    .child(
                        div()
                            .id(ElementId::Integer(save_id))
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_xs()
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_org_key_current(cx);
                            }))
                            .child(wiz.env.t(StringKey::ObKeySave)),
                    ),
            );
        }
        list = list.child(row);
    }
    list.child(
        div()
            .mt_2()
            .text_xs()
            .text_color(rgb(p.text3))
            .child(wiz.env.t(StringKey::ObKeyModelsNote)),
    )
}

fn render_choices(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let mut list = div()
        .debug_selector(|| "ob-ai-choices".into())
        .mt_4()
        .flex()
        .flex_col()
        .gap_2();
    // Local server (recommended).
    list = list.child(option_card(
        wiz,
        cx,
        ids,
        AiChoice::Local,
        CardText {
            title: wiz.env.t(StringKey::ObAiLocalTitle),
            badge: Some(wiz.env.t(StringKey::ObAiRecommended)),
            sub: wiz.env.t(StringKey::ObAiLocalSub),
        },
        Some(render_local_body(wiz, cx, ids).into_any_element()),
    ));
    // Apple Intelligence — only when the device supports it.
    if wiz.ai_state.apple_available {
        list = list.child(option_card(
            wiz,
            cx,
            ids,
            AiChoice::Apple,
            CardText {
                title: wiz.env.t(StringKey::ObAiAppleTitle),
                badge: None,
                sub: wiz.env.t(StringKey::ObAiAppleSub),
            },
            Some(
                div()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(wiz.env.t(StringKey::ObAiAppleNote))
                    .into_any_element(),
            ),
        ));
    }
    // Cloud provider.
    list = list.child(option_card(
        wiz,
        cx,
        ids,
        AiChoice::Cloud,
        CardText {
            title: wiz.env.t(StringKey::ObAiCloudTitle),
            badge: None,
            sub: wiz.env.t(StringKey::ObAiCloudSub),
        },
        Some(render_cloud_body(wiz, cx, ids).into_any_element()),
    ));
    // Skip.
    list = list.child(option_card(
        wiz,
        cx,
        ids,
        AiChoice::Skip,
        CardText {
            title: wiz.env.t(StringKey::ObAiSkipTitle),
            badge: None,
            sub: wiz.env.t(StringKey::ObAiSkipSub),
        },
        None,
    ));
    // „Local only" switch.
    let toggle_id = ids.get();
    ids.set(toggle_id + 1);
    let local_only = wiz.local_only;
    list.child(
        div()
            .debug_selector(|| "ob-local-only".into())
            .mt_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Integer(toggle_id))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(if local_only { p.accent } else { p.text3 }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_local_only(!local_only, cx);
                    }))
                    .child(if local_only { "●" } else { "○" }),
            )
            .child(div().text_sm().child(wiz.env.t(StringKey::ObAiLocalOnly))),
    )
    .child(
        div()
            .mt_1()
            .text_xs()
            .text_color(rgb(p.text3))
            .child(
                wiz.env
                    .t(if local_only && wiz.ai_choice == AiChoice::Cloud {
                        StringKey::ObAiLocalOnlyCloud
                    } else {
                        StringKey::ObAiLocalOnlyNote
                    }),
            ),
    )
}

/// The texts of one option card.
struct CardText<'a> {
    title: &'a str,
    badge: Option<&'a str>,
    sub: &'a str,
}

/// One option card: radio glyph, title, optional badge, sub line, and the
/// body when selected.
fn option_card(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
    choice: AiChoice,
    text: CardText<'_>,
    body: Option<gpui::AnyElement>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let selected = wiz.ai_choice == choice;
    let card_id = ids.get();
    ids.set(card_id + 1);
    let mut card = div()
        .debug_selector(move || format!("ob-ai-option-{choice:?}"))
        .mt_2()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(rgb(if selected { p.border_strong } else { p.border }))
        .bg(rgb(if selected { p.raised } else { p.pane }))
        .p_3()
        .child(
            div()
                .id(ElementId::Integer(card_id))
                .cursor_pointer()
                .flex()
                .items_start()
                .gap_3()
                .on_click(cx.listener(move |this, _, _, cx| this.set_ai_choice(choice, cx)))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(if selected { p.accent } else { p.text3 }))
                        .child(if selected { "●" } else { "○" }),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(text.title.to_owned()),
                                )
                                .when_some(text.badge.map(str::to_owned), |el, badge| {
                                    el.child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(rgb(p.accent))
                                            .text_xs()
                                            .text_color(rgb(p.accent))
                                            .child(badge),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .mt_1()
                                .text_xs()
                                .italic()
                                .text_color(rgb(p.text2))
                                .child(text.sub.to_owned()),
                        ),
                ),
        );
    if selected && let Some(body) = body {
        card = card.child(div().mt_2().pl_4().child(body));
    }
    card
}

fn render_local_body(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let test_id = ids.get();
    ids.set(test_id + 1);
    let verified = wiz.ai_state.local_profile;
    let mut body = div()
        .debug_selector(|| "ob-ai-local-body".into())
        .flex()
        .flex_col()
        .gap_2()
        .child(super::ai_extras::render_detected_local_servers(
            wiz, cx, ids,
        ))
        .child(
            div()
                .text_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObAiUrlLabel)),
        )
        .child(super::super::editable(
            input_box(
                &wiz.env,
                "http://127.0.0.1:11434/v1",
                &wiz.local_url,
                false,
                ids,
            ),
            &wiz.inputs[5],
            cx,
            |v| {
                v.reset_endpoint(EndpointKind::Local);
                &mut v.local_url
            },
        ))
        .child(super::super::editable(
            input_box(
                &wiz.env,
                wiz.env.t(StringKey::ObAiKeyOptional),
                &wiz.local_key,
                true,
                ids,
            ),
            &wiz.inputs[6],
            cx,
            |v| {
                v.reset_endpoint(EndpointKind::Local);
                &mut v.local_key
            },
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .debug_selector(|| "ob-ai-test".into())
                        .id(ElementId::Integer(test_id))
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(p.accent))
                        .text_xs()
                        .text_color(rgb(p.on_accent))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.test_endpoint(EndpointKind::Local, cx);
                        }))
                        .child(wiz.env.t(StringKey::ObAiTest)),
                )
                .when(verified, |el| {
                    el.child(div().text_xs().text_color(rgb(p.success)).child(format!(
                        "✓ {} / {}",
                        wiz.ai_state.local_triage_model, wiz.ai_state.local_draft_model
                    )))
                }),
        );
    if verified {
        if let Some(pair) = super::ai_extras::render_model_pair(wiz, EndpointKind::Local, cx, ids) {
            body = body.child(pair);
        }
        body = body.child(
            div()
                .text_xs()
                .text_color(rgb(p.text3))
                .child(wiz.env.t(StringKey::ObAiModelsAuto)),
        );
        if let Some(hint) = super::ai_extras::render_decision_hint(wiz, cx, ids) {
            body = body.child(hint);
        }
    }
    body = body.child(super::ai_extras::render_collapsible_dictation(wiz, cx, ids));
    body.when_some(wiz.endpoint_error.clone(), |el, error| {
        el.child(
            div()
                .debug_selector(|| "ob-ai-endpoint-error".into())
                .text_xs()
                .text_color(rgb(p.danger))
                .child(error),
        )
    })
}

fn render_cloud_body(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let or_id = ids.get();
    ids.set(or_id + 1);
    let custom_id = ids.get();
    ids.set(custom_id + 1);
    let kind = wiz.ai_state.cloud_kind;
    let mut body = div()
        .debug_selector(|| "ob-ai-cloud-body".into())
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .gap_2()
                .child(kind_chip(
                    wiz,
                    cx,
                    or_id,
                    "OpenRouter",
                    kind == CloudKind::OpenRouter,
                    move |this, cx| this.set_cloud_kind(CloudKind::OpenRouter, cx),
                ))
                .child(kind_chip(
                    wiz,
                    cx,
                    custom_id,
                    wiz.env.t(StringKey::ObAiCloudOther),
                    kind == CloudKind::Custom,
                    move |this, cx| this.set_cloud_kind(CloudKind::Custom, cx),
                )),
        );
    if kind == CloudKind::OpenRouter {
        let save_id = ids.get();
        ids.set(save_id + 1);
        body = body
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(wiz.env.t(StringKey::ObKeyLabel)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            super::super::editable(
                                input_box(&wiz.env, "sk-or-v1-…", &wiz.key_input, true, ids),
                                &wiz.inputs[9],
                                cx,
                                |v| &mut v.key_input,
                            )
                            .on_key_down(cx.listener(
                                |this, event: &gpui::KeyDownEvent, _, cx| {
                                    // Enter in the key field saves the key — it must not
                                    // advance the wizard step.
                                    if event.keystroke.key == "enter"
                                        && !event.keystroke.modifiers.modified()
                                    {
                                        this.save_key(cx);
                                        cx.stop_propagation();
                                    }
                                },
                            )),
                        ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "ob-key-save".into())
                            .id(ElementId::Integer(save_id))
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_xs()
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _, _, cx| this.save_key(cx)))
                            .child(wiz.env.t(StringKey::ObKeySave)),
                    ),
            )
            .when_some(wiz.key_error.clone(), |el, error| {
                el.child(
                    div()
                        .debug_selector(|| "ob-key-error".into())
                        .text_xs()
                        .text_color(rgb(p.danger))
                        .child(error),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(if wiz.ai_state.openrouter_key {
                        p.text
                    } else {
                        p.text3
                    }))
                    .child(wiz.env.t(if wiz.ai_state.openrouter_key {
                        StringKey::OrSaved
                    } else {
                        StringKey::OrNoKey
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_1()
                    .text_xs()
                    .text_color(rgb(p.text3))
                    .child(wiz.env.t(StringKey::ObKeyFootnotePre))
                    .child(
                        div()
                            .debug_selector(|| "ob-key-links".into())
                            .id("ob-key-links")
                            .cursor_pointer()
                            .text_color(rgb(p.accent))
                            .hover(|el| el.underline())
                            .on_click(|_, _, cx| {
                                cx.open_url("https://openrouter.ai/keys");
                            })
                            .child("openrouter.ai/keys"),
                    )
                    .child(wiz.env.t(StringKey::ObKeyFootnotePost)),
            );
    } else {
        let test_id = ids.get();
        ids.set(test_id + 1);
        let style_id = ids.get();
        ids.set(style_id + 1);
        let style_label = match wiz.custom_api_style() {
            ferripost_ai::providers::ApiStyle::Chat => wiz.env.t(StringKey::ProfileStyleChat),
            ferripost_ai::providers::ApiStyle::Responses => {
                wiz.env.t(StringKey::ProfileStyleResponses)
            }
        };
        body = body
            .child(super::super::editable(
                input_box(
                    &wiz.env,
                    "https://api.example.com/v1",
                    &wiz.custom_url,
                    false,
                    ids,
                ),
                &wiz.inputs[7],
                cx,
                |v| {
                    v.reset_endpoint(EndpointKind::Custom);
                    &mut v.custom_url
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(wiz.env.t(StringKey::ProfileStyle)),
                    )
                    .child(
                        div()
                            .id(ElementId::Integer(style_id))
                            .debug_selector(|| "ob-custom-api-style".into())
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .text_xs()
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_custom_api_style(cx);
                            }))
                            .child(style_label),
                    ),
            )
            .child(super::super::editable(
                input_box(
                    &wiz.env,
                    wiz.env.t(StringKey::ProfileKey),
                    &wiz.custom_key,
                    true,
                    ids,
                ),
                &wiz.inputs[8],
                cx,
                |v| {
                    v.reset_endpoint(EndpointKind::Custom);
                    &mut v.custom_key
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id(ElementId::Integer(test_id))
                            .cursor_pointer()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_xs()
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.test_endpoint(EndpointKind::Custom, cx);
                            }))
                            .child(wiz.env.t(StringKey::ObAiTest)),
                    )
                    .when(wiz.ai_state.custom_profile, |el| {
                        el.child(div().text_xs().text_color(rgb(p.success)).child(format!(
                            "✓ {} / {}",
                            wiz.ai_state.custom_triage_model, wiz.ai_state.custom_draft_model
                        )))
                    }),
            )
            .when_some(
                super::ai_extras::render_model_pair(wiz, EndpointKind::Custom, cx, ids),
                |el, pair| el.child(pair),
            )
            .when_some(wiz.endpoint_error.clone(), |el, error| {
                el.child(div().text_xs().text_color(rgb(p.danger)).child(error))
            });
    }
    body.child(
        div()
            .text_xs()
            .text_color(rgb(p.text))
            .child(wiz.env.t(StringKey::ObAiCloudPrivacy)),
    )
}

fn kind_chip(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    id: u64,
    label: &str,
    active: bool,
    on_press: impl Fn(&mut OnboardingWizard, &mut Context<OnboardingWizard>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let p = wiz.env.palette();
    div()
        .id(ElementId::Integer(id))
        .cursor_pointer()
        .px_3()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .text_xs()
        .when(active, |el| {
            el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
        })
        .when(!active, |el| el.text_color(rgb(p.text2)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| on_press(this, cx)))
        .child(label.to_owned())
}
