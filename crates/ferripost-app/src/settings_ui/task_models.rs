//! TaskModels pickers (`triage`, `draft`, `decision`, `stt`, `searchModel`)
//! for Settings › Ferris.

use ferripost_core::i18n::{StringKey, t};
use gpui::{Context, Div, div, prelude::*, px, rgb};

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::MIN_FONT;
use crate::text_edit::TextField;
use crate::theme::Palette;

pub fn render_task_model_picker(
    view: &SettingsView,
    task: &'static str,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let local_only = view.state.local_only;
    let a = &view.task_models;
    let (cur_profile, cur_model) = match task {
        "triage" => (&a.triage_profile, &a.triage_model),
        "draft" => (&a.draft_profile, &a.draft_model),
        "decision" => (&a.decision_profile, &a.decision_model),
        "stt" => (&a.stt_profile, &a.stt_model),
        _ => (&a.triage_profile, &a.triage_model),
    };

    // Candidate profiles for this task.
    let mut choices: Vec<(String, String)> = Vec::new();
    if task == "decision" {
        choices.push((String::new(), t(lang, StringKey::DecisionOff).to_owned()));
    }
    if (task == "triage" || task == "stt") && view.apple_available {
        choices.push(("apple".to_owned(), "Apple".to_owned()));
    }
    for prof in &view.ai_profiles {
        if local_only && !prof.is_local {
            continue;
        }
        if task == "decision" && prof.builtin {
            continue;
        }
        choices.push((prof.id.clone(), prof.name.clone()));
    }

    let current_label = choices
        .iter()
        .find(|(id, _)| id == cur_profile)
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| {
            if cur_profile.is_empty() {
                "—".to_owned()
            } else {
                cur_profile.clone()
            }
        });

    let next_choice = if choices.is_empty() {
        None
    } else {
        let pos = choices
            .iter()
            .position(|(id, _)| id == cur_profile)
            .unwrap_or(choices.len() - 1);
        Some(choices[(pos + 1) % choices.len()].0.clone())
    };

    let editing_model = view.task_model_editing == Some(task);
    let model_text = if cur_model.is_empty() {
        if cur_profile == "apple" {
            t(lang, StringKey::SetFerrisLocal).to_owned()
        } else {
            "—".to_owned()
        }
    } else {
        cur_model.clone()
    };

    let task_idx: usize = match task {
        "triage" => 0,
        "draft" => 1,
        "decision" => 2,
        "stt" => 3,
        _ => 4,
    };

    let mut row = div()
        .debug_selector(move || format!("task-picker-{task}"))
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .id(("task-prof", task_idx))
                .px_2()
                .py_0p5()
                .rounded_sm()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.raised))
                .text_size(px(MIN_FONT))
                .text_color(rgb(p.text))
                .when_some(next_choice, |el, next_id| {
                    let cur_m = cur_model.clone();
                    el.cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.set_task_assignment_local(task, &next_id, &cur_m);
                            cx.emit(SettingsAction::SetTaskModel {
                                task: task.to_owned(),
                                profile_id: next_id.clone(),
                                model: cur_m.clone(),
                            });
                            cx.notify();
                        }))
                })
                .child(current_label),
        );

    if !cur_profile.is_empty() && cur_profile != "apple" {
        let prof_for_key = cur_profile.clone();
        row = row.child(
            div()
                .id(("task-model", task_idx))
                .debug_selector(move || format!("task-model-{task}"))
                .map(|el| {
                    if editing_model {
                        return el
                            .min_w(px(180.))
                            .on_key_down(cx.listener(move |v, ev: &gpui::KeyDownEvent, _, cx| {
                                v.handle_task_model_key(task, &prof_for_key, ev, cx);
                            }))
                            .child(
                                TextField::bound(
                                    &view.task_model_focus,
                                    cur_model,
                                    p,
                                    cx,
                                    move |v, text, _| v.set_task_model(task, text),
                                )
                                .boxed(),
                            );
                    }
                    el.px_2p5()
                        .py_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .text_sm()
                        .text_color(rgb(if cur_model.is_empty() {
                            p.text3
                        } else {
                            p.text
                        }))
                        .cursor_text()
                        .on_click(cx.listener(move |v, _, window, cx| {
                            v.task_model_editing = Some(task);
                            window.focus(&v.task_model_focus);
                            cx.notify();
                        }))
                        .child(model_text)
                }),
        );
    }

    row
}
