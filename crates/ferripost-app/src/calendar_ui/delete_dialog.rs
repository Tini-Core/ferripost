//! The question before an event that is chosen in the grid is deleted with
//! the Delete key.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px, rgb};

use super::calendar_sheet::{CalendarSheet, EditorEvent};
use super::editor_prompts::scope_choice;
use super::types::DeleteTarget;
use crate::overlays::card::{backdrop, card};
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

pub(super) fn render_delete_dialog(
    target: &DeleteTarget,
    env: &ReaderEnv,
    focus: &gpui::FocusHandle,
    cx: &mut Context<CalendarSheet>,
) -> impl IntoElement {
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let summary = if target.summary.is_empty() {
        env.t(StringKey::CvNoTitle)
    } else {
        &target.summary
    };
    let guests = target.guests.map(|count| {
        div()
            .mt(px(-6.))
            .mb(px(12.))
            .fs_sm()
            .line_height(gpui::relative(1.45))
            .child(div().mb(px(4.)).text_color(rgb(p.text2)).child(env.fmt(
                StringKey::CvDeleteHasAttendees,
                &[("n", &count.to_string())],
            )))
            .child(
                div()
                    .id("delete-notify")
                    .debug_selector(|| "delete-notify".into())
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .cursor_pointer()
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(EditorEvent::ToggleDeleteNotify);
                    }))
                    .child(div().mt(px(3.)).child(look.check_box(target.notify)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(env.t(StringKey::CvNotifyDelete)),
                    ),
            )
    });
    let actions = if target.recurring {
        let (choose, cancel) = (cx.weak_entity(), cx.weak_entity());
        scope_choice(
            env,
            true,
            move |scope, _, cx| {
                let _ = choose.update(cx, |_, cx| cx.emit(EditorEvent::DeleteTarget(Some(scope))));
            },
            move |_, cx| {
                let _ = cancel.update(cx, |_, cx| cx.emit(EditorEvent::CancelDelete));
            },
        )
    } else {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                look.small_primary("delete-target-confirm", env.t(StringKey::CvDelete), true)
                    .track_focus(focus)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(EditorEvent::DeleteTarget(None));
                    })),
            )
            .child(
                look.text_button("delete-target-cancel", env.t(StringKey::Cancel))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::CancelDelete))),
            )
    };
    backdrop("delete-scrim", 0.28).occlude().child(
        card("delete-target", 340., look)
            .mt(px(90.))
            .pt(px(16.))
            .px(px(18.))
            .pb(px(14.))
            .text_color(rgb(p.text))
            .child(
                div()
                    .fs_sm()
                    .line_tight()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(env.t(StringKey::CvDeleteTitle)),
            )
            .child(
                div()
                    .mt(px(6.))
                    .mb(px(14.))
                    .fs_lg()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .child(summary.to_owned()),
            )
            .children(guests)
            .child(actions),
    )
}
