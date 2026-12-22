//! Rendering of single events:
//! time-grid block, all-day band and month chip. Shared: calendar color as
//! left edge, ↻ for series, ● for "not yet synced", struck through for
//! cancelled events.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Div, FontWeight, SharedString, div, px, rgb};

use crate::calendar_ui::format::{day_time_label, hhmm};
use crate::calendar_ui::types::CalendarInstance;
use crate::reader::ReaderEnv;
use crate::theme::Palette;

/// Below this block width (px) only the title remains, single line with
/// ellipsis.
pub const TINY_BLOCK_PX: f32 = 96.;

/// The ↻/● glyphs of an event (recurring / not yet synced).
pub fn glyphs(env: &ReaderEnv, event: &CalendarInstance, p: &Palette) -> Option<Div> {
    if !event.recurring && !event.pending {
        return None;
    }
    let _ = env;
    let mut row = div().flex().gap_1().fs_xs().text_color(rgb(p.text3));
    if event.recurring {
        row = row.child(div().child("↻"));
    }
    if event.pending {
        row = row.child(div().child("●"));
    }
    Some(row)
}

/// The "Declined" word drawn on events from the Declined list.
pub fn declined_word(env: &ReaderEnv, event: &CalendarInstance, p: &Palette) -> Option<Div> {
    if !event.is_declined() {
        return None;
    }
    Some(
        div()
            .fs_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.danger))
            .child(env.t(StringKey::CvDeclined)),
    )
}

/// The display title of an event (fallback: "(No title)").
pub fn event_title(env: &ReaderEnv, event: &CalendarInstance) -> String {
    if event.summary.is_empty() {
        env.t(StringKey::CvNoTitle).to_owned()
    } else {
        event.summary.clone()
    }
}

/// A block in the time grid (absolutely positioned by the parent).
#[allow(clippy::too_many_arguments)]
pub fn timed_block(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    selected: bool,
    compact: bool,
    tiny: bool,
    day: chrono::NaiveDate,
    p: &Palette,
) -> Div {
    let title = event_title(env, event);
    let declined = event.is_declined();
    let cancelled = event.is_cancelled();
    let meta = if compact || tiny {
        None
    } else {
        let mut parts = Vec::new();
        if declined {
            parts.push(env.t(StringKey::CvDeclined).to_owned());
        }
        parts.push(day_time_label(event.start_utc, event.end_utc, day, false));
        if let Some(loc) = &event.location {
            parts.push(loc.clone());
        }
        Some(parts.join(" · "))
    };
    let mut el = div()
        .flex()
        .flex_col()
        .gap_0p5()
        .h_full()
        .w_full()
        .overflow_hidden()
        .border_l_2()
        .border_color(rgb(color))
        .bg(rgb(p.raised))
        .px_1p5()
        .py_0p5()
        .when(selected, |el| el.bg(rgb(p.selected)))
        .when(cancelled, |el| el.opacity(0.55))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .one_line()
                        .fs_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .when(cancelled, |el| el.line_through())
                        .child(title),
                )
                .when_some(glyphs(env, event, p), |el, g| el.child(g)),
        );
    if let Some(meta) = meta {
        el = el.child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .one_line()
                .child(meta),
        );
    }
    if declined {
        el = el.child(
            div()
                .fs_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.danger))
                .child(env.t(StringKey::CvDeclined)),
        );
    }
    el
}

/// A band in the all-day row or multi-day (grid position from outside).
/// Clipped sides (the event starts/ends outside the visible range) get a flat
/// edge and a continuation arrow instead of a rounded cap.
pub fn banner_bar(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    selected: bool,
    clipped_start: bool,
    clipped_end: bool,
    p: &Palette,
) -> Div {
    let title = event_title(env, event);
    let cancelled = event.is_cancelled();
    let declined = event.is_declined();
    div()
        .flex()
        .items_center()
        .gap_1()
        .h_full()
        .w_full()
        .overflow_hidden()
        .bg(rgb(color))
        .px_1p5()
        // Rounded caps only on sides that are not clipped.
        .when(!clipped_start, |el| el.rounded_l_sm())
        .when(!clipped_end, |el| el.rounded_r_sm())
        .when(selected, |el| el.border_2().border_color(rgb(p.focus)))
        .when(cancelled, |el| el.opacity(0.55))
        // Declined events render dashed/struck.
        .when(declined, |el| el.opacity(0.6))
        .when(clipped_start, |el| {
            el.child(div().fs_xs().text_color(rgb(0xffffff)).child("‹"))
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .one_line()
                .fs_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(0xffffff))
                .when(cancelled || declined, |el| el.line_through())
                .child(title),
        )
        .when_some(declined_word(env, event, p), |el, w| {
            el.child(w.text_color(rgb(0xffffff)))
        })
        .when_some(glyphs(env, event, p), |el, g| {
            el.child(g.text_color(rgb(0xffffff)))
        })
        .when(clipped_end, |el| {
            el.child(div().fs_xs().text_color(rgb(0xffffff)).child("›"))
        })
}

/// An entry of a month cell: timed events with time, bands filled.
pub fn month_chip(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    selected: bool,
    banner: bool,
    day: chrono::NaiveDate,
    p: &Palette,
) -> Div {
    let title = event_title(env, event);
    let cancelled = event.is_cancelled();
    let time_label = if banner {
        None
    } else {
        Some(day_time_label(event.start_utc, event.end_utc, day, true))
    };
    let fg = if banner { 0xffffff } else { p.text };
    let fg_dim = if banner { 0xffffff } else { p.text3 };
    div()
        .flex()
        .items_baseline()
        .gap_1()
        .w_full()
        .overflow_hidden()
        .rounded_sm()
        .px_1()
        .when(banner, |el| el.bg(rgb(color)))
        .when(!banner, |el| {
            el.border_l_2().border_color(rgb(color)).bg(rgb(p.raised))
        })
        .when(selected, |el| el.border_1().border_color(rgb(p.focus)))
        .when(cancelled, |el| el.opacity(0.55))
        .when_some(time_label, |el, label| {
            el.child(
                div()
                    .flex_none()
                    .fs_xs()
                    .text_color(rgb(fg_dim))
                    .child(label),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .one_line()
                .fs_xs()
                .text_color(rgb(fg))
                .when(cancelled, |el| el.line_through())
                .child(title),
        )
        .when_some(declined_word(env, event, p), |el, w| {
            el.child(w.text_color(rgb(if banner { 0xffffff } else { p.danger })))
        })
        .when_some(glyphs(env, event, p), |el, g| {
            el.child(g.text_color(rgb(fg_dim)))
        })
}

/// The time label of a rail agenda row: "All day" or `HH:mm`.
pub fn rail_time_label(env: &ReaderEnv, event: &CalendarInstance) -> String {
    if event.all_day {
        env.t(StringKey::CvAllDayShort).to_owned()
    } else {
        hhmm(event.start_utc)
    }
}

/// A shared string id for a named element.
pub fn named_id(name: &'static str, index: usize) -> gpui::ElementId {
    gpui::ElementId::NamedInteger(SharedString::from(name), index as u64)
}
