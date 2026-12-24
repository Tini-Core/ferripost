//! The optional model for quick decisions: only on the user's own servers.

use ferripost_core::i18n::{StringKey, t};
use gpui::{Context, Div, div, prelude::*, px, rgb};

use super::SettingsView;
use super::rows::help;
use super::task_models::{ModelTask, list_note, model_list, provider_line, test_line, typed_model};
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;

pub(super) fn card(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let task = ModelTask::Decide;
    let (profile, model) = view.task_models.of(task.key());
    let known = view.ai_profiles.iter().find(|known| known.id == *profile);
    let quiet = |key| div().fs_xs().text_color(rgb(p.text3)).child(t(lang, key));
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(quiet(StringKey::ModelDecisionSub))
        .child(help(p, t(lang, StringKey::DecisionExplain)))
        .child(help(p, t(lang, StringKey::DecisionUses)).text_color(rgb(p.text3)))
        .child(provider_line(view, task, p, cx).mt(px(6.)));
    let Some(known) = known else {
        return card;
    };
    // Without a model the list below says what to do.
    if let Some(text) = view.block_text(task).filter(|_| !model.is_empty()) {
        card = card.child(help(p, text).text_color(rgb(p.accent)));
    }
    let list = model_list(view, task, profile, model, p, cx);
    let missing = list.is_none() && matches!(view.models.lists.get(profile), Some(Ok(_)));
    card.child(
        div()
            .mt(px(6.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(list)
            .children(list_note(view, profile, p))
            .when(missing, |el| {
                el.child(quiet(StringKey::DecisionNoModels).text_color(rgb(p.text2)))
            })
            .child(quiet(StringKey::DecisionModelHint))
            .child(typed_model(view, task, profile, p, cx))
            .when(!model.is_empty(), |el| {
                let label = StringKey::DecisionTest;
                el.child(test_line(view, task, profile, model, label, p, cx))
            })
            .when(known.on_device(), |el| {
                el.child(quiet(StringKey::DecisionLocalNote))
            }),
    )
}
