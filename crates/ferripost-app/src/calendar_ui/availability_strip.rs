//! AvailabilityStrip and free-slot finder.

use crate::type_scale::TypeScale as _;
use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone, Weekday};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, div, px, rgb};

use crate::calendar_ui::event_editor::EventEditor;
use crate::reader::ReaderEnv;

/// Working hours displayed on the horizontal bar (08:00–20:00).
pub const STRIP_START_HOUR: i64 = 8;
pub const STRIP_END_HOUR: i64 = 20;
const WORK_START_MIN: i64 = 8 * 60;
const WORK_END_MIN: i64 = 18 * 60;
const SNAP_MINUTES: i64 = 15;
const SEARCH_WORKDAYS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyInterval {
    pub start_utc: i64,
    pub end_utc: i64,
    pub tentative: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilityStatus {
    Ok,
    Loading,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonAvailability {
    pub email: String,
    pub label: String,
    pub is_self: bool,
    pub status: AvailabilityStatus,
    pub busy: Vec<BusyInterval>,
}

/// Merges overlapping or abutting intervals (preserving `tentative = false` when
/// a definite busy block overlaps a tentative one).
pub fn merge_intervals(mut intervals: Vec<BusyInterval>) -> Vec<BusyInterval> {
    intervals.retain(|i| i.end_utc > i.start_utc);
    intervals.sort_by_key(|i| (i.start_utc, i.end_utc));
    let mut merged: Vec<BusyInterval> = Vec::new();
    for cur in intervals {
        if let Some(last) = merged.last_mut()
            && cur.start_utc <= last.end_utc
            && cur.tentative == last.tentative
        {
            last.end_utc = last.end_utc.max(cur.end_utc);
            continue;
        }
        merged.push(cur);
    }
    merged
}

/// Returns up to `count` weekday dates starting from `from_date` (inclusive).
pub fn working_day_starts(from_date: NaiveDate, count: usize) -> Vec<NaiveDate> {
    let mut out = Vec::with_capacity(count);
    let mut day = from_date;
    while out.len() < count {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            out.push(day);
        }
        day += chrono::Duration::days(1);
    }
    out
}

/// Finds the next common free slot across all `people` (with `status == Ok`)
/// within the next 10 workdays (08:00–18:00 local time), snapped to 15 minutes.
pub fn find_common_free_slot(
    people: &[PersonAvailability],
    from_date: NaiveDate,
    min_start_utc: i64,
    duration_ms: i64,
) -> Option<(NaiveDate, String)> {
    let dur = duration_ms.max(15 * 60 * 1000);
    let mut all_busy: Vec<(i64, i64)> = people
        .iter()
        .filter(|p| p.status == AvailabilityStatus::Ok)
        .flat_map(|p| p.busy.iter().map(|b| (b.start_utc, b.end_utc)))
        .collect();
    all_busy.sort_by_key(|&(s, e)| (s, e));

    let snap_ms = SNAP_MINUTES * 60 * 1000;
    for day in working_day_starts(from_date, SEARCH_WORKDAYS) {
        let day_start = local_ms(day, WORK_START_MIN)?;
        let day_end = local_ms(day, WORK_END_MIN)?;
        let mut cursor = day_start.max(min_start_utc);
        // Round up to next 15-minute boundary.
        let rem = (cursor - day_start).rem_euclid(snap_ms);
        if rem != 0 {
            cursor += snap_ms - rem;
        }
        while cursor + dur <= day_end {
            let slot_end = cursor + dur;
            if let Some(&(_, busy_end)) = all_busy
                .iter()
                .find(|&&(bs, be)| bs < slot_end && be > cursor)
            {
                cursor = busy_end;
                let rem = (cursor - day_start).rem_euclid(snap_ms);
                if rem != 0 {
                    cursor += snap_ms - rem;
                }
            } else {
                let dt = Local.timestamp_millis_opt(cursor).single()?;
                return Some((dt.date_naive(), dt.format("%H:%M").to_string()));
            }
        }
    }
    None
}

fn local_ms(date: NaiveDate, minutes: i64) -> Option<i64> {
    let h = (minutes / 60) as u32;
    let m = (minutes % 60) as u32;
    let naive = date.and_time(NaiveTime::from_hms_opt(h, m, 0)?);
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.timestamp_millis())
}

/// Segment position on the 08:00–20:00 strip in normalized `[0.0, 1.0]` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct StripSegment {
    pub left: f32,
    pub width: f32,
    pub tentative: bool,
}

pub fn strip_segments(day: NaiveDate, busy: &[BusyInterval]) -> Vec<StripSegment> {
    let Some(start) = local_ms(day, STRIP_START_HOUR * 60) else {
        return Vec::new();
    };
    let Some(end) = local_ms(day, STRIP_END_HOUR * 60) else {
        return Vec::new();
    };
    let span = (end - start).max(1) as f32;
    merge_intervals(busy.to_vec())
        .into_iter()
        .filter_map(|b| {
            let lo = b.start_utc.max(start);
            let hi = b.end_utc.min(end);
            (hi > lo).then_some(StripSegment {
                left: (lo - start) as f32 / span,
                width: ((hi - lo) as f32 / span).max(0.01),
                tentative: b.tentative,
            })
        })
        .collect()
}

pub fn event_marker_and_conflict(
    day: NaiveDate,
    event_start_utc: i64,
    event_end_utc: i64,
    people: &[PersonAvailability],
) -> (Option<(f32, f32)>, bool) {
    let conflict = people
        .iter()
        .filter(|p| p.status == AvailabilityStatus::Ok)
        .any(|p| {
            p.busy
                .iter()
                .any(|b| b.start_utc < event_end_utc && b.end_utc > event_start_utc)
        });
    let (Some(start), Some(end)) = (
        local_ms(day, STRIP_START_HOUR * 60),
        local_ms(day, STRIP_END_HOUR * 60),
    ) else {
        return (None, conflict);
    };
    let span = (end - start).max(1) as f32;
    let lo = event_start_utc.max(start);
    let hi = event_end_utc.min(end);
    let marker = (hi > lo).then_some(((lo - start) as f32 / span, (hi - lo) as f32 / span));
    (marker, conflict)
}

/// Renders the `AvailabilityStrip` for timed events with guests.
pub fn render_availability_strip(
    editor: &EventEditor,
    env: &ReaderEnv,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let form = editor.form();
    if form.all_day {
        return None;
    }
    let people = editor.availability();
    if people.is_empty() {
        return None;
    }
    let p = env.palette();
    let day = form.start_date;
    let (ev_start, ev_end) = form_utc_range(form)?;
    let (marker, conflict) = event_marker_and_conflict(day, ev_start, ev_end, people);
    let bar_w = 220.0_f32;
    let any_loading = people
        .iter()
        .any(|r| r.status == AvailabilityStatus::Loading);
    let can_jump = !editor.is_read_only() && !any_loading;

    let mut rows: Vec<Div> = Vec::new();
    for person in people {
        let segs = strip_segments(day, &person.busy);
        let note = match person.status {
            AvailabilityStatus::Loading => Some(env.t(StringKey::CvFbLoading)),
            AvailabilityStatus::Unavailable => Some(env.t(StringKey::CvFbUnavailable)),
            AvailabilityStatus::Ok => None,
        };
        let mut track = div()
            .relative()
            .w(px(bar_w))
            .h(px(12.))
            .rounded_sm()
            .bg(rgb(p.content))
            .border_1()
            .border_color(rgb(p.border));
        for seg in segs {
            track = track.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(seg.left * bar_w))
                    .w(px((seg.width * bar_w).max(2.)))
                    .bg(rgb(if seg.tentative {
                        p.warning_subtle
                    } else {
                        p.text3
                    })),
            );
        }
        if let Some((ml, mw)) = marker {
            track = track.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(ml * bar_w))
                    .w(px((mw * bar_w).max(2.)))
                    .border_1()
                    .border_color(rgb(if conflict { p.danger } else { p.accent })),
            );
        }

        let name = if person.is_self {
            env.t(StringKey::CvYou).to_owned()
        } else {
            person.label.clone()
        };

        rows.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(88.))
                        .fs_xs()
                        .text_color(rgb(p.text2))
                        .overflow_x_hidden()
                        .child(name),
                )
                .child(match note {
                    Some(msg) => div().fs_xs().text_color(rgb(p.text3)).child(msg),
                    None => track,
                }),
        );
    }

    Some(
        div()
            .debug_selector(|| "availability-strip".into())
            .mt_3()
            .px_2p5()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::CvFbHead)),
                    )
                    .when(can_jump, |el| {
                        el.child(
                            div()
                                .id("fb-next-slot")
                                .debug_selector(|| "fb-next-slot".into())
                                .cursor_pointer()
                                .fs_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|ed, _, _, cx| {
                                    ed.jump_to_next_free_slot(cx);
                                }))
                                .child(env.t(StringKey::CvFbNext)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(88.)))
                    .child(
                        div()
                            .w(px(bar_w))
                            .flex()
                            .justify_between()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child("08")
                            .child("12")
                            .child("16")
                            .child("20"),
                    ),
            )
            .children(rows)
            .when(editor.no_free_slot_found(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "fb-no-slot".into())
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::CvFbNone)),
                )
            }),
    )
}

pub fn form_utc_range(form: &crate::calendar_ui::types::EventForm) -> Option<(i64, i64)> {
    let parse = |date: NaiveDate, hm: &str| -> Option<i64> {
        let (h, m) = hm.split_once(':')?;
        let mins = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
        local_ms(date, mins)
    };
    let s = parse(form.start_date, &form.start_time)?;
    let e = parse(form.end_date, &form.end_time)?;
    (e > s).then_some((s, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_common_free_slot_skipping_busy_overlap() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 21).expect("monday");
        let s9 = local_ms(day, 9 * 60).expect("9:00");
        let s10 = local_ms(day, 10 * 60).expect("10:00");
        let s1030 = local_ms(day, 10 * 60 + 30).expect("10:30");
        let people = vec![
            PersonAvailability {
                email: "me@example.invalid".into(),
                label: "Me".into(),
                is_self: true,
                status: AvailabilityStatus::Ok,
                busy: vec![BusyInterval {
                    start_utc: s9,
                    end_utc: s10,
                    tentative: false,
                }],
            },
            PersonAvailability {
                email: "alice@example.invalid".into(),
                label: "Alice".into(),
                is_self: false,
                status: AvailabilityStatus::Ok,
                busy: vec![BusyInterval {
                    start_utc: s10,
                    end_utc: s1030,
                    tentative: false,
                }],
            },
        ];
        let found = find_common_free_slot(&people, day, s9, 30 * 60 * 1000);
        assert_eq!(found, Some((day, "10:30".to_owned())));
    }
}
