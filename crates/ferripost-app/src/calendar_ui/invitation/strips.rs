//! The user's hours or days around an invitation. The line under a strip says
//! in words what it shows, so nothing is told by color or hatching alone.

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::{DayStripData, EventTime, WeekStripData, WeekStripDay};
use gpui::prelude::*;
use gpui::{Div, FontWeight, div, pattern_slash, px, relative, rgb};

use super::parts::{accent_text, look, small_icon};
use super::text::{cell_name, cell_text, day_heading, hours, week_summary};
use crate::calendar_ui::format::hhmm;
use crate::icons::IconKind;
use crate::one_line::one_line;
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;

const HOUR_MS: i64 = 3_600_000;
const HOUR_LABEL: f32 = 40.;

fn section(env: &ReaderEnv, selector: &'static str, heading: String) -> Div {
    let p = env.palette();
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .mx(px(16.))
        .mb(px(12.))
        .pt(px(8.))
        .border_t_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .mb(px(4.))
                .fs_xs()
                .text_color(rgb(p.text2))
                .child(heading),
        )
}

fn summary(env: &ReaderEnv, busy: bool, text: String) -> Div {
    let p = env.palette();
    let (kind, color) = if busy {
        (IconKind::Alert, p.danger)
    } else {
        (IconKind::Check, p.success)
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .mt(px(6.))
        .fs_sm()
        .text_color(rgb(color))
        .child(small_icon(kind, color))
        .child(div().flex_1().min_w_0().child(text))
}

/// The stripes of a clash.
fn hatch(env: &ReaderEnv) -> gpui::Background {
    pattern_slash(rgb(env.palette().danger_subtle).into(), 4., 4.)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BlockKind {
    Own,
    Clash,
    /// The time the event has now, beside a proposed one.
    Was,
    This,
}

/// What a day strip is about: the event as it stands, or a proposed time.
pub struct StripEvent<'a> {
    pub start_utc: i64,
    pub end_utc: i64,
    pub title: Option<&'a str>,
    /// For a proposal, the time as it stands.
    pub was: Option<EventTime>,
    /// The strip belongs to a proposal.
    pub proposed: bool,
}

pub fn day_strip(env: &ReaderEnv, day: &DayStripData, event: &StripEvent<'_>) -> Div {
    let p = env.palette();
    let look = look(env);
    let span = (day.end_utc - day.start_utc).max(1) as f32;
    let share = |ms: i64| (ms - day.start_utc) as f32 / span;
    let block = |label: &str, start: i64, end: i64, kind: BlockKind| {
        let from = start.max(day.start_utc);
        let to = end.max(start + HOUR_MS / 4).min(day.end_utc);
        div()
            .absolute()
            .top(px(4.))
            .bottom(px(4.))
            .left(relative(share(from)))
            .w(relative((to - from).max(0) as f32 / span))
            .flex()
            .items_center()
            .px(px(5.))
            .overflow_hidden()
            .rounded(look.small())
            .fs_xs()
            .map(|el| match kind {
                BlockKind::Own => el.bg(rgb(p.border)).text_color(rgb(p.text2)),
                BlockKind::Clash => el
                    .border_1()
                    .border_color(rgb(p.danger))
                    .bg(hatch(env))
                    .text_color(rgb(p.danger)),
                BlockKind::Was => el
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(p.text2))
                    .text_color(rgb(p.text2)),
                BlockKind::This => el
                    .border_2()
                    .border_color(rgb(p.accent))
                    .bg(rgb(p.selected))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(accent_text(env))),
            })
            .child(one_line(label.to_owned()))
    };
    let ticks: Vec<i64> = (day.start_utc..=day.end_utc)
        .step_by(HOUR_MS as usize)
        .collect();
    let this = event.title.unwrap_or(env.t(if event.proposed {
        StringKey::OtTimeProposed
    } else {
        StringKey::IcDayThis
    }));
    let track = div()
        .relative()
        .h(px(30.))
        .overflow_hidden()
        .rounded(look.small())
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
        .children(ticks.iter().map(|tick| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(share(*tick)))
                .w(px(1.))
                .bg(rgb(p.border))
        }))
        .children(day.events.iter().map(|own| {
            let kind = if own.clash {
                BlockKind::Clash
            } else {
                BlockKind::Own
            };
            block(&own.summary, own.start_utc, own.end_utc, kind)
        }))
        .children(
            event
                .was
                .filter(|was| was.end_utc > day.start_utc && was.start_utc < day.end_utc)
                .map(|was| {
                    let label = hhmm(was.start_utc);
                    block(&label, was.start_utc, was.end_utc, BlockKind::Was)
                }),
        )
        .child(block(this, event.start_utc, event.end_utc, BlockKind::This));
    let last = ticks.len().saturating_sub(1);
    let labels = div()
        .relative()
        .h(px(16.))
        .fs_xs()
        .line_tight()
        .text_color(rgb(p.text3))
        .children(ticks.iter().enumerate().map(|(i, tick)| {
            let label = div().absolute().w(px(HOUR_LABEL)).child(hhmm(*tick));
            match i {
                0 => label.left_0(),
                i if i == last => label.right_0().text_right(),
                _ => label
                    .left(relative(share(*tick)))
                    .ml(px(-HOUR_LABEL / 2.))
                    .text_center(),
            }
        }));
    let clashes: Vec<Div> = day
        .events
        .iter()
        .filter(|own| own.clash)
        .map(|own| {
            let title = if own.summary.is_empty() {
                "—"
            } else {
                &own.summary
            };
            let time = hours(own.start_utc, own.end_utc);
            let text = env.fmt(
                StringKey::IcDayClashes,
                &[("event", title), ("time", &time)],
            );
            summary(env, true, text)
        })
        .collect();
    let free = clashes.is_empty().then(|| {
        let key = if event.proposed {
            StringKey::OtPropFree
        } else {
            StringKey::IcDayFree
        };
        summary(env, false, env.t(key).to_owned())
    });
    let heading = chrono::DateTime::from_timestamp_millis(event.start_utc)
        .map(|at| day_heading(env, at.with_timezone(&chrono::Local).date_naive()))
        .unwrap_or_default();
    section(env, "inv-day", heading)
        .child(track)
        .child(labels)
        .when(event.was.is_some(), |el| el.child(legend(env)))
        .children(clashes)
        .children(free)
}

fn legend(env: &ReaderEnv) -> Div {
    let p = env.palette();
    let entry = |key: Div, label: StringKey| {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(key.w(px(14.)).h(px(9.)))
            .child(env.t(label))
    };
    let was = div().border_1().border_dashed().border_color(rgb(p.text2));
    let this = div()
        .border_2()
        .border_color(rgb(p.accent))
        .bg(rgb(p.selected));
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(14.))
        .gap_y(px(4.))
        .mt(px(2.))
        .fs_xs()
        .text_color(rgb(p.text2))
        .child(entry(was, StringKey::OtTimeNow))
        .child(entry(this, StringKey::OtTimeProposed))
}

/// One day is a sentence; several are a row of days per week with the days of
/// the event marked.
pub fn week_strip(env: &ReaderEnv, week: &WeekStripData) -> Option<Div> {
    let p = env.palette();
    let cell = |day: &WeekStripDay| {
        let clash = day.in_event && day.count > 0;
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .px(px(6.))
            .py(px(4.))
            .border_1()
            .border_color(rgb(match (day.in_event, clash) {
                (_, true) => p.danger,
                (true, false) => p.accent,
                (false, false) => p.border,
            }))
            .when(clash, |el| el.bg(hatch(env)))
            .when(day.in_event && !clash, |el| el.bg(rgb(p.selected)))
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(if day.in_event { p.text } else { p.text2 }))
                    .child(one_line(cell_name(env, day.day))),
            )
            .child(
                div()
                    .fs_sm()
                    .text_color(rgb(if day.in_event { p.text } else { p.text2 }))
                    .child(one_line(cell_text(env, day))),
            )
    };
    let heading = match week.days.as_slice() {
        [] => return None,
        [day] => day_heading(env, day.day),
        days if days.len() > 7 => env.t(StringKey::IcWeekHeadingTwo).to_owned(),
        _ => env.t(StringKey::IcWeekHeading).to_owned(),
    };
    let rows = (week.days.len() > 1).then(|| {
        div().flex().flex_col().gap(px(4.)).children(
            week.days
                .chunks(7)
                .map(|days| div().flex().gap(px(4.)).children(days.iter().map(cell))),
        )
    });
    let (busy, text) = week_summary(env, week);
    Some(
        section(env, "inv-week", heading)
            .children(rows)
            .child(summary(env, busy > 0, text)),
    )
}
