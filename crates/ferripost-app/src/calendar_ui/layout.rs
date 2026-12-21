//! Pure layout algorithms of the calendar view:
//! day assignment, overlap columns in the time grid, bands (all-day/multi-day)
//! in week rows.
//!
//! All day-boundary and wall-minute computation happens in the caller's
//! timezone (`tz`), never UTC — a CET user sees blocks at local wall time,
//! and events near local midnight land on the correct local day.

use chrono::{NaiveDate, TimeZone};

use crate::calendar_ui::dates::{DAY_MIN, add_days};
use crate::calendar_ui::types::CalendarInstance;

/// Minimum display height of an event in the grid (minutes).
pub const MIN_BLOCK_MIN: i64 = 20;

/// Events of this length or longer run as a band (all-day row) instead of in
/// the time grid (24 h in ms).
const BANNER_MS: i64 = 24 * 3_600_000;

/// All-day or ≥ 24 h → band in the all-day row (`isBanner`).
pub fn is_banner(e: &CalendarInstance) -> bool {
    e.all_day || e.end_utc - e.start_utc >= BANNER_MS
}

/// Occupied calendar days `[start_day, end_day)` (end exclusive), in the
/// caller's timezone `tz`.
pub fn day_range<Tz: TimeZone>(e: &CalendarInstance, tz: &Tz) -> (NaiveDate, NaiveDate) {
    if e.all_day
        && let Some(start) = e.start_day
    {
        let end = match e.end_day {
            Some(end) if end > start => end,
            _ => add_days(start, 1),
        };
        return (start, end);
    }
    // End exclusive: an event until exactly 00:00 local no longer occupies
    // the following day. Day boundaries are derived in the caller's zone.
    let last_ms = e.start_utc.max(e.end_utc - 1);
    let start = local_day(e.start_utc, tz);
    let end = add_days(local_day(last_ms, tz), 1);
    (start, end)
}

/// The local calendar day of a millisecond timestamp in timezone `tz`.
fn local_day<Tz: TimeZone>(ms: i64, tz: &Tz) -> NaiveDate {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.with_timezone(tz).date_naive())
        .unwrap_or(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap_or_else(|| panic!("epoch")))
}

/// Sort order: bands first, then by start, then longer first, then key.
pub fn compare_events(a: &CalendarInstance, b: &CalendarInstance) -> std::cmp::Ordering {
    let ba = if is_banner(a) { 0 } else { 1 };
    let bb = if is_banner(b) { 0 } else { 1 };
    ba.cmp(&bb)
        .then(a.start_utc.cmp(&b.start_utc))
        .then(b.end_utc.cmp(&a.end_utc))
        .then(a.key.cmp(&b.key))
}

/// Groups events by calendar day (only days from `days`); within a day: bands
/// first, then by start (`eventsByDay`). Day assignment uses the caller's
/// timezone `tz`.
pub fn events_by_day<Tz: TimeZone>(
    events: &[CalendarInstance],
    days: &[NaiveDate],
    tz: &Tz,
) -> std::collections::HashMap<NaiveDate, Vec<CalendarInstance>> {
    let mut map: std::collections::HashMap<NaiveDate, Vec<CalendarInstance>> =
        days.iter().map(|&d| (d, Vec::new())).collect();
    for e in events {
        let (start_day, end_day) = day_range(e, tz);
        for (k, list) in map.iter_mut() {
            if *k >= start_day && *k < end_day {
                list.push(e.clone());
            }
        }
    }
    for list in map.values_mut() {
        list.sort_by(compare_events);
    }
    map
}

/// One event placed in the time grid of a day.
#[derive(Clone, Debug)]
pub struct Placed {
    pub item: CalendarInstance,
    /// Minutes since start of day (local wall time).
    pub top: i64,
    pub bottom: i64,
    /// Column within the overlap cluster and the cluster's column count.
    pub col: usize,
    pub cols: usize,
}

/// Time grid of a day: clips events to the day, assigns overlap columns
/// (cluster = connected overlap chain; each column gets width 1/cols of the
/// cluster). Port of `layoutDay`. All positioning is in the caller's
/// timezone `tz` — day boundaries are local midnights, block offsets are
/// local wall minutes.
pub fn layout_day_events<Tz: TimeZone>(
    events: &[CalendarInstance],
    day: NaiveDate,
    tz: &Tz,
) -> Vec<Placed> {
    let day_start = ms_of_local_midnight(day, tz);
    let day_end = ms_of_local_midnight(add_days(day, 1), tz);
    let mut items: Vec<(CalendarInstance, i64, i64)> = events
        .iter()
        .filter(|e| e.end_utc > day_start && e.start_utc < day_end)
        .map(|item| {
            let top = if item.start_utc <= day_start {
                0
            } else {
                wall_minutes_of(item.start_utc, tz)
            };
            let bottom = if item.end_utc >= day_end {
                DAY_MIN
            } else {
                wall_minutes_of(item.end_utc, tz)
            };
            let bottom = bottom.max((top + MIN_BLOCK_MIN).min(DAY_MIN));
            (item.clone(), top, bottom)
        })
        .collect();
    items.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then(b.2.cmp(&a.2))
            .then(a.0.key.cmp(&b.0.key))
    });

    let mut placed: Vec<Placed> = Vec::new();
    let mut cluster: Vec<Placed> = Vec::new();
    let mut col_ends: Vec<i64> = Vec::new();
    let mut cluster_end: i64 = -1;

    for (item, top, bottom) in items {
        if !cluster.is_empty() && top >= cluster_end {
            for p in cluster.iter_mut() {
                p.cols = col_ends.len();
            }
            placed.append(&mut cluster);
            col_ends.clear();
            cluster_end = -1;
        }
        let col = match col_ends.iter().position(|&end| end <= top) {
            Some(c) => {
                col_ends[c] = bottom;
                c
            }
            None => {
                col_ends.push(bottom);
                col_ends.len() - 1
            }
        };
        cluster.push(Placed {
            item,
            top,
            bottom,
            col,
            cols: 1,
        });
        cluster_end = cluster_end.max(bottom);
    }
    for p in cluster.iter_mut() {
        p.cols = col_ends.len();
    }
    placed.append(&mut cluster);
    placed
}

/// The UTC milliseconds of local midnight of `day` in timezone `tz`. Used for
/// clipping comparisons — day boundaries are local midnights, not UTC.
pub(crate) fn ms_of_local_midnight<Tz: TimeZone>(day: NaiveDate, tz: &Tz) -> i64 {
    // Some zones advance the clock at midnight. Resolve to the first
    // representable instant, including a skipped calendar day.
    let midnight = day.and_time(chrono::NaiveTime::MIN);
    (0..=1440)
        .find_map(|minutes| {
            let local = midnight.checked_add_signed(chrono::Duration::minutes(minutes))?;
            tz.from_local_datetime(&local)
                .earliest()
                .map(|dt| dt.timestamp_millis())
        })
        .unwrap_or(i64::MAX)
}

/// Minutes since local midnight (wall time) of a UTC ms timestamp, in
/// timezone `tz`. This is what positions a block in the day grid.
fn wall_minutes_of<Tz: TimeZone>(ms: i64, tz: &Tz) -> i64 {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| {
            use chrono::Timelike;
            let local = dt.with_timezone(tz);
            (local.hour() * 60 + local.minute()) as i64
        })
        .unwrap_or(0)
}

/// Below this width (px) per overlap column an event title is no longer
/// readable.
const MIN_COL_PX: f32 = 64.;
/// Fraction of the column width that an overlapping event keeps in the
/// cascade layout.
const CASCADE_MAX_PCT: f32 = 85.;

/// Horizontal position of a block in percent of the day column (`blockSpan`).
/// Normal case: equally wide columns. If each column would become narrower
/// than `MIN_COL_PX`, the blocks are cascaded with an offset instead.
pub fn block_span(col: usize, cols: usize, col_width_px: f32) -> BlockSpan {
    if cols <= 1 || col_width_px <= 0. || col_width_px / cols as f32 >= MIN_COL_PX {
        return BlockSpan {
            left: (col as f32 / cols as f32) * 100.,
            width: 100. / cols as f32,
            cascade: false,
        };
    }
    let width = (100. / cols as f32).max((MIN_COL_PX / col_width_px * 100.).min(CASCADE_MAX_PCT));
    let step = (100. - width) / (cols - 1) as f32;
    BlockSpan {
        left: col as f32 * step,
        width,
        cascade: true,
    }
}

/// The horizontal span of a placed block.
#[derive(Clone, Copy, Debug)]
pub struct BlockSpan {
    pub left: f32,
    pub width: f32,
    pub cascade: bool,
}

/// One band across day columns (all-day row / week row).
#[derive(Clone, Debug)]
pub struct Span {
    pub item: CalendarInstance,
    /// First column (0-based) and end (exclusive) within the row.
    pub start_col: usize,
    pub end_col: usize,
    pub lane: usize,
    /// Starts/ends outside the visible range.
    pub clipped_start: bool,
    pub clipped_end: bool,
}

/// Bands across `days`: column position and lane. A lane is only shared by
/// non-overlapping spans (`layoutSpans`). Day assignment uses `tz`.
pub fn layout_spans<Tz: TimeZone>(
    events: &[CalendarInstance],
    days: &[NaiveDate],
    tz: &Tz,
) -> (Vec<Span>, usize) {
    if days.is_empty() {
        return (Vec::new(), 0);
    }
    let first = days[0];
    let after_last = add_days(days[days.len() - 1], 1);
    let mut rows: Vec<Span> = Vec::new();
    for item in events {
        let (start_day, end_day) = day_range(item, tz);
        let Some(start_col) = days.iter().position(|d| *d >= start_day) else {
            continue;
        };
        let end_col = days
            .iter()
            .position(|d| *d >= end_day)
            .unwrap_or(days.len());
        if end_col <= start_col {
            continue;
        }
        rows.push(Span {
            item: item.clone(),
            start_col,
            end_col,
            lane: 0,
            clipped_start: start_day < first,
            clipped_end: end_day > after_last,
        });
    }
    rows.sort_by(|a, b| {
        a.start_col
            .cmp(&b.start_col)
            .then((b.end_col - b.start_col).cmp(&(a.end_col - a.start_col)))
            .then(a.item.key.cmp(&b.item.key))
    });
    let mut lane_ends: Vec<usize> = Vec::new();
    for s in rows.iter_mut() {
        let lane = match lane_ends.iter().position(|&end| end <= s.start_col) {
            Some(l) => {
                lane_ends[l] = s.end_col;
                l
            }
            None => {
                lane_ends.push(s.end_col);
                lane_ends.len() - 1
            }
        };
        s.lane = lane;
    }
    (rows, lane_ends.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    /// UTC — the reference zone for the pre-existing overlap/math tests.
    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).expect("UTC offset")
    }

    /// CET (winter, +01:00).
    fn cet() -> FixedOffset {
        FixedOffset::east_opt(3600).expect("CET offset")
    }

    /// CEST (summer, +02:00).
    fn cest() -> FixedOffset {
        FixedOffset::east_opt(7200).expect("CEST offset")
    }

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("valid date")
    }

    /// Milliseconds of a UTC wall-clock time (the stored event times).
    fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, d)
            .and_then(|d| d.and_hms_opt(h, mi, 0))
            .map(|dt| dt.and_utc().timestamp_millis())
            .expect("valid datetime")
    }

    fn event(key: &str, start: i64, end: i64) -> CalendarInstance {
        CalendarInstance {
            key: key.to_owned(),
            object_id: 1,
            calendar_id: 1,
            start_utc: start,
            end_utc: end,
            summary: key.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn non_overlapping_events_get_full_width() {
        let d0 = day(2026, 7, 6);
        let events = vec![
            event("a", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0)),
            event("b", ms(2026, 7, 6, 11, 0), ms(2026, 7, 6, 12, 0)),
        ];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed.len(), 2);
        for p in &placed {
            assert_eq!(p.cols, 1, "single column for non-overlapping");
            assert_eq!(p.col, 0);
        }
        assert_eq!(placed[0].top, 9 * 60);
        assert_eq!(placed[0].bottom, 10 * 60);
        assert_eq!(placed[1].top, 11 * 60);
    }

    #[test]
    fn two_way_overlap_splits_into_two_columns() {
        let d0 = day(2026, 7, 6);
        let events = vec![
            event("a", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 11, 0)),
            event("b", ms(2026, 7, 6, 10, 0), ms(2026, 7, 6, 12, 0)),
        ];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed.len(), 2);
        assert!(placed.iter().all(|p| p.cols == 2));
        assert_eq!(placed[0].col, 0);
        assert_eq!(placed[1].col, 1);
    }

    #[test]
    fn three_way_cascade_assigns_three_columns() {
        let d0 = day(2026, 7, 6);
        let events = vec![
            event("a", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 12, 0)),
            event("b", ms(2026, 7, 6, 10, 0), ms(2026, 7, 6, 13, 0)),
            event("c", ms(2026, 7, 6, 11, 0), ms(2026, 7, 6, 14, 0)),
        ];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed.len(), 3);
        assert!(placed.iter().all(|p| p.cols == 3));
        assert_eq!(placed[0].col, 0);
        assert_eq!(placed[1].col, 1);
        assert_eq!(placed[2].col, 2);
    }

    #[test]
    fn disjoint_clusters_flush_independently() {
        let d0 = day(2026, 7, 6);
        let events = vec![
            event("a", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0)),
            event("b", ms(2026, 7, 6, 9, 30), ms(2026, 7, 6, 10, 30)),
            event("c", ms(2026, 7, 6, 14, 0), ms(2026, 7, 6, 15, 0)),
        ];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed.len(), 3);
        // a+b form a 2-column cluster; c stands alone
        let (ab, c): (Vec<_>, Vec<_>) = placed.iter().partition(|p| p.item.key != "c");
        assert!(ab.iter().all(|p| p.cols == 2));
        assert_eq!(c[0].cols, 1);
    }

    #[test]
    fn all_day_events_are_banners_not_grid_blocks() {
        let mut e = event("allday", ms(2026, 7, 6, 0, 0), ms(2026, 7, 7, 0, 0));
        e.all_day = true;
        e.start_day = Some(day(2026, 7, 6));
        e.end_day = Some(day(2026, 7, 7));
        assert!(is_banner(&e));
        let timed = event("timed", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0));
        assert!(!is_banner(&timed));
        // ≥ 24 h timed events are banners too
        let long = event("long", ms(2026, 7, 6, 9, 0), ms(2026, 7, 7, 9, 0));
        assert!(is_banner(&long));
    }

    #[test]
    fn minimum_block_height_is_enforced() {
        let d0 = day(2026, 7, 6);
        let events = vec![event("short", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 9, 5))];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed[0].bottom - placed[0].top, MIN_BLOCK_MIN);
    }

    #[test]
    fn events_clipped_to_day_boundaries() {
        let d0 = day(2026, 7, 6);
        // Starts the previous day, ends this day
        let events = vec![event(
            "overnight",
            ms(2026, 7, 5, 22, 0),
            ms(2026, 7, 6, 2, 0),
        )];
        let placed = layout_day_events(&events, d0, &utc());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 0);
        assert_eq!(placed[0].bottom, 2 * 60);
    }

    #[test]
    fn block_span_equal_columns_when_wide_enough() {
        let span = block_span(1, 2, 200.);
        assert!(!span.cascade);
        assert_eq!(span.left, 50.);
        assert_eq!(span.width, 50.);
    }

    #[test]
    fn block_span_cascades_when_narrow() {
        let span = block_span(1, 3, 90.);
        assert!(span.cascade);
        assert!(span.width > 100. / 3.);
        assert!(span.left > 0.);
    }

    #[test]
    fn layout_spans_assigns_lanes() {
        let days = vec![day(2026, 7, 6), day(2026, 7, 7), day(2026, 7, 8)];
        let mut a = event("a", ms(2026, 7, 6, 0, 0), ms(2026, 7, 8, 0, 0));
        a.all_day = true;
        a.start_day = Some(day(2026, 7, 6));
        a.end_day = Some(day(2026, 7, 8));
        let mut b = event("b", ms(2026, 7, 6, 0, 0), ms(2026, 7, 7, 0, 0));
        b.all_day = true;
        b.start_day = Some(day(2026, 7, 6));
        b.end_day = Some(day(2026, 7, 7));
        let (spans, lanes) = layout_spans(&[a, b], &days, &utc());
        assert_eq!(spans.len(), 2);
        assert_eq!(lanes, 2, "overlapping bands need two lanes");
    }

    #[test]
    fn events_by_day_groups_and_sorts() {
        let days = vec![day(2026, 7, 6), day(2026, 7, 7)];
        let events = vec![
            event("b", ms(2026, 7, 6, 11, 0), ms(2026, 7, 6, 12, 0)),
            event("a", ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0)),
        ];
        let map = events_by_day(&events, &days, &utc());
        let list = map.get(&day(2026, 7, 6)).expect("day present");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].key, "a", "sorted by start");
        assert_eq!(list[1].key, "b");
        assert!(map.get(&day(2026, 7, 7)).expect("day present").is_empty());
    }

    // ── Timezone positioning (P1-11) ──────────────────────────────

    #[test]
    fn cet_event_positions_at_local_wall_minutes() {
        // 09:00 UTC = 10:00 CET (+01:00). The block must sit at 10:00 local,
        // not 09:00 UTC.
        let d0 = day(2026, 1, 15); // January: CET
        let events = vec![event("cet", ms(2026, 1, 15, 9, 0), ms(2026, 1, 15, 10, 0))];
        let placed = layout_day_events(&events, d0, &cet());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 10 * 60, "09:00 UTC = 10:00 CET");
        assert_eq!(placed[0].bottom, 11 * 60);
    }

    #[test]
    fn cest_event_positions_at_local_wall_minutes() {
        // 09:00 UTC = 11:00 CEST (+02:00). The block must sit at 11:00 local.
        let d0 = day(2026, 7, 15); // July: CEST
        let events = vec![event("cest", ms(2026, 7, 15, 9, 0), ms(2026, 7, 15, 10, 0))];
        let placed = layout_day_events(&events, d0, &cest());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 11 * 60, "09:00 UTC = 11:00 CEST");
        assert_eq!(placed[0].bottom, 12 * 60);
    }

    #[test]
    fn late_utc_event_lands_on_next_local_day() {
        // 23:30 UTC = 00:30 next day in CET (+01:00). The event belongs to
        // the NEXT local day, not the previous one.
        let utc_day = day(2026, 1, 15);
        let next_local_day = day(2026, 1, 16);
        let events = vec![event(
            "late",
            ms(2026, 1, 15, 23, 30),
            ms(2026, 1, 16, 0, 30),
        )];
        // On the UTC day itself, the event must NOT appear (it starts at
        // 00:30 local on the 16th).
        let placed_utc_day = layout_day_events(&events, utc_day, &cet());
        assert!(
            placed_utc_day.is_empty(),
            "23:30 UTC event must not appear on the previous local day in CET"
        );
        // On the next local day it appears at 00:30 local.
        let placed_next = layout_day_events(&events, next_local_day, &cet());
        assert_eq!(placed_next.len(), 1);
        assert_eq!(placed_next[0].top, 30, "00:30 local = 30 minutes");
        assert_eq!(placed_next[0].bottom, 90, "01:30 local = 90 minutes");
    }

    #[test]
    fn dst_spring_forward_positions_accurately() {
        // DST spring-forward: 2026-03-29 in Europe/Berlin, clocks jump from
        // 02:00 CET to 03:00 CEST. An event at 01:30 UTC is 02:30 CET (before
        // the jump); an event at 02:30 UTC is 04:30 CEST (after the jump,
        // since 03:30 CEST = 01:30 UTC... wait, let me compute carefully).
        //
        // On 2026-03-29: CET (+01:00) until 01:00 UTC, then CEST (+02:00).
        // - 00:30 UTC = 01:30 CET (before jump)
        // - 01:30 UTC = 03:30 CEST (after jump; 02:30 CET doesn't exist)
        // Using FixedOffset we simulate both sides of the transition.
        let d0 = day(2026, 3, 29);
        // Before the jump: CET (+01:00)
        let before = vec![event(
            "before",
            ms(2026, 3, 29, 0, 30),
            ms(2026, 3, 29, 1, 0),
        )];
        let placed = layout_day_events(&before, d0, &cet());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 90, "00:30 UTC = 01:30 CET = 90 min");
        // After the jump: CEST (+02:00)
        let after = vec![event("after", ms(2026, 3, 29, 2, 0), ms(2026, 3, 29, 3, 0))];
        let placed = layout_day_events(&after, d0, &cest());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 4 * 60, "02:00 UTC = 04:00 CEST = 240 min");
    }

    #[test]
    fn dst_fall_back_positions_accurately() {
        // DST fall-back: 2026-10-25 in Europe/Berlin, clocks jump from
        // 03:00 CEST back to 02:00 CET. Using FixedOffset for both sides:
        // - 00:30 UTC = 02:30 CEST (before jump, +02:00)
        // - 01:30 UTC = 02:30 CET (after jump, +01:00) — same wall clock,
        //   different offset.
        let d0 = day(2026, 10, 25);
        // Before the jump: CEST (+02:00)
        let before = vec![event(
            "before",
            ms(2026, 10, 25, 0, 30),
            ms(2026, 10, 25, 1, 0),
        )];
        let placed = layout_day_events(&before, d0, &cest());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 2 * 60 + 30, "00:30 UTC = 02:30 CEST");
        // After the jump: CET (+01:00)
        let after = vec![event(
            "after",
            ms(2026, 10, 25, 2, 0),
            ms(2026, 10, 25, 3, 0),
        )];
        let placed = layout_day_events(&after, d0, &cet());
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].top, 3 * 60, "02:00 UTC = 03:00 CET");
    }

    #[test]
    fn day_range_uses_local_day_boundaries() {
        // An event from 23:00 UTC to 01:00 UTC next day spans two UTC days
        // but in CET (+01:00) it runs 00:00–02:00 on the NEXT local day —
        // a single local day.
        let e = event("span", ms(2026, 1, 15, 23, 0), ms(2026, 1, 16, 1, 0));
        let (start, end) = day_range(&e, &cet());
        assert_eq!(start, day(2026, 1, 16), "starts on the 16th local");
        assert_eq!(end, day(2026, 1, 17), "ends exclusive on the 17th local");
        // In UTC it would span the 15th and 16th.
        let (start_utc, end_utc) = day_range(&e, &utc());
        assert_eq!(start_utc, day(2026, 1, 15));
        assert_eq!(end_utc, day(2026, 1, 17));
    }
}
