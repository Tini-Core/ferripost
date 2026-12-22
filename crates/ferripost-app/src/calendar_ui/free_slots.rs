//! When several people are free at the same time, in local time.

use chrono::{Datelike, Local, NaiveDate, TimeZone, Weekday};
use ferripost_dav::itip::{BusyInterval, BusyType};

const STEP_MS: i64 = 15 * 60 * 1000;
const WORK_START_HOUR: u32 = 8;
const WORK_END_HOUR: u32 = 18;
const SEARCH_WORKDAYS: usize = 10;

/// A full hour of a local day.
pub fn local_hour(day: NaiveDate, hour: u32) -> Option<i64> {
    local_ms(day, hour, 0)
}

/// Local date and `HH:MM` of a form as a timestamp.
pub fn local_time(day: NaiveDate, time: &str) -> Option<i64> {
    let (hour, minute) = time.split_once(':')?;
    local_ms(day, hour.parse().ok()?, minute.parse().ok()?)
}

fn local_ms(day: NaiveDate, hour: u32, minute: u32) -> Option<i64> {
    let wall = day.and_hms_opt(hour, minute, 0)?;
    Some(
        Local
            .from_local_datetime(&wall)
            .earliest()?
            .timestamp_millis(),
    )
}

/// The first start, on a quarter hour in the next ten working days, at which
/// nobody is busy for the whole duration.
pub fn common_free_slot<'a>(
    busy: impl Iterator<Item = &'a BusyInterval> + Clone,
    duration_ms: i64,
    from_ms: i64,
) -> Option<i64> {
    let next_step = |ms: i64| ms + (-ms).rem_euclid(STEP_MS);
    let from = next_step(from_ms);
    let first_day = Local.timestamp_millis_opt(from_ms).single()?.date_naive();
    first_day
        .iter_days()
        .filter(|day| !matches!(day.weekday(), Weekday::Sat | Weekday::Sun))
        .take(SEARCH_WORKDAYS)
        .find_map(|day| {
            let end_of_work = local_hour(day, WORK_END_HOUR)?;
            let mut start = local_hour(day, WORK_START_HOUR)?.max(from);
            while start + duration_ms <= end_of_work {
                let end = start + duration_ms;
                let clash = |busy: &&BusyInterval| busy.start_utc < end && busy.end_utc > start;
                match busy.clone().filter(clash).map(|busy| busy.end_utc).max() {
                    Some(busy_until) => start = next_step(busy_until),
                    None => return Some(start),
                }
            }
            None
        })
}

/// A stretch of a bar, as fractions of its width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stretch {
    pub from: f32,
    pub to: f32,
}

impl Stretch {
    /// The part of `start..end` that lies in the window.
    pub fn of(start: i64, end: i64, window: (i64, i64)) -> Option<Self> {
        let span = (window.1 - window.0) as f32;
        let (from, to) = (start.max(window.0), end.min(window.1));
        (from < to).then(|| Self {
            from: (from - window.0) as f32 / span,
            to: (to - window.0) as f32 / span,
        })
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.from < other.to && other.from < self.to
    }
}

pub fn is_tentative(busy: &BusyInterval) -> bool {
    busy.busy_type == BusyType::BusyTentative
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF_HOUR: i64 = 30 * 60 * 1000;

    fn at(day: u32, time: &str) -> i64 {
        let day = NaiveDate::from_ymd_opt(2026, 7, day).expect("date");
        local_time(day, time).expect("time")
    }

    fn busy(day: u32, from: &str, to: &str) -> BusyInterval {
        BusyInterval {
            start_utc: at(day, from),
            end_utc: at(day, to),
            busy_type: BusyType::Busy,
        }
    }

    #[test]
    fn the_first_common_gap_wins() {
        // 2026-07-17 is a Friday.
        let calendars = [
            busy(17, "08:00", "17:20"),
            busy(17, "17:50", "18:00"),
            busy(20, "07:00", "09:05"),
        ];
        let find = |duration, from| common_free_slot(calendars.iter(), duration, from);
        assert_eq!(find(HALF_HOUR / 2, at(17, "09:00")), Some(at(17, "17:30")));
        // Over the weekend, on a quarter hour.
        assert_eq!(find(HALF_HOUR, at(17, "09:00")), Some(at(20, "09:15")));
        assert_eq!(find(HALF_HOUR, at(20, "09:16")), Some(at(20, "09:30")));
    }

    #[test]
    fn a_long_meeting_never_fits_a_working_day() {
        assert_eq!(
            common_free_slot([].iter(), 11 * 2 * HALF_HOUR, at(17, "09:00")),
            None
        );
    }

    #[test]
    fn stretches_are_cut_to_the_window() {
        let window = (0, 100);
        assert_eq!(
            Stretch::of(-50, 25, window),
            Some(Stretch { from: 0., to: 0.25 })
        );
        assert_eq!(Stretch::of(100, 120, window), None);
    }
}
