//! Step 4 of the onboarding wizard („Ferris learns your voice"), split from
//! `onboarding_wizard.rs` to keep every file well under the 800-line limit.
//! A child module: it sees the wizard's private fields.
//!
//! Per-account training progress during onboarding.

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::i18n::StringKey;
use gpui::{Context, ElementId, div, prelude::*, px, relative, rgb};

use super::super::onboarding::{AiChoice, TrainRowState};
use super::OnboardingWizard;

/// Renders step 4. Returns the card content (the root div).
pub(super) fn render(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
) -> gpui::Div {
    let p = wiz.env.palette();
    let states = wiz.row_states();
    let finish_enabled = wiz.finish_enabled();
    let finish_id = ids.get();
    ids.set(finish_id + 1);
    let mut card = div()
        .debug_selector(|| "ob-training".into())
        .flex()
        .flex_col()
        .child(
            div()
                .fs_xs()
                .text_color(rgb(p.accent))
                .child(wiz.env.t(StringKey::ObStep4)),
        )
        .child(
            div()
                .mt_2()
                .fs_2xl()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(wiz.env.t(StringKey::ObVoiceHead)),
        )
        .child(
            div()
                .mt_1()
                .fs_md()
                .italic()
                .text_color(rgb(p.text2))
                .child(wiz.env.t(StringKey::ObVoiceSub)),
        );
    // One row per account.
    let rows = wiz.train_rows().to_vec();
    card = card.child(
        div()
            .debug_selector(|| "ob-train-rows".into())
            .mt_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(
                rows.iter()
                    .zip(states.iter())
                    .map(|(row, state)| render_train_row(wiz, cx, ids, row, *state)),
            ),
    );
    // The paused callout: no drafting AI — training honestly paused.
    if wiz.paused() {
        let setup_id = ids.get();
        ids.set(setup_id + 1);
        let callout = if wiz.org_mode() {
            StringKey::ObPausedCallout
        } else if wiz.ai_choice() == AiChoice::Apple {
            StringKey::ObAiPausedCalloutApple
        } else {
            StringKey::ObAiPausedCallout
        };
        card = card.child(
            div()
                .debug_selector(|| "ob-paused-callout".into())
                .mt_4()
                .flex()
                .items_center()
                .gap_3()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.pane))
                .px_3()
                .py_2()
                .child(
                    div()
                        .flex_1()
                        .fs_md()
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(wiz.env.t(callout)),
                )
                .child(
                    div()
                        .id(ElementId::Integer(setup_id))
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(p.accent))
                        .fs_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(p.on_accent))
                        .on_click(cx.listener(|this, _, _, cx| this.back_to_ai(cx)))
                        .child(wiz.env.t(if wiz.org_mode() {
                            StringKey::ObAddKey
                        } else {
                            StringKey::ObAiSetUp
                        })),
                ),
        );
    }
    // Actions: finish CTA + footnote.
    let footnote = if wiz.paused() {
        if wiz.org_mode() {
            StringKey::ObPausedFootnote
        } else {
            StringKey::ObAiPausedFootnote
        }
    } else {
        StringKey::ObRetrainNote
    };
    card.child(
        div()
            .debug_selector(|| "ob-actions".into())
            .mt_4()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .debug_selector(|| "ob-finish".into())
                    .id(ElementId::Integer(finish_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .fs_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(finish_enabled, |el| {
                        el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                    })
                    .when(!finish_enabled, |el| {
                        el.border_1()
                            .border_color(rgb(p.border))
                            .text_color(rgb(p.text3))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.finish_enabled() {
                            this.finish(cx);
                        }
                    }))
                    .child(wiz.env.t(StringKey::ObEnterCta)),
            )
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(wiz.env.t(footnote)),
            ),
    )
}

fn render_train_row(
    wiz: &OnboardingWizard,
    cx: &Context<OnboardingWizard>,
    ids: &Cell<u64>,
    row: &super::TrainRow,
    state: TrainRowState,
) -> gpui::Div {
    let p = wiz.env.palette();
    let retry_id = ids.get();
    ids.set(retry_id + 1);
    let account_id = row.account_id;
    let status = match state {
        TrainRowState::Paused => {
            if wiz.org_mode() {
                wiz.env.t(StringKey::ObPausedNoKey).to_owned()
            } else {
                wiz.env.t(StringKey::ObAiPausedNoAi).to_owned()
            }
        }
        TrainRowState::Failed => format!("{} ", wiz.env.t(StringKey::ObFailed)),
        TrainRowState::Done => wiz.env.t(StringKey::ObDone).to_owned(),
        TrainRowState::Idle | TrainRowState::Running => format!("{}%", row.pct),
    };
    let detail = match state {
        TrainRowState::Done => row.traits.clone(),
        TrainRowState::Running if row.pct > 0 => wiz.env.t(StringKey::ObReading).to_owned(),
        _ => String::new(),
    };
    let mut line = div()
        .debug_selector(move || format!("ob-train-row-{account_id}"))
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
        .px_3()
        .py_2()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .fs_md()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(row.account_name.clone()),
                )
                .child(
                    div()
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(row.email.clone()),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .fs_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .child(status),
                ),
        );
    if state == TrainRowState::Failed {
        line = line.child(
            div().mt_1().flex().items_center().gap_2().child(
                div()
                    .id(ElementId::Integer(retry_id))
                    .cursor_pointer()
                    .fs_xs()
                    .text_color(rgb(p.accent))
                    .hover(|el| el.underline())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.retry_train(account_id, cx);
                    }))
                    .child(wiz.env.t(StringKey::ObRetry)),
            ),
        );
    }
    // The progress track: 5px, empty when paused.
    let track = div().mt_2().h(px(5.)).w(relative(1.)).bg(rgb(p.border));
    line = line.child(if state == TrainRowState::Paused {
        track
    } else {
        track.child(
            div()
                .h(px(5.))
                .w(relative(f32::from(row.pct) / 100.))
                .bg(rgb(p.accent)),
        )
    });
    line.child(
        div()
            .mt_2()
            .fs_xs()
            .italic()
            .text_color(rgb(p.text2))
            .child(detail),
    )
}
