//! Step 4 of the onboarding wizard: Ferris learns how the user writes.

use ferripost_core::i18n::StringKey;
use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};

use super::super::onboarding::{AiChoice, TrainRowState};
use super::{OnboardingWizard, TrainRow};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;

impl OnboardingWizard {
    pub(super) fn render_training(&self, cx: &Context<Self>) -> (Div, Div) {
        let org = self.org_mode();
        let rows = self.train.iter().zip(self.row_states());
        let body = div()
            .debug_selector(|| "ob-training".into())
            .flex()
            .flex_col()
            .flex_none()
            .child(self.heading(
                StringKey::ObStep4,
                StringKey::ObVoiceHead,
                StringKey::ObVoiceSub,
            ))
            .child(
                div()
                    .mt(px(22.))
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w_full()
                    .gap(px(12.))
                    .children(rows.map(|(row, state)| self.render_row(row, state, cx))),
            )
            .when(self.paused, |el| el.child(self.render_callout(cx)));
        let enabled = self.finish_enabled();
        let finish = self
            .next_button("ob-finish", self.env.t(StringKey::ObEnterCta), enabled)
            .on_click(cx.listener(|this, _, _, cx| {
                if this.finish_enabled() {
                    this.finish(cx);
                }
            }));
        let note = match (self.paused, org) {
            (false, _) => StringKey::ObRetrainNote,
            (true, true) => StringKey::ObPausedFootnote,
            (true, false) => StringKey::ObAiPausedFootnote,
        };
        (
            body,
            div()
                .pt(px(26.))
                .child(finish)
                .child(self.footnote(self.env.t(note))),
        )
    }

    fn render_row(&self, row: &TrainRow, state: TrainRowState, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let id = row.account_id;
        let status = div()
            .flex()
            .flex_none()
            .gap(px(4.))
            .fs_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.accent));
        let status = match state {
            TrainRowState::Paused => status.child(self.env.t(if self.org_mode() {
                StringKey::ObPausedNoKey
            } else {
                StringKey::ObAiPausedNoAi
            })),
            TrainRowState::Failed => status.child(self.env.t(StringKey::ObFailed)).child(
                self.link("ob-train-retry", self.env.t(StringKey::ObRetry), p.accent)
                    .id(("ob-train-retry", id as u64))
                    .border_color(rgb(p.accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.retry_train(id, cx))),
            ),
            TrainRowState::Done => status.child(self.env.t(StringKey::ObDone)),
            TrainRowState::Idle | TrainRowState::Running => status.child(format!("{}%", row.pct)),
        };
        let line = match state {
            TrainRowState::Done => row.traits.as_str(),
            TrainRowState::Running if row.pct > 0 => self.env.t(StringKey::ObReading),
            _ => "",
        };
        let track = div().mt(px(8.)).h(px(5.)).w_full().bg(rgb(p.border));
        self.frame(false)
            .debug_selector(move || format!("ob-train-row-{id}"))
            .px(px(14.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_baseline()
                    .gap(px(10.))
                    .line_tight()
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(row.account_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_xs()
                            .text_color(rgb(p.text2))
                            .child(one_line(row.email.clone())),
                    )
                    .child(status),
            )
            .child(track.when(state != TrainRowState::Paused, |el| {
                let done = relative(f32::from(row.pct) / 100.);
                el.child(div().h_full().w(done).bg(rgb(p.accent)))
            }))
            .child(
                div()
                    .mt(px(8.))
                    .min_h(px(16.))
                    .w_full()
                    .fs_xs()
                    .line_tight()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(line.to_owned()),
            )
    }

    /// Why nothing is learned now, with the way back to the AI.
    fn render_callout(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let (text, button) = if self.org_mode() {
            (StringKey::ObPausedCallout, StringKey::ObAddKey)
        } else if self.ai_choice == AiChoice::Apple {
            (StringKey::ObAiPausedCalloutApple, StringKey::ObAiSetUp)
        } else {
            (StringKey::ObAiPausedCallout, StringKey::ObAiSetUp)
        };
        self.frame(true)
            .debug_selector(|| "ob-paused-callout".into())
            .mt(px(14.))
            .flex_row()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .fs_md()
                    .line_tight()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(text)),
            )
            .child(
                self.button("ob-back-to-ai", self.env.t(button), true)
                    .px(px(12.))
                    .py(px(5.))
                    .on_click(cx.listener(|this, _, _, cx| this.back_to_ai(cx))),
            )
    }
}
