//! Rendering of single events: time-grid block, all-day band and month chip.
//!
//! All of them carry the calendar color, ↻ for a series and ● for "not yet
//! synced". Cancelled events are struck through, declined ones only outlined.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Div, FontWeight, SharedString, div, pattern_slash, px, relative, rgb, rgba};

use crate::calendar_ui::format::{day_time_label, hhmm};
use crate::calendar_ui::types::CalendarInstance;
use crate::chrome::sidebar::tooltip_for;
use crate::lists::mix;
use crate::one_line::one_line;
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;

/// Below this block width (px) only the title remains, on one line.
pub const TINY_BLOCK_PX: f32 = 96.;
/// Below this column width (px) blocks get smaller paddings and no times.
pub const NARROW_COL_PX: f32 = 80.;

/// The ↻ and ● of an event, if it has any.
pub(super) fn glyphs(env: &ReaderEnv, event: &CalendarInstance) -> Option<Div> {
    let glyph = |id: &'static str, mark: &'static str, tip| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .tooltip(tooltip_for(env.t(tip).to_owned(), None, env.lang))
            .child(mark)
    };
    (event.recurring || event.pending).then(|| {
        div()
            .flex()
            .flex_none()
            .gap(px(3.))
            .fs_xs()
            .line_height(relative(1.))
            .text_color(rgb(env.palette().text2))
            .when(event.recurring, |el| {
                el.child(glyph("cal-recurring", "↻", StringKey::CvRecurring))
            })
            .when(event.pending, |el| {
                el.child(glyph("cal-pending", "●", StringKey::CvPendingTip))
            })
    })
}

fn declined_word(env: &ReaderEnv, event: &CalendarInstance) -> Option<Div> {
    event.is_declined().then(|| {
        div()
            .flex_none()
            .fs_xs()
            .text_color(rgb(env.palette().text2))
            .child(env.t(StringKey::CvDeclined))
    })
}

fn event_title(env: &ReaderEnv, event: &CalendarInstance) -> String {
    if event.summary.is_empty() {
        env.t(StringKey::CvNoTitle).to_owned()
    } else {
        event.summary.clone()
    }
}

/// The colored surface of an event: `tint` is the share of the calendar color.
fn surface(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    tint: f32,
    edge: bool,
    selected: bool,
) -> Div {
    let p = env.palette();
    let declined = event.is_declined();
    let line = if selected {
        p.text
    } else if declined {
        p.text3
    } else {
        mix(color, p.content, 0.4)
    };
    let hatched = event.pending && !declined;
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .fs_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if declined { p.text2 } else { p.text }))
        .when(declined, |el| el.bg(rgb(p.content)))
        .when(!declined, |el| {
            el.bg(rgb(mix(color, p.content, tint)))
                .hover(|el| el.bg(rgb(mix(color, p.content, tint + 0.1))))
        })
        .when(edge || declined || selected || hatched, |el| {
            el.border_1().border_color(rgb(line))
        })
        .when(declined || hatched, |el| el.border_dashed())
        .when(event.is_cancelled(), |el| el.opacity(0.6).line_through())
        .when(hatched, |el| {
            let stripes = pattern_slash(rgba((color << 8) | 0x2e).into(), 1., 4.);
            el.child(div().absolute().inset_0().bg(stripes))
        })
        .when(!declined, |el| {
            // The calendar color as the left edge.
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(px(3.))
                    .bg(rgb(color)),
            )
        })
}

/// How much room a block in the time grid has.
#[derive(Clone, Copy, Debug)]
pub struct BlockRoom {
    /// Shorter than 40 minutes: title only, centered.
    pub compact: bool,
    pub width: f32,
    /// The day columns are narrow.
    pub narrow: bool,
}

/// A block in the time grid; it fills the place its parent gives it.
pub fn timed_block(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    selected: bool,
    room: BlockRoom,
    day: chrono::NaiveDate,
) -> Div {
    let title = event_title(env, event);
    let one_row = room.compact || room.width < TINY_BLOCK_PX;
    let mut meta = Vec::new();
    if event.is_declined() {
        meta.push(env.t(StringKey::CvDeclined).to_owned());
    }
    meta.push(day_time_label(event.start_utc, event.end_utc, day, false));
    meta.extend(event.location.clone());
    let glyphs = glyphs(env, event);
    let right = match (glyphs.is_some(), room.narrow) {
        (true, true) => 12.,
        (true, false) => 16.,
        (false, true) => 3.,
        (false, false) => 4.,
    };
    surface(env, event, color, 0.16, true, selected)
        .flex()
        .flex_col()
        .gap(px(1.))
        .line_height(relative(if room.narrow { 1.2 } else { 1.25 }))
        // 3 px of color and the padding.
        .pl(px(if room.narrow { 6. } else { 8. }))
        .pr(px(right))
        .when(room.compact, |el| el.justify_center())
        .when(!room.compact, |el| {
            el.py(px(if room.narrow { 1. } else { 2. }))
        })
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex_none()
                .when(event.is_declined(), |el| el.line_through())
                .map(|el| {
                    if one_row {
                        el.child(one_line(title))
                    } else {
                        el.line_clamp(2).child(title)
                    }
                }),
        )
        .when(!one_row && !room.narrow, |el| {
            el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_none()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(env.palette().text2))
                    .child(one_line(meta.join(" · "))),
            )
        })
        .children(glyphs.map(|glyphs| glyphs.absolute().top(px(3.)).right(px(3.))))
}

/// A band in the all-day row. A side that goes on outside the visible days
/// has no gap to the edge.
pub fn banner_bar(env: &ReaderEnv, event: &CalendarInstance, color: u32, selected: bool) -> Div {
    surface(env, event, color, 0.24, false, selected)
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(9.))
        .pr(px(6.))
        .line_height(px(18.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(event.is_declined(), |el| el.line_through())
                .child(one_line(event_title(env, event))),
        )
        .children(declined_word(env, event))
        .children(glyphs(env, event))
}

/// An entry of a month cell: timed events with a dot and the time, bands
/// filled. Narrow cells leave the time out.
pub fn month_chip(
    env: &ReaderEnv,
    event: &CalendarInstance,
    color: u32,
    selected: bool,
    banner: bool,
    narrow: bool,
    day: chrono::NaiveDate,
) -> Div {
    if banner {
        return banner_bar(env, event, color, selected)
            .pl(px(8.))
            .pr(px(5.));
    }
    let p = env.palette();
    let declined = event.is_declined();
    let time = day_time_label(event.start_utc, event.end_utc, day, true);
    // "→ 01:30": the event goes on from the day before.
    let time = match (narrow, time.starts_with('→')) {
        (false, _) => Some(time),
        (true, true) => Some("→".to_owned()),
        (true, false) => None,
    };
    div()
        .flex()
        .items_center()
        .size_full()
        .gap(px(5.))
        .px(px(5.))
        .overflow_hidden()
        .fs_xs()
        .line_height(px(18.))
        .text_color(rgb(if declined { p.text2 } else { p.text }))
        .hover(|el| el.bg(rgb(p.selected)))
        .when(selected, |el| el.border_1().border_color(rgb(p.text)))
        .when(declined && !selected, |el| {
            el.border_1().border_dashed().border_color(rgb(p.text3))
        })
        .when(event.pending, |el| el.italic())
        .when(event.is_cancelled(), |el| el.opacity(0.6).line_through())
        .child(div().flex_none().size(px(6.)).bg(rgb(color)))
        .children(time.map(|time| {
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(time)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(declined, |el| el.line_through())
                .child(one_line(event_title(env, event))),
        )
        .children(declined_word(env, event))
        .when(!narrow, |el| el.children(glyphs(env, event)))
}

/// The time label of a rail agenda row: "All day" or `HH:mm`.
pub fn rail_time_label(env: &ReaderEnv, event: &CalendarInstance) -> String {
    if event.all_day {
        env.t(StringKey::CvAllDayShort).to_owned()
    } else {
        hhmm(event.start_utc)
    }
}

/// An element id of a numbered element.
pub fn named_id(name: &'static str, index: usize) -> gpui::ElementId {
    gpui::ElementId::NamedInteger(SharedString::from(name), index as u64)
}
