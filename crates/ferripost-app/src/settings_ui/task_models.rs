//! Which provider and model does what, for experts.

use ferripost_ai::providers::local_detect::is_decision_model_name;
use ferripost_core::i18n::{StringKey, t};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::SettingsView;
use super::rows::{NoteTone, note_line, setting_row};
use crate::select::Select;
use crate::text_edit::TextField;
use crate::theme::Palette;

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

    fn row(self) -> (&'static str, StringKey, Option<StringKey>) {
        use StringKey::*;
        match self {
            Self::Sort => ("modelSort", SetModelSort, Some(SetModelSortDesc)),
            Self::Write => ("modelWrite", SetModelWrite, Some(SetModelWriteDesc)),
            Self::Decide => (
                "modelDecision",
                SetModelDecision,
                Some(SetModelDecisionDesc),
            ),
            Self::Dictate => ("modelDictation", SetModelDictationHead, None),
        }
    }
}

/// The row of a task: the provider at the right, its models below.
pub fn task_model_row(
    view: &SettingsView,
    task: ModelTask,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let (id, label, note) = task.row();
    let (profile, model) = view.task_models.of(task.key());
    let below = view
        .ai_profiles
        .iter()
        .find(|known| known.id == *profile)
        .map(|_| models(view, task, profile, model, p, cx));
    setting_row(
        p,
        lang,
        id,
        t(lang, label),
        note.map(|note| t(lang, note)),
        true,
        view.state.focused_setting == id,
        Some(provider(view, task, profile, p, cx).into_any_element()),
        below,
    )
}

fn provider(
    view: &SettingsView,
    task: ModelTask,
    current: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Select {
    let lang = view.state.language;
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
    if let Some(label) = apple.filter(|_| view.apple_available || current == "apple") {
        ids.push("apple".to_owned());
        names.push(t(lang, label).into());
    }
    for profile in &view.ai_profiles {
        let hidden = (view.state.local_only && !profile.is_local)
            || (task == ModelTask::Decide && profile.builtin);
        if hidden && profile.id != current {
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
    view.select(id, p, names, chosen, cx, move |v, i, cx| {
        // A model belongs to its provider.
        v.assign_model(task, &ids[i], "", cx);
    })
}

fn models(
    view: &SettingsView,
    task: ModelTask,
    profile: &str,
    model: &str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let lang = view.state.language;
    let key = task.key();
    let mut options: Vec<String> = view
        .profile_models
        .get(profile)
        .map(|models| {
            models
                .iter()
                .filter(|name| (task == ModelTask::Decide) == is_decision_model_name(name))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !model.is_empty() && !options.iter().any(|name| name == model) {
        options.insert(0, model.to_owned());
    }
    let list = (!options.is_empty()).then(|| {
        let mut names: Vec<SharedString> = options.iter().map(|name| name.clone().into()).collect();
        // Shown while nothing is chosen.
        let chosen = options.iter().position(|name| name == model);
        if chosen.is_none() {
            options.insert(0, String::new());
            names.insert(0, t(lang, StringKey::ModelPick).into());
        }
        let profile = profile.to_owned();
        view.select(
            format!("task-model-{key}"),
            p,
            names,
            chosen.or(Some(0)),
            cx,
            move |v, i, cx| v.assign_model(task, &profile, &options[i], cx),
        )
    });
    let typed = view.typed_model.as_ref().filter(|(of, _)| *of == key);
    let owner = profile.to_owned();
    let field = TextField::bound(
        &view.field(format!("task-model-{key}"), cx),
        typed.map_or("", |(_, text)| text.as_str()),
        p,
        cx,
        move |v, text, _| v.typed_model = Some((key, text.to_owned())),
    )
    .placeholder(t(lang, StringKey::ModelFreeText))
    .compact();
    // The OpenRouter profile has a default for each task.
    let missing = model.is_empty() && profile != "openrouter";
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(8.))
        .when(missing, |el| {
            let text = t(lang, StringKey::TaskBlockedNoModel);
            el.child(note_line(p, text, NoteTone::Danger).mt_0())
        })
        .children(list)
        .child(
            div()
                .debug_selector(move || format!("task-model-id-{key}"))
                .w(px(320.))
                .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                    if ev.keystroke.key != "enter" {
                        return;
                    }
                    cx.stop_propagation();
                    if let Some((_, text)) = v.typed_model.take() {
                        let text = text.trim();
                        if !text.is_empty() {
                            v.assign_model(task, &owner, text, cx);
                        }
                    }
                    cx.notify();
                }))
                .child(field),
        )
        .into_any_element()
}
