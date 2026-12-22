//! "Add to calendar?": an appointment that the analysis found in a mail.
//! Its text comes from the mail and is only shown as plain text.

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::EventSuggestionView;
use gpui::prelude::*;
use gpui::{App, ClickEvent, Div, FontWeight, Stateful, Window, div, px, rgb};

use super::parts::look;
use crate::calendar_ui::format::format_suggestion_when;
use crate::calendar_ui::named_id;
use crate::chrome::sidebar::tooltip_for;
use crate::reader::ReaderEnv;
use crate::type_scale::{TypeScale as _, reading_font};

/// What the user does with a suggestion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuggestionAction {
    Add,
    Edit,
    Dismiss,
}

impl SuggestionAction {
    const ALL: [Self; 3] = [Self::Add, Self::Edit, Self::Dismiss];

    fn label(self) -> StringKey {
        match self {
            Self::Add => StringKey::EventSuggestAdd,
            Self::Edit => StringKey::EventSuggestEdit,
            Self::Dismiss => StringKey::EventSuggestDismiss,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Add => "suggestion-add",
            Self::Edit => "suggestion-edit",
            Self::Dismiss => "suggestion-dismiss",
        }
    }
}

pub fn suggestion_card<F>(
    env: &ReaderEnv,
    suggestion: &EventSuggestionView,
    on_action: impl Fn(SuggestionAction) -> F,
) -> Div
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let p = env.palette();
    let system = ferripost_dav::calendar::Zone::system().id;
    let when = format_suggestion_when(
        suggestion.all_day,
        &suggestion.start_local,
        &suggestion.end_local,
        suggestion.tzid.as_deref(),
        env.lang,
        &system,
    );
    let place: Vec<&str> = [&suggestion.location, &suggestion.link]
        .into_iter()
        .filter_map(|part| part.as_deref())
        .filter(|part| !part.trim().is_empty())
        .collect();
    let kind = if suggestion.confirmed {
        StringKey::EventSuggestConfirmed
    } else {
        StringKey::EventSuggestProposed
    };
    let row = |key: StringKey, value: String| {
        div()
            .flex()
            .items_baseline()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .min_w(px(52.))
                    .fs_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text2))
                    .child(env.t(key)),
            )
            .child(div().flex_1().min_w_0().fs_sm().child(value))
    };
    let card = div()
        .debug_selector(|| "event-suggestion-card".into())
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .mb(px(10.))
        .px(px(12.))
        .pt(px(8.))
        .pb(px(10.))
        .rounded(look(env).control())
        .border_1()
        .border_dashed()
        .border_color(rgb(p.text))
        .bg(rgb(p.content))
        .text_color(rgb(p.text))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(px(8.))
                .fs_xs()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(env.t(StringKey::EventSuggestHead)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text2))
                        .child(env.t(kind)),
                ),
        )
        .child(
            div()
                .fs_base()
                .line_height(gpui::relative(1.3))
                .font_family(reading_font(env.theme))
                .font_weight(FontWeight::SEMIBOLD)
                .child(suggestion.title.clone()),
        )
        .child(row(StringKey::EventSuggestWhen, when))
        .when(!place.is_empty(), |el| {
            el.child(row(StringKey::EventSuggestWhere, place.join(" · ")))
        });
    if suggestion.accepted {
        return card.child(
            div()
                .debug_selector(|| "suggestion-added".into())
                .mt(px(2.))
                .fs_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::EventSuggestAdded)),
        );
    }
    card.child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .mt(px(4.))
            .children(SuggestionAction::ALL.map(|action| {
                let enabled = action != SuggestionAction::Add || suggestion.calendar_id.is_some();
                let button = action_button(env, action, suggestion.id, enabled);
                if enabled {
                    button.on_click(on_action(action))
                } else {
                    button.tooltip(tooltip_for(
                        env.t(StringKey::EventSuggestNoCalendar).to_owned(),
                        None,
                        env.lang,
                    ))
                }
            })),
    )
}

fn action_button(
    env: &ReaderEnv,
    action: SuggestionAction,
    id: i64,
    enabled: bool,
) -> Stateful<Div> {
    let p = env.palette();
    let main = action == SuggestionAction::Add;
    div()
        .id(named_id(action.name(), id.unsigned_abs() as usize))
        .debug_selector(move || action.name().into())
        .px(px(11.))
        .py(px(4.))
        .rounded(look(env).small())
        .border_1()
        .border_color(rgb(if main { p.accent } else { p.border }))
        .fs_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .map(|el| {
            if main {
                el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
            } else {
                el.text_color(rgb(p.text))
            }
        })
        .when(enabled, |el| {
            el.cursor_pointer().hover(|el| {
                if main {
                    el.opacity(0.9)
                } else {
                    el.bg(rgb(p.selected))
                }
            })
        })
        .when(!enabled, |el| el.opacity(0.55))
        .child(env.t(action.label()))
}
