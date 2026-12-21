//! Pure local-date helpers of the calendar view.
//! Everything uses `NaiveDate` calendar arithmetic, never 24-h milliseconds —
//! so days stay correct across DST changes (23/25 h). The week starts Monday.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

/// Minutes in a day.
pub const DAY_MIN: i64 = 1440;

/// Local midnight of `d` + n calendar days (DST-safe by construction).
pub fn add_days(d: NaiveDate, n: i64) -> NaiveDate {
    d + Duration::days(n)
}

/// Calendar day difference b − a.
pub fn diff_days(a: NaiveDate, b: NaiveDate) -> i64 {
    (b - a).num_days()
}

/// Start of week (Monday) of `d`.
pub fn start_of_week(d: NaiveDate) -> NaiveDate {
    let delta = d.weekday().num_days_from_monday() as i64;
    add_days(d, -delta)
}

/// Shift the month; the day is clamped to the month length (Jan 31 → Feb 28).
pub fn add_months(d: NaiveDate, n: i64) -> NaiveDate {
    let total = d.year() as i64 * 12 + d.month() as i64 - 1 + n;
    let year = total.div_euclid(12) as i32;
    let month = (total.rem_euclid(12) + 1) as u32;
    let last = last_day_of_month(year, month);
    NaiveDate::from_ymd_opt(year, month, d.day().min(last)).unwrap_or(d)
}

/// The last day of a month.
pub fn last_day_of_month(year: i32, month: u32) -> u32 {
    let (y, m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1)
        .map(|first| (first - Duration::days(1)).day())
        .unwrap_or(28)
}

/// Days [start, start + n).
pub fn days_from(start: NaiveDate, n: usize) -> Vec<NaiveDate> {
    (0..n as i64).map(|i| add_days(start, i)).collect()
}

/// Month grid: full weeks (Mon–Sun) covering the month (4–6 rows).
pub fn month_grid(anchor: NaiveDate) -> Vec<Vec<NaiveDate>> {
    let first = NaiveDate::from_ymd_opt(anchor.year(), anchor.month(), 1).unwrap_or(anchor);
    let last = NaiveDate::from_ymd_opt(
        anchor.year(),
        anchor.month(),
        last_day_of_month(anchor.year(), anchor.month()),
    )
    .unwrap_or(first);
    let start = start_of_week(first);
    let weeks = ((diff_days(start, last) + 1) as f64 / 7.0).ceil() as usize;
    (0..weeks)
        .map(|w| days_from(add_days(start, w as i64 * 7), 7))
        .collect()
}

/// One period forward/back (dir = ±1) for a view mode.
pub fn shift_anchor(
    mode: crate::calendar_ui::state::CalendarViewMode,
    anchor: NaiveDate,
    dir: i64,
) -> NaiveDate {
    use crate::calendar_ui::state::CalendarViewMode;
    match mode {
        CalendarViewMode::Day => add_days(anchor, dir),
        CalendarViewMode::Week => add_days(anchor, 7 * dir),
        CalendarViewMode::Month => add_months(anchor, dir),
    }
}

/// Days of the week/day view.
pub fn view_days(
    mode: crate::calendar_ui::state::CalendarViewMode,
    anchor: NaiveDate,
) -> Vec<NaiveDate> {
    use crate::calendar_ui::state::CalendarViewMode;
    match mode {
        CalendarViewMode::Day => vec![anchor],
        CalendarViewMode::Week => days_from(start_of_week(anchor), 7),
        CalendarViewMode::Month => month_grid(anchor).into_iter().flatten().collect(),
    }
}

/// Visible range [start, end) of the view around the anchor day.
pub fn visible_range(
    mode: crate::calendar_ui::state::CalendarViewMode,
    anchor: NaiveDate,
) -> (NaiveDate, NaiveDate) {
    use crate::calendar_ui::state::CalendarViewMode;
    match mode {
        CalendarViewMode::Day => (anchor, add_days(anchor, 1)),
        CalendarViewMode::Week => {
            let start = start_of_week(anchor);
            (start, add_days(start, 7))
        }
        CalendarViewMode::Month => {
            let grid = month_grid(anchor);
            let first = grid
                .first()
                .and_then(|w| w.first())
                .copied()
                .unwrap_or(anchor);
            let last = grid
                .last()
                .and_then(|w| w.last())
                .copied()
                .unwrap_or(anchor);
            (first, add_days(last, 1))
        }
    }
}

/// ISO 8601 calendar week.
pub fn iso_week(d: NaiveDate) -> u32 {
    d.iso_week().week()
}

/// Minutes since local midnight (wall time) of a naive date-time.
pub fn wall_minutes(dt: NaiveDateTime) -> i64 {
    use chrono::Timelike;
    (dt.hour() * 60 + dt.minute()) as i64
}

/// Next full hour after `now`.
pub fn next_full_hour(now: NaiveDateTime) -> NaiveDateTime {
    use chrono::Timelike;
    let base = now.date().and_hms_opt(0, 0, 0).unwrap_or(now);
    base + Duration::hours(now.hour() as i64 + 1)
}

/// Weekday abbreviation index (0 = Monday) of a date.
pub fn weekday_index(d: NaiveDate) -> usize {
    d.weekday().num_days_from_monday() as usize
}

/// The `Weekday` of a date.
pub fn weekday_of_date(d: NaiveDate) -> Weekday {
    d.weekday()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    #[test]
    fn add_days_crosses_month_and_year() {
        assert_eq!(add_days(d(2026, 1, 31), 1), d(2026, 2, 1));
        assert_eq!(add_days(d(2026, 12, 31), 1), d(2027, 1, 1));
        assert_eq!(add_days(d(2026, 3, 1), -1), d(2026, 2, 28));
        assert_eq!(add_days(d(2024, 3, 1), -1), d(2024, 2, 29)); // leap year
    }

    #[test]
    fn start_of_week_is_monday() {
        assert_eq!(start_of_week(d(2026, 7, 7)), d(2026, 7, 6)); // Tuesday → Monday
        assert_eq!(start_of_week(d(2026, 7, 6)), d(2026, 7, 6)); // Monday stays
        assert_eq!(start_of_week(d(2026, 7, 12)), d(2026, 7, 6)); // Sunday → previous Monday
    }

    #[test]
    fn add_months_clamps_the_day() {
        assert_eq!(add_months(d(2026, 1, 31), 1), d(2026, 2, 28));
        assert_eq!(add_months(d(2026, 1, 31), -1), d(2025, 12, 31));
        assert_eq!(add_months(d(2026, 3, 15), 1), d(2026, 4, 15));
    }

    #[test]
    fn month_grid_covers_full_weeks() {
        let grid = month_grid(d(2026, 7, 15));
        assert!((4..=6).contains(&grid.len()));
        assert_eq!(grid[0][0].weekday(), Weekday::Mon);
        assert_eq!(grid[0][6].weekday(), Weekday::Sun);
        // July 2026: 1st is a Wednesday, 31st a Friday → 5 rows
        assert_eq!(grid.len(), 5);
        assert!(grid.iter().flatten().any(|&day| day == d(2026, 7, 1)));
        assert!(grid.iter().flatten().any(|&day| day == d(2026, 7, 31)));
    }

    #[test]
    fn iso_week_matches_iso_8601() {
        assert_eq!(iso_week(d(2026, 1, 1)), 1);
        assert_eq!(iso_week(d(2026, 7, 6)), 28);
    }
}
