//! The local option of step 3: the servers on this machine, their models and
//! dictation.

use crate::corners::Corners as _;
use ferripost_core::i18n::StringKey;
use ferripost_core::suggest_is_local;
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px, rgb};

use super::{DictationChoice, EndpointKind, Field, LocalServer, OnboardingWizard};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;

impl OnboardingWizard {
    pub(super) fn render_local(&self, cx: &Context<Self>) -> Div {
        let nothing = self.detected_servers.is_empty();
        let manual =
            self.local_server == Some(LocalServer::Manual) || (nothing && !self.detecting_local);
        let p = self.env.palette();
        let text = |id, key| self.look().text_button(id, self.env.t(key));
        div()
            .debug_selector(|| "ob-ai-local-body".into())
            .gap(px(12.))
            .when(self.detecting_local, |el| {
                el.child(self.note(self.env.t(StringKey::ObAiDetecting)))
            })
            .when(!nothing, |el| el.child(self.render_servers(cx)))
            .when(!manual && self.local.verified, |el| {
                el.child(self.render_models(EndpointKind::Local, cx))
                    .children(self.render_decision(cx))
            })
            .when(nothing && !self.detecting_local, |el| {
                el.child(
                    div()
                        .flex()
                        .w_full()
                        .items_baseline()
                        .gap(px(12.))
                        .child(self.note(self.env.t(StringKey::ObAiNoneFound)).min_w_0())
                        .child(
                            text("ob-ai-search-again", StringKey::ObAiSearchAgain)
                                .on_click(cx.listener(|this, _, _, cx| this.detect_local(cx))),
                        ),
                )
            })
            .child(if manual {
                self.render_endpoint(EndpointKind::Local, cx)
            } else {
                let other = self.env.t(StringKey::ObAiOtherAddress);
                div().flex().child(
                    self.link("ob-ai-other-address", other, p.text2)
                        .py(px(3.))
                        .on_click(cx.listener(|this, _, _, cx| this.use_other_address(cx))),
                )
            })
            .child(self.render_dictation(cx))
    }

    fn render_servers(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let rows =
            self.detected_servers.iter().enumerate().map(|(i, server)| {
                let on = self.local_server == Some(LocalServer::Detected(i));
                let address = server.base_url.split("://").last().unwrap_or_default();
                let address = address.strip_suffix("/v1").unwrap_or(address);
                div()
                    .id(("ob-local-server", i))
                    .debug_selector(move || format!("ob-local-server-{i}"))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .border_1()
                    .border_color(rgb(if on { p.text } else { p.border }))
                    .when(on, |el| el.bg(rgb(p.content)))
                    .fs_xs()
                    .line_tight()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.select_detected_server(i, cx)))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(4.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(
                                div()
                                    .mx(px(1.))
                                    .size(px(9.))
                                    .corner_full()
                                    .border_1()
                                    .border_color(rgb(p.text))
                                    .when(on, |el| el.bg(rgb(p.text))),
                            )
                            .child(server.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(p.text3))
                            .child(one_line(address.to_owned())),
                    )
                    .child(div().flex_none().text_color(rgb(p.text2)).child(
                        self.model_count(server.models.len() + server.decision_models.len()),
                    ))
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .child(self.label(StringKey::ObAiFoundLabel).mb(px(5.)))
            .child(div().flex().flex_col().w_full().gap(px(6.)).children(rows))
    }

    /// The models for sorting and writing.
    pub(super) fn render_models(&self, kind: EndpointKind, cx: &Context<Self>) -> Div {
        let endpoint = self.endpoint(kind);
        let local = kind == EndpointKind::Local;
        let remote = local && !suggest_is_local(&endpoint.url);
        let accent = self.env.palette().accent;
        div()
            .debug_selector(|| "ob-ai-models".into())
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .w_full()
                    .gap(px(12.))
                    .child(self.render_model(kind, true, cx))
                    .child(self.render_model(kind, false, cx)),
            )
            .when(local && !endpoint.models.is_empty(), |el| {
                el.child(self.note(self.env.t(StringKey::ObAiModelsAuto)))
            })
            .when(remote, |el| {
                el.child(
                    self.note(self.env.t(StringKey::ObAiNotLocal))
                        .text_color(rgb(accent)),
                )
            })
    }

    /// A list of the server's models, or a text field if it named none.
    fn render_model(&self, kind: EndpointKind, triage: bool, cx: &Context<Self>) -> Div {
        let endpoint = self.endpoint(kind);
        let local = kind == EndpointKind::Local;
        let (id, field) = match (local, triage) {
            (true, true) => ("ob-model-triage", Field::LocalTriage),
            (true, false) => ("ob-model-draft", Field::LocalDraft),
            (false, true) => ("ob-custom-triage", Field::CustomTriage),
            (false, false) => ("ob-custom-draft", Field::CustomDraft),
        };
        let (label, value) = if triage {
            (StringKey::ObAiScanLabel, &endpoint.triage)
        } else {
            (StringKey::ObAiWriteLabel, &endpoint.draft)
        };
        let set = move |this: &mut Self, model: &str| {
            let endpoint = this.endpoint_mut(kind);
            let target = if triage {
                &mut endpoint.triage
            } else {
                &mut endpoint.draft
            };
            *target = model.to_owned();
        };
        let input = if endpoint.models.is_empty() {
            let hint = self.env.t(StringKey::ModelFreeText);
            self.text_box(field, value, hint, cx, set)
                .into_any_element()
        } else {
            let mut options: Vec<SharedString> = endpoint.models.iter().map(Into::into).collect();
            let mut chosen = endpoint.models.iter().position(|model| model == value);
            if chosen.is_none() {
                options.insert(0, self.env.t(StringKey::ModelPick).into());
                chosen = Some(0);
            }
            let unset = options.len() - endpoint.models.len();
            self.select(id, options, chosen, cx, move |this, i, _| {
                let model = i.checked_sub(unset);
                if let Some(model) = model.and_then(|i| this.endpoint(kind).models.get(i).cloned())
                {
                    set(this, &model);
                }
            })
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(self.label(label).mb(px(5.)))
            .child(input)
    }

    /// The decision model of an Ollama server, or how to get one.
    pub(super) fn render_decision(&self, cx: &Context<Self>) -> Option<Div> {
        let endpoint = &self.local;
        if endpoint.decision_models.is_empty() {
            let ollama = endpoint.label.as_deref() == Some("Ollama")
                || url::Url::parse(&endpoint.url).is_ok_and(|url| url.port() == Some(11434));
            return ollama.then(|| {
                self.note(self.env.t(StringKey::ObAiDecisionTip))
                    .debug_selector(|| "ob-ai-decision-tip".into())
            });
        }
        let mut options = vec![SharedString::from(self.env.t(StringKey::DecisionOff))];
        options.extend(endpoint.decision_models.iter().map(SharedString::from));
        let at = endpoint
            .decision_models
            .iter()
            .position(|model| *model == endpoint.decision);
        let chosen = at.map_or(0, |i| i + 1);
        let select = self.select("ob-decision", options, Some(chosen), cx, |this, i, _| {
            let model = i.checked_sub(1);
            this.local.decision = model
                .and_then(|i| this.local.decision_models.get(i).cloned())
                .unwrap_or_default();
        });
        Some(
            div()
                .debug_selector(|| "ob-ai-decision".into())
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .child(self.label(StringKey::ObAiDecisionLabel).mb(px(5.)))
                .child(select)
                .child(
                    self.note(self.env.t(StringKey::ObAiDecisionFound))
                        .mt(px(4.)),
                ),
        )
    }

    // ----- dictation -------------------------------------------------------

    fn render_dictation(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let arrow = if self.dict_open { "▾" } else { "▸" };
        let label = format!("{arrow} {}", self.env.t(StringKey::ObAiDictation));
        let body = self.dict_open.then(|| {
            let modes = [
                (
                    DictationChoice::Apple,
                    "ob-dictation-apple",
                    StringKey::SetDictationApple,
                ),
                (
                    DictationChoice::Local,
                    "ob-dictation-local",
                    StringKey::SetDictationLocal,
                ),
                (
                    DictationChoice::Whisper,
                    "ob-dictation-whisper",
                    StringKey::ObAiDictWhisper,
                ),
            ];
            let chips = modes.into_iter().map(|(mode, id, label)| {
                self.chip(id, self.env.t(label), self.dictation_choice() == mode)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dict_choice = Some(mode);
                        cx.notify();
                    }))
            });
            let chips = div().flex().flex_wrap().gap(px(8.)).children(chips);
            div()
                .mt(px(8.))
                .flex()
                .flex_col()
                .w_full()
                .gap(px(8.))
                .child(chips)
                .when(self.dictation_choice() == DictationChoice::Apple, |el| {
                    el.child(self.note(self.env.t(StringKey::SetDictationAppleDesc)))
                })
                .when(self.dictation_choice() == DictationChoice::Local, |el| {
                    el.child(self.note(self.env.t(StringKey::ObAiDictLocalNote)))
                })
                .when(self.dictation_choice() == DictationChoice::Whisper, |el| {
                    el.child(self.render_whisper(cx))
                })
        });
        div()
            .debug_selector(|| "ob-ai-dictation".into())
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .pt(px(8.))
            .border_t_1()
            .border_dashed()
            .border_color(rgb(p.border))
            .child(
                div().flex().child(
                    self.look()
                        .text_button("ob-ai-dictation-toggle", &label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dict_open = !this.dict_open;
                            cx.notify();
                        })),
                ),
            )
            .children(body)
    }

    fn render_whisper(&self, cx: &Context<Self>) -> Div {
        let url = self.text_box(
            Field::WhisperUrl,
            &self.whisper_url,
            "http://127.0.0.1:8000/v1",
            cx,
            |this, text| this.whisper_url = text.to_owned(),
        );
        let key = self.secret_box(
            Field::WhisperKey,
            &self.whisper_key,
            self.env.t(StringKey::ObAiKeyOptional),
            cx,
            |this| &mut this.whisper_key,
        );
        let model = self.text_box(
            Field::WhisperModel,
            &self.whisper_model,
            self.env.t(StringKey::ObAiWhisperModel),
            cx,
            |this, text| this.whisper_model = text.to_owned(),
        );
        div()
            .debug_selector(|| "ob-ai-whisper".into())
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .gap(px(8.))
            .child(url)
            .child(
                div()
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(key))
                    .child(div().flex_1().min_w_0().child(model)),
            )
    }
}
