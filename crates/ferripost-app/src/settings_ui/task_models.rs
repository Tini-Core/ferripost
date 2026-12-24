//! Which provider and model does what, for experts.

use ferripost_ai::dictation::LOCAL;
use ferripost_ai::providers::catalog::{CatalogUse, is_openrouter_id, suggested_models};
use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px, rgb};

use super::SettingsView;
use super::model_panel::{Outcome, failure_details, verdict};
use super::rows::{help, plain_button, setting_row, strong_button};
use crate::select::Select;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// A task with a provider of its own (`ai.<task>Profile`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ModelTask {
    Sort,
    Write,
    Decide,
    Dictate,
}

impl ModelTask {
    pub fn key(self) -> &'static str {
        match self {
            Self::Sort => "triage",
            Self::Write => "draft",
            Self::Decide => "decision",
            Self::Dictate => "stt",
        }
    }

    /// The place of the test of a model that is typed in.
    fn custom_slot(self) -> &'static str {
        match self {
            Self::Sort => "custom-triage",
            _ => "custom-draft",
        }
    }
}

/// The row of a task: what it does, and below its provider and its models.
pub fn task_model_row(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    use StringKey::*;
    let lang = view.state.language;
    let (id, label, note) = match task {
        ModelTask::Sort => ("modelSort", SetModelSort, SetModelSortDesc),
        ModelTask::Write => ("modelWrite", SetModelWrite, SetModelWriteDesc),
        ModelTask::Decide => ("modelDecision", SetModelDecision, SetModelDecisionDesc),
        ModelTask::Dictate => ("modelDictation", SetDictation, SetDictationAppleDesc),
    };
    let below = if task == ModelTask::Decide {
        super::decision_model::card(view, p, cx)
    } else {
        task_card(view, task, p, cx)
    };
    setting_row(
        p,
        lang,
        id,
        t(lang, label),
        // Dictation has its explanation in the row above.
        (task != ModelTask::Dictate).then(|| t(lang, note)),
        true,
        view.state.focused_setting == id,
        None,
        Some(below.into_any_element()),
    )
}

/// The provider of a task, why it rests, and the models to choose from.
fn task_card(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let (profile, model) = view.task_models.of(task.key());
    let known = view.ai_profiles.iter().find(|known| known.id == *profile);
    let models = match known {
        None if profile == "apple" => {
            let note = match task {
                ModelTask::Dictate => StringKey::TaskAppleNote,
                _ => StringKey::FmCloudDimmed,
            };
            Some(help(p, t(lang, note)).into_any_element())
        }
        None if profile == LOCAL => {
            Some(help(p, t(lang, StringKey::TaskSpeechNote)).into_any_element())
        }
        None => None,
        Some(known) if known.builtin => Some(catalog(view, task, model, p, cx)),
        Some(known) => Some(server_models(
            view,
            task,
            &known.id,
            &known.name,
            model,
            p,
            cx,
        )),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(provider_line(view, task, p, cx))
        .children(
            view.block_text(task)
                .map(|text| help(p, text).text_color(rgb(p.accent)).mt(px(-4.))),
        )
        .children(models)
}

/// "Provider" and the list of them.
pub(super) fn provider_line(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let label = t(view.state.language, StringKey::TaskProvider);
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .fs_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(label),
        )
        .child(div().w(px(300.)).child(provider(view, task, p, cx)))
}

fn provider(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Select {
    let lang = view.state.language;
    let current = view.task_models.of(task.key()).0;
    let mut ids = Vec::new();
    let mut names: Vec<SharedString> = Vec::new();
    if task == ModelTask::Decide {
        ids.push(String::new());
        names.push(t(lang, StringKey::DecisionOff).into());
    }
    let apple = match task {
        ModelTask::Sort => Some(StringKey::FmProviderApple),
        ModelTask::Dictate => Some(StringKey::SttProviderApple),
        _ => None,
    };
    // Apple's speech recognition does not depend on Apple Intelligence.
    let there = view.apple_available || current == "apple" || task == ModelTask::Dictate;
    if let Some(label) = apple.filter(|_| there) {
        ids.push("apple".to_owned());
        names.push(t(lang, label).into());
    }
    if task == ModelTask::Dictate {
        ids.push(LOCAL.to_owned());
        names.push(t(lang, StringKey::SetDictationLocal).into());
    }
    for profile in &view.ai_profiles {
        let hidden = (view.state.local_only && !profile.on_device())
            || (task == ModelTask::Decide && profile.builtin);
        if hidden && profile.id != *current {
            continue;
        }
        let place = if profile.is_local {
            StringKey::ProfileLocal
        } else {
            StringKey::ProfileExternal
        };
        ids.push(profile.id.clone());
        names.push(format!("{} · {}", profile.name, t(lang, place)).into());
    }
    let chosen = ids.iter().position(|id| id == current);
    let id = format!("task-provider-{}", task.key());
    view.boxed_select(id, p, names, chosen, cx, move |v, i, cx| {
        v.choose_provider(task, &ids[i], cx);
    })
}

/// A few models of OpenRouter's catalog, and any other by its name.
fn catalog(
    view: &SettingsView,
    task: ModelTask,
    current: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let wanted = match task {
        ModelTask::Write => CatalogUse::Write,
        ModelTask::Dictate => CatalogUse::Dictate,
        _ => CatalogUse::Sort,
    };
    let list = view.models.lists.get("openrouter");
    let known: &[_] = match list {
        Some(Ok(models)) => models,
        _ => &[],
    };
    let rows = suggested_models(known, wanted, current)
        .into_iter()
        .enumerate()
        .map(|(i, model)| {
            let chosen = model.id == current;
            let key = task.key();
            let id = model.id.clone();
            let context = model
                .context
                .map(|size| format!("{}k context", (size as f64 / 1000.).round()));
            div()
                .id((key, i))
                .debug_selector(move || format!("catalog-{key}-{i}"))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(10.))
                .py(px(7.))
                .border_1()
                .border_color(rgb(if chosen { p.text } else { p.border }))
                .when(chosen, |el| el.bg(rgb(p.content)))
                .fs_xs()
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.assign_model(task, "openrouter", &id, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(11.))
                        .border(px(1.5))
                        .border_color(rgb(p.border_strong))
                        .when(chosen, |el| el.child(div().size(px(5.)).bg(rgb(p.text)))),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(model.id.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .italic()
                        .text_color(rgb(p.text2))
                        .children(context),
                )
                .when(model.prompt_per_m > 0., |el| {
                    el.child(
                        div()
                            .flex_none()
                            .px(px(5.))
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_color(rgb(p.text2))
                            .child(format!("${}/M", price(model.prompt_per_m))),
                    )
                })
        });
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(rows)
        .children(list_note(view, "openrouter", p))
        .when(task != ModelTask::Dictate, |el| {
            el.child(custom_model(view, task, p, cx))
        })
        .into_any_element()
}

/// At most three decimals, and none that say nothing.
fn price(dollars: f64) -> String {
    let text = format!("{dollars:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Why there is no list yet.
pub(super) fn list_note(view: &SettingsView, profile: &str, p: &'static Palette) -> Option<Div> {
    let lang = view.state.language;
    let known = view.ai_profiles.iter().find(|known| known.id == profile)?;
    let line = |text: String| div().fs_xs().text_color(rgb(p.text3)).child(text);
    if view.state.local_only && !known.on_device() {
        return Some(line(t(lang, StringKey::ModelListSkipped).to_owned()));
    }
    match view.models.lists.get(profile) {
        Some(Ok(_)) => None,
        Some(Err(problem)) => Some(line(format!("✗ {problem}")).text_color(rgb(p.text2))),
        None => Some(line("…".to_owned())),
    }
}

/// Any other model of OpenRouter. It can be used once it passed the test.
fn custom_model(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let slot = task.custom_slot();
    let Some(typed) = view.models.custom.get(slot) else {
        return div()
            .flex()
            .child(
                look.text_button(slot, t(lang, StringKey::CustomModelToggle))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.models.custom.insert(slot, String::new());
                        window.focus(&v.field(slot, cx));
                        cx.notify();
                    })),
            )
            .into_any_element();
    };
    let id = typed.trim().to_owned();
    let outcome = view.models.test(slot, "openrouter", &id);
    let running = matches!(outcome, Some(Outcome::Running));
    let ready = is_openrouter_id(&id) && !running;
    let field = TextField::bound(&view.field(slot, cx), typed, p, cx, move |v, text, _| {
        v.models.custom.insert(slot, text.to_owned());
    })
    .placeholder(t(lang, StringKey::CustomModelPh))
    .compact();
    let test = cx.listener({
        let id = id.clone();
        move |v, _: &gpui::ClickEvent, _, cx| v.run_model_test(slot, "openrouter", &id, cx)
    });
    let result = outcome.and_then(|outcome| verdict(lang, outcome, true));
    let label = if running {
        "···"
    } else {
        t(lang, StringKey::CustomModelTest)
    };
    div()
        .debug_selector(move || format!("{slot}-box"))
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(10.))
        .border_1()
        .border_dashed()
        .border_color(rgb(p.border))
        .child(help(p, t(lang, StringKey::CustomModelNote)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(move || format!("{slot}-field"))
                        .on_key_down(cx.listener({
                            let id = id.clone();
                            move |v, ev: &gpui::KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "enter" {
                                    cx.stop_propagation();
                                    if ready {
                                        v.run_model_test(slot, "openrouter", &id, cx);
                                    }
                                }
                            }
                        }))
                        .child(field),
                )
                .child(
                    strong_button(look, format!("{slot}-test"), label, ready)
                        .when(ready, |el| el.on_click(test)),
                ),
        )
        .children(result.map(|(works, text)| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .fs_xs()
                .text_color(rgb(if works { p.accent } else { p.text2 }))
                .child(div().flex_1().min_w_0().child(text))
                .when(works, |el| {
                    let apply = t(lang, StringKey::CustomModelApply);
                    el.child(
                        strong_button(look, format!("{slot}-apply"), apply, true).on_click(
                            cx.listener(move |v, _, _, cx| {
                                v.models.custom.remove(slot);
                                v.assign_model(task, "openrouter", &id, cx);
                            }),
                        ),
                    )
                })
        }))
        .into_any_element()
}

/// The models of a server, any other by its name, and a test.
fn server_models(
    view: &SettingsView,
    task: ModelTask,
    profile: &str,
    name: &str,
    model: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = view.state.language;
    let outcome = view.models.test(task.key(), profile, model);
    let failed = match outcome {
        Some(Outcome::Text(test)) => failure_details(lang, test, p),
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(help(
            p,
            &fmt(lang, StringKey::ModelsFrom, &[("name", name)]),
        ))
        .children(model_list(view, task, profile, model, p, cx))
        .children(list_note(view, profile, p))
        .child(typed_model(view, task, profile, p, cx))
        // The test sorts a mail, which says nothing about dictation.
        .when(task != ModelTask::Dictate && !model.is_empty(), |el| {
            let label = StringKey::CustomModelTest;
            el.child(test_line(view, task, profile, model, label, p, cx))
        })
        .children(failed)
        .into_any_element()
}

/// The models that the provider offers, with the chosen one always among them.
pub(super) fn model_list(
    view: &SettingsView,
    task: ModelTask,
    profile: &str,
    model: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Option<Select> {
    let mut options = view.models.names(profile, task);
    if !model.is_empty() && !options.iter().any(|name| name == model) {
        options.insert(0, model.to_owned());
    }
    if options.is_empty() {
        return None;
    }
    let mut names: Vec<SharedString> = options.iter().map(|name| name.clone().into()).collect();
    if model.is_empty() {
        options.insert(0, String::new());
        let pick = t(view.state.language, StringKey::ModelPick);
        names.insert(0, pick.into());
    }
    let chosen = options.iter().position(|name| name == model);
    let profile = profile.to_owned();
    let id = format!("task-model-{}", task.key());
    Some(
        view.boxed_select(id, p, names, chosen, cx, move |v, i, cx| {
            if !options[i].is_empty() {
                v.assign_model(task, &profile, &options[i], cx);
            }
        }),
    )
}

/// A field for a model that the list does not have.
pub(super) fn typed_model(
    view: &SettingsView,
    task: ModelTask,
    profile: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let look = Look::new(view.state.theme, p);
    let key = task.key();
    let typed = view.typed_model.as_ref().filter(|(of, _)| *of == key);
    let typed = typed.map_or("", |(_, text)| text.as_str());
    let ready = !typed.trim().is_empty();
    let field = TextField::bound(
        &view.field(format!("task-model-{key}"), cx),
        typed,
        p,
        cx,
        move |v, text, _| v.typed_model = Some((key, text.to_owned())),
    )
    .placeholder(t(lang, StringKey::ModelFreeText))
    .compact();
    let apply = t(lang, StringKey::CustomModelApply);
    let (by_key, by_click) = (profile.to_owned(), profile.to_owned());
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .debug_selector(move || format!("task-model-id-{key}"))
                .flex()
                .flex_1()
                .min_w_0()
                .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "enter" {
                        cx.stop_propagation();
                        v.apply_typed_model(task, &by_key, cx);
                    }
                }))
                .child(field),
        )
        .child(
            strong_button(look, format!("task-model-apply-{key}"), apply, ready).when(
                ready,
                |el| {
                    el.on_click(cx.listener(move |v, _, _, cx| {
                        v.apply_typed_model(task, &by_click, cx);
                    }))
                },
            ),
        )
}

/// The button that tests the chosen model, and how it went.
pub(super) fn test_line(
    view: &SettingsView,
    task: ModelTask,
    profile: &str,
    model: &str,
    label: StringKey,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let slot = task.key();
    let outcome = view.models.test(slot, profile, model);
    let running = matches!(outcome, Some(Outcome::Running));
    let label = if running { "···" } else { t(lang, label) };
    let (profile, model) = (profile.to_owned(), model.to_owned());
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            plain_button(p, format!("model-test-{slot}"), label, !running).on_click(
                cx.listener(move |v, _, _, cx| v.run_model_test(slot, &profile, &model, cx)),
            ),
        )
        .children(
            outcome
                .and_then(|outcome| verdict(lang, outcome, false))
                .map(|(works, text)| {
                    div()
                        .debug_selector(move || format!("model-verdict-{slot}"))
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .fs_xs()
                        .text_color(rgb(if works { p.accent } else { p.text2 }))
                        .child(text)
                }),
        )
}

#[cfg(test)]
mod tests {
    #[test]
    fn prices_have_no_needless_zeros() {
        for (dollars, text) in [(15., "15"), (0.27, "0.27"), (0.0999, "0.1"), (2.5, "2.5")] {
            assert_eq!(super::price(dollars), text);
        }
    }
}
