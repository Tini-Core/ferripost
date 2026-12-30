//! Step 3 of the onboarding wizard: where the AI runs, or the AI profiles of
//! the organization.

use ferripost_ai::providers::ApiStyle;
use ferripost_core::i18n::StringKey;
use gpui::{Context, Div, FontWeight, SharedString, div, prelude::*, px, relative, rgb};

use super::super::onboarding::{AiChoice, CloudKind};
use super::{EndpointKind, Field, OnboardingWizard, OrgAiProfile};
use crate::one_line::one_line;
use crate::select::Select;
use crate::type_scale::TypeScale as _;

impl OnboardingWizard {
    pub(super) fn render_ai(&self, cx: &Context<Self>) -> (Div, Div) {
        let org = self.org_mode();
        let (title, sub) = if org {
            (StringKey::ObOrgHead, StringKey::ObOrgSub)
        } else {
            (StringKey::ObAiHead, StringKey::ObAiSub)
        };
        let body = div()
            .debug_selector(|| "ob-ai".into())
            .flex()
            .flex_col()
            .flex_none()
            .child(self.heading(StringKey::ObStep3, title, sub))
            .child(if org {
                self.render_org_profiles(cx)
            } else {
                self.render_choices(cx)
            });
        let label = if self.committing {
            "···"
        } else if !org && self.ai_choice == AiChoice::Skip {
            self.env.t(StringKey::ObAiContinueSkip)
        } else if org || self.ai_trains() {
            self.env.t(StringKey::ObTrainCta)
        } else {
            self.env.t(StringKey::ObContinue)
        };
        let next = self
            .next_button("ob-ai-cta", label, self.ai_ready())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.ai_ready() {
                    this.continue_from_ai(cx);
                } else if this.ai_choice == AiChoice::Cloud {
                    window.focus(this.field(Field::OpenRouterKey), cx);
                }
            }));
        let skip = org.then(|| {
            let color = self.env.palette().text3;
            self.link("ob-key-skip", self.env.t(StringKey::ObKeySkip), color)
                .on_click(cx.listener(|this, _, _, cx| this.skip_to_paused_training(cx)))
        });
        (body, div().pt(px(26.)).child(next).children(skip))
    }

    // ----- the choice ------------------------------------------------------

    fn render_choices(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let cloud = self.ai_choice == AiChoice::Cloud;
        let local_only_note = if self.local_only && cloud {
            StringKey::ObAiLocalOnlyCloud
        } else {
            StringKey::ObAiLocalOnlyNote
        };
        div()
            .debug_selector(|| "ob-ai-choices".into())
            .mt(px(6.))
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .child(self.option(AiChoice::Local, cx, |this| this.render_local(cx)))
            .when(self.apple_available, |el| {
                el.child(self.option(AiChoice::Apple, cx, |this| {
                    this.note(this.env.t(StringKey::ObAiAppleNote))
                }))
            })
            .child(self.option(AiChoice::Cloud, cx, |this| this.render_cloud(cx)))
            .child(self.option(AiChoice::Skip, cx, |_| div()))
            .child(
                div().mt(px(14.)).flex().child(
                    div()
                        .id("ob-local-only")
                        .debug_selector(|| "ob-local-only".into())
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(24.))
                        .cursor_pointer()
                        .fs_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if self.local_only { p.text } else { p.text2 }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_local_only(!this.local_only, cx);
                        }))
                        .child(self.env.t(StringKey::ObAiLocalOnly))
                        .child(self.switch(self.local_only)),
                ),
            )
            .child(self.note(self.env.t(local_only_note)).mt(px(6.)))
            .children(self.ai_error.as_ref().map(|error| {
                self.note(format!("✗ {error}"))
                    .debug_selector(|| "ob-ai-error".into())
                    .mt(px(10.))
                    .text_color(rgb(p.accent))
            }))
    }

    fn switch(&self, on: bool) -> Div {
        let p = self.env.palette();
        div()
            .flex()
            .flex_none()
            .items_center()
            .w(px(26.))
            .h(px(14.))
            .pl(px(if on { 15. } else { 2. }))
            .border_1()
            .border_color(rgb(p.border_strong))
            .bg(rgb(if on { p.accent } else { p.content }))
            .child(div().size(px(8.)).bg(rgb(if on { p.app } else { p.text })))
    }

    /// One place where the AI can run. The chosen one shows its settings.
    fn option(
        &self,
        choice: AiChoice,
        cx: &Context<Self>,
        settings: impl FnOnce(&Self) -> Div,
    ) -> Div {
        let p = self.env.palette();
        let chosen = self.ai_choice == choice;
        let (title, sub) = match choice {
            AiChoice::Local => (StringKey::ObAiLocalTitle, StringKey::ObAiLocalSub),
            AiChoice::Apple => (StringKey::ObAiAppleTitle, StringKey::ObAiAppleSub),
            AiChoice::Cloud => (StringKey::ObAiCloudTitle, StringKey::ObAiCloudSub),
            AiChoice::Skip => (StringKey::ObAiSkipTitle, StringKey::ObAiSkipSub),
        };
        let badge = (choice == AiChoice::Local).then(|| {
            div()
                .flex_none()
                .px(px(5.))
                .py(px(1.))
                .border_1()
                .border_color(rgb(p.accent))
                .fs_xs()
                .text_color(rgb(p.accent))
                .child(self.env.t(StringKey::ObAiRecommended))
        });
        let radio = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .mt(px(3.))
            .size(px(12.))
            .rounded_full()
            .border_1()
            .border_color(rgb(p.border_strong))
            .when(chosen, |el| {
                el.child(div().size(px(6.)).rounded_full().bg(rgb(p.accent)))
            });
        let head = div()
            .id(SharedString::from(format!("ob-ai-option-{choice:?}")))
            .debug_selector(move || format!("ob-ai-option-{choice:?}"))
            .flex()
            .w_full()
            .items_start()
            .gap(px(12.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.set_ai_choice(choice, cx)))
            .child(radio)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .line_tight()
                            .font_weight(FontWeight::MEDIUM)
                            .child(div().fs_md().child(self.env.t(title)))
                            .children(badge),
                    )
                    .child(
                        div()
                            .mt(px(1.))
                            .w_full()
                            .fs_sm()
                            .line_height(relative(1.5))
                            .italic()
                            .text_color(rgb(p.text2))
                            .child(self.env.t(sub)),
                    ),
            );
        self.frame(chosen)
            .mt(px(8.))
            .px(px(14.))
            .py(px(10.))
            .child(head)
            .when(chosen && choice != AiChoice::Skip, |el| {
                el.child(
                    settings(self)
                        .mt(px(10.))
                        .pl(px(24.))
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w_full(),
                )
            })
    }

    /// One of several short choices in a row.
    pub(super) fn chip(&self, id: &'static str, label: &str, on: bool) -> gpui::Stateful<Div> {
        let chip = self.button(id, label, on);
        if on {
            let ink = self.env.palette().text;
            return chip
                .px(px(13.))
                .py(px(7.))
                .border_1()
                .border_color(rgb(ink));
        }
        chip
    }

    // ----- cloud -----------------------------------------------------------

    fn render_cloud(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let openrouter = self.cloud_kind == CloudKind::OpenRouter;
        let other = self.env.t(StringKey::ObAiCloudOther);
        let kinds = div()
            .flex()
            .gap(px(8.))
            .child(
                self.chip("ob-cloud-openrouter", "OpenRouter", openrouter)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_cloud_kind(CloudKind::OpenRouter, cx);
                    })),
            )
            .child(
                self.chip("ob-cloud-custom", other, !openrouter)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_cloud_kind(CloudKind::Custom, cx);
                    })),
            );
        div()
            .debug_selector(|| "ob-ai-cloud-body".into())
            .gap(px(12.))
            .child(kinds)
            .child(if openrouter {
                self.render_openrouter(cx)
            } else {
                self.render_endpoint(EndpointKind::Custom, cx)
            })
            .child(
                self.note(self.env.t(StringKey::ObAiCloudPrivacy))
                    .text_color(rgb(p.text)),
            )
    }

    fn render_openrouter(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let key = self.secret_box(
            Field::OpenRouterKey,
            &self.key_input,
            "sk-or-v1-…",
            cx,
            |this| {
                this.key_error = None;
                &mut this.key_input
            },
        );
        let (status, color) = match (&self.key_error, self.openrouter_key) {
            (Some(error), _) => (error.clone(), p.accent),
            (None, true) => (self.env.t(StringKey::OrSaved).to_owned(), p.text),
            (None, false) => (self.env.t(StringKey::OrNoKey).to_owned(), p.text2),
        };
        let foot = |key| {
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(self.env.t(key).trim().to_owned())
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .child(self.label(StringKey::ObKeyLabel).mb(px(5.)))
            .child(
                div()
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(key))
                    .child(
                        self.button("ob-key-save", self.env.t(StringKey::ObKeySave), true)
                            .on_click(cx.listener(|this, _, _, cx| this.save_key(cx))),
                    ),
            )
            .child(
                self.note(status)
                    .debug_selector(|| "ob-key-status".into())
                    .mt(px(8.))
                    .line_tight()
                    .text_color(rgb(color)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(foot(StringKey::ObKeyFootnotePre))
                    .child(
                        self.link("ob-key-links", "openrouter.ai/keys", p.text3)
                            .on_click(|_, _, cx| cx.open_url("https://openrouter.ai/keys")),
                    )
                    .child(foot(StringKey::ObKeyFootnotePost)),
            )
    }

    // ----- any server ------------------------------------------------------

    /// Address, key and test of a server. The models follow once it answered.
    pub(super) fn render_endpoint(&self, kind: EndpointKind, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let endpoint = self.endpoint(kind);
        let local = kind == EndpointKind::Local;
        let (url, key, address, key_label, test) = if local {
            (
                Field::LocalUrl,
                Field::LocalKey,
                "http://127.0.0.1:11434/v1",
                StringKey::ObAiKeyOptional,
                "ob-ai-test",
            )
        } else {
            (
                Field::CustomUrl,
                Field::CustomKey,
                "https://api.example.com/v1",
                StringKey::ProfileKey,
                "ob-ai-test-custom",
            )
        };
        let url = self.text_box(url, &endpoint.url, address, cx, move |this, text| {
            // The field reports its text also when the value did not change.
            if this.endpoint(kind).url != text {
                this.type_url(kind, text);
            }
        });
        let key = self.secret_box(key, &endpoint.key, "", cx, move |this| {
            let endpoint = this.endpoint_mut(kind);
            endpoint.changed();
            &mut endpoint.key
        });
        let field = |label, input: gpui::AnyElement| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w_full()
                .child(self.label(label).mb(px(5.)))
                .child(input)
        };
        let ready = !endpoint.url.trim().is_empty();
        let test_label = if endpoint.testing {
            "···"
        } else {
            self.env.t(StringKey::ObAiTest)
        };
        let result = if endpoint.verified {
            let n = endpoint.models.len().to_string();
            let text =
                ferripost_core::i18n::fmt(self.env.language, StringKey::ObAiTestOk, &[("n", &n)]);
            Some(self.note(text).text_color(rgb(p.text)))
        } else {
            endpoint.error.as_ref().map(|error| {
                self.note(format!("✗ {error}"))
                    .debug_selector(|| "ob-ai-endpoint-error".into())
                    .text_color(rgb(p.accent))
            })
        };
        let test_row = div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            .child(
                self.button(test, test_label, ready)
                    .when(!ready, |el| el.cursor_default().text_color(rgb(p.text3)))
                    .on_click(cx.listener(move |this, _, _, cx| this.test_endpoint(kind, cx))),
            )
            .children(result.map(|note| note.flex_1().min_w_0()));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .gap(px(10.))
            .child(field(StringKey::ObAiUrlLabel, url.into_any_element()))
            .child(field(key_label, key.into_any_element()))
            .when(!local, |el| {
                let style = self.render_api_style(cx).into_any_element();
                el.child(field(StringKey::ProfileStyle, style))
            })
            .child(test_row)
            .when(endpoint.verified, |el| {
                el.child(self.render_models(kind, cx))
                    .children(local.then(|| self.render_decision(cx)).flatten())
            })
    }

    fn render_api_style(&self, cx: &Context<Self>) -> Div {
        let options = vec![
            self.env.t(StringKey::ProfileStyleChat).into(),
            self.env.t(StringKey::ProfileStyleResponses).into(),
        ];
        let chosen = usize::from(self.custom.style == ApiStyle::Responses);
        let select = self.select("ob-api-style", options, Some(chosen), cx, |this, i, _| {
            this.custom.changed();
            this.custom.style = if i == 0 {
                ApiStyle::Chat
            } else {
                ApiStyle::Responses
            };
        });
        div().flex().child(div().w(px(240.)).child(select))
    }

    pub(super) fn select(
        &self,
        id: &'static str,
        options: Vec<SharedString>,
        chosen: Option<usize>,
        cx: &Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> Select {
        let id = SharedString::from(id);
        let (toggle, picked) = (cx.weak_entity(), cx.weak_entity());
        Select::new(id.clone(), self.look(), options)
            .square()
            .chosen(chosen)
            .open(self.open_select.as_ref() == Some(&id))
            .on_toggle(move |open, _, cx| {
                let id = id.clone();
                let _ = toggle.update(cx, |this, cx| {
                    this.open_select = open.then_some(id);
                    cx.notify();
                });
            })
            .on_pick(move |i, _, cx| {
                let _ = picked.update(cx, |this, cx| {
                    this.open_select = None;
                    pick(this, i, cx);
                    cx.notify();
                });
            })
    }

    // ----- the organization's profiles -------------------------------------

    fn render_org_profiles(&self, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let profiles = self.org_profiles();
        div()
            .debug_selector(|| "ob-org-profiles".into())
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .child(
                self.frame(false)
                    .mt(px(22.))
                    .p(px(14.))
                    .child(self.label(StringKey::ObOrgProfilesLabel).mb(px(4.)))
                    .when(profiles.is_empty(), |el| {
                        el.child(self.note(self.env.t(StringKey::ObOrgNoProfiles)).mt(px(6.)))
                    })
                    .children(
                        profiles
                            .iter()
                            .enumerate()
                            .map(|(i, profile)| self.render_org_profile(i, profile, cx)),
                    ),
            )
            .child(
                self.note(self.env.t(StringKey::ObKeyModelsNote))
                    .mt(px(12.))
                    .text_color(rgb(p.text3)),
            )
    }

    fn render_org_profile(&self, i: usize, profile: &OrgAiProfile, cx: &Context<Self>) -> Div {
        let p = self.env.palette();
        let ready = profile.is_local || profile.has_key;
        let state = if profile.has_key {
            self.env.t(StringKey::ObOrgKeySaved)
        } else if profile.is_local {
            self.env.t(StringKey::ObOrgNoKeyNeeded)
        } else {
            "—"
        };
        let address = profile.base_url.split("://").last().unwrap_or_default();
        let key = (!profile.is_local).then(|| {
            let editing = self.org_key_profile.as_deref() == Some(&profile.id);
            let placeholder = self.env.t(if profile.has_key {
                StringKey::ProfileKeySaved
            } else {
                StringKey::ProfileKeyPh
            });
            let (select, save) = (profile.id.clone(), profile.id.clone());
            let field = if editing {
                self.secret_box(
                    Field::OrgKey,
                    &self.org_key_input,
                    placeholder,
                    cx,
                    |this| &mut this.org_key_input,
                )
                .into_any_element()
            } else {
                // One field serves all profiles. It moves to the one that the
                // user clicks.
                div()
                    .id(("ob-org-key", i))
                    .debug_selector(move || format!("ob-org-key-{i}"))
                    .px(px(10.))
                    .py(px(7.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.content))
                    .fs_xs()
                    .line_tight()
                    .text_color(rgb(p.text2))
                    .cursor_text()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_org_key_input(&select, cx);
                        window.focus(this.field(Field::OrgKey), cx);
                    }))
                    .child(placeholder)
                    .into_any_element()
            };
            div()
                .mt(px(8.))
                .flex()
                .w_full()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(field))
                .child(
                    self.button("ob-org-key-save", self.env.t(StringKey::ObKeySave), true)
                        .id(("ob-org-key-save", i))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.org_key_profile.as_deref() == Some(&save) {
                                this.save_org_key_current(cx);
                            }
                        })),
                )
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .py(px(10.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(profile.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_xs()
                            .text_color(rgb(p.text2))
                            .child(one_line(address.to_owned())),
                    )
                    .child(
                        div()
                            .flex_none()
                            .fs_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if ready { p.text } else { p.text2 }))
                            .child(state),
                    ),
            )
            .children(key)
    }
}
