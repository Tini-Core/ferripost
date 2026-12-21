//! Form helpers of the event editor:
//! validation, recurrence-frequency changes and all-day toggling.

use chrono::NaiveDate;
use ferripost_core::i18n::StringKey;

use crate::calendar_ui::rrule::{MAX_INTERVAL, RecurrenceEnd, RecurrenceFreq, RecurrenceSpec};
use crate::calendar_ui::types::EventForm;

/// Validate a form (`validateForm`): returns the error key if invalid.
pub fn validate_form(form: &EventForm) -> Option<StringKey> {
    let time_ok = |t: &str| {
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() != 2 {
            return false;
        }
        let (Ok(h), Ok(m)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
            return false;
        };
        h <= 23 && m <= 59 && parts[0].len() == 2 && parts[1].len() == 2
    };
    if !form.all_day {
        if !time_ok(&form.start_time) || !time_ok(&form.end_time) {
            return Some(StringKey::CvErrTime);
        }
        let start = format!(
            "{}T{}:00",
            form.start_date.format("%Y-%m-%d"),
            form.start_time
        );
        let end = format!("{}T{}:00", form.end_date.format("%Y-%m-%d"), form.end_time);
        if end <= start {
            return Some(StringKey::CvErrEnd);
        }
    } else if form.end_date < form.start_date {
        return Some(StringKey::CvErrEnd);
    }
    if let RecurrenceEnd::Until(date) = &form.rec.end
        && *date < form.start_date
    {
        return Some(StringKey::CvErrUntil);
    }
    None
}

/// Change the recurrence frequency; weekly without days gets the start's
/// weekday (`withFreq`).
pub fn with_freq(form: &EventForm, freq: RecurrenceFreq) -> EventForm {
    let mut rec = RecurrenceSpec {
        freq,
        interval: form.rec.interval,
        byday: form.rec.byday.clone(),
        end: form.rec.end.clone(),
    };
    if freq == RecurrenceFreq::Weekly && rec.byday.is_empty() {
        rec.byday = vec![crate::calendar_ui::rrule::weekday_of(form.start_date).to_owned()];
    }
    if freq != RecurrenceFreq::Weekly {
        rec.byday = Vec::new();
    }
    let mut next = form.clone();
    next.rec = rec;
    next.rec_custom = None;
    next
}

/// Toggle all-day with sensible default times (`withAllDay`).
pub fn with_all_day(form: &EventForm, all_day: bool) -> EventForm {
    if all_day == form.all_day {
        return form.clone();
    }
    let mut next = form.clone();
    if all_day {
        next.all_day = true;
        if next.end_date < next.start_date {
            next.end_date = next.start_date;
        }
    } else {
        next.all_day = false;
        next.start_time = "09:00".to_owned();
        next.end_time = "10:00".to_owned();
        next.end_date = next.start_date;
    }
    next
}

/// The maximum recurrence interval (re-exported for the editor UI).
pub const MAX_REC_INTERVAL: u32 = MAX_INTERVAL;

const EPOCH: NaiveDate = match NaiveDate::from_ymd_opt(1970, 1, 1) {
    Some(d) => d,
    None => panic!("epoch"),
};

/// Minutes since the epoch of a date + `HH:mm` wall time.
fn to_minutes(date: NaiveDate, time: &str) -> Option<i64> {
    let (h, m) = time.split_once(':')?;
    let h = h.parse::<i64>().ok()?;
    let m = m.parse::<i64>().ok()?;
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    Some((date - EPOCH).num_days() * 1440 + h * 60 + m)
}

/// Date + `HH:mm` from minutes since the epoch.
fn from_minutes(mins: i64) -> (NaiveDate, String) {
    let days = mins.div_euclid(1440);
    let rem = mins.rem_euclid(1440);
    let date = EPOCH + chrono::Duration::days(days);
    (date, format!("{:02}:{:02}", rem / 60, rem % 60))
}

/// Move the start to a new date/time, shifting the end by the same delta so
/// the event keeps its duration (`withStart`). All-day events keep their
/// length in days. Falls back to moving only the start when the current
/// times are unparseable.
pub fn with_start(form: &EventForm, start_date: NaiveDate, start_time: &str) -> EventForm {
    let mut next = form.clone();
    if form.all_day {
        let dur_days = (form.end_date - form.start_date).num_days().max(0);
        next.start_date = start_date;
        next.end_date = start_date + chrono::Duration::days(dur_days);
        return next;
    }
    let (Some(old_start), Some(old_end), Some(new_start)) = (
        to_minutes(form.start_date, &form.start_time),
        to_minutes(form.end_date, &form.end_time),
        to_minutes(start_date, start_time),
    ) else {
        next.start_date = start_date;
        next.start_time = start_time.to_owned();
        return next;
    };
    let duration = (old_end - old_start).max(30);
    let (end_date, end_time) = from_minutes(new_start + duration);
    next.start_date = start_date;
    next.start_time = start_time.to_owned();
    next.end_date = end_date;
    next.end_time = end_time;
    next
}

/// Recompute the end after the start moved, preserving the duration of the
/// OLD start/end pair. `form` already carries the NEW start date/time;
/// `old_start`/`old_end` are the values from before the edit. All-day events
/// keep their length in days. Returns the updated form (end shifted).
pub fn preserve_duration(
    form: &EventForm,
    old_start: (NaiveDate, String),
    old_end: (NaiveDate, String),
) -> EventForm {
    let mut next = form.clone();
    if form.all_day {
        let dur_days = (old_end.0 - old_start.0).num_days().max(0);
        next.end_date = form.start_date + chrono::Duration::days(dur_days);
        return next;
    }
    let (Some(os), Some(oe), Some(ns)) = (
        to_minutes(old_start.0, &old_start.1),
        to_minutes(old_end.0, &old_end.1),
        to_minutes(form.start_date, &form.start_time),
    ) else {
        return next;
    };
    let duration = (oe - os).max(30);
    let (end_date, end_time) = from_minutes(ns + duration);
    next.end_date = end_date;
    next.end_time = end_time;
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_ui::rrule::{AlarmChoice, NO_RECURRENCE};
    use crate::calendar_ui::types::Transparency;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn form() -> EventForm {
        EventForm {
            guests: String::new(),
            summary: String::new(),
            location: String::new(),
            description: String::new(),
            conference: String::new(),
            all_day: false,
            start_date: d(2026, 7, 15),
            start_time: "09:00".to_owned(),
            end_date: d(2026, 7, 15),
            end_time: "10:00".to_owned(),
            tzid: None,
            calendar_id: Some(1),
            rec: NO_RECURRENCE,
            rec_custom: None,
            alarm: AlarmChoice::None,
            transparency: Transparency::Opaque,
        }
    }

    #[test]
    fn validate_accepts_valid_form() {
        assert_eq!(validate_form(&form()), None);
    }

    #[test]
    fn validate_rejects_end_before_start() {
        let mut f = form();
        f.end_time = "08:00".to_owned();
        assert_eq!(validate_form(&f), Some(StringKey::CvErrEnd));
    }

    #[test]
    fn validate_rejects_invalid_time() {
        let mut f = form();
        f.start_time = "25:00".to_owned();
        assert_eq!(validate_form(&f), Some(StringKey::CvErrTime));
        let mut f = form();
        f.start_time = "9:00".to_owned();
        assert_eq!(validate_form(&f), Some(StringKey::CvErrTime));
    }

    #[test]
    fn validate_all_day_end_before_start() {
        let mut f = form();
        f.all_day = true;
        f.end_date = d(2026, 7, 14);
        assert_eq!(validate_form(&f), Some(StringKey::CvErrEnd));
    }

    #[test]
    fn validate_rejects_until_before_start() {
        let mut f = form();
        f.rec.end = RecurrenceEnd::Until(d(2026, 7, 14));
        assert_eq!(validate_form(&f), Some(StringKey::CvErrUntil));
    }

    #[test]
    fn with_freq_weekly_gets_start_weekday() {
        let f = with_freq(&form(), RecurrenceFreq::Weekly);
        assert_eq!(f.rec.freq, RecurrenceFreq::Weekly);
        assert_eq!(f.rec.byday, vec!["WE".to_owned()]); // 2026-07-15 is a Wednesday
    }

    #[test]
    fn with_freq_non_weekly_clears_byday() {
        let mut f = form();
        f.rec.byday = vec!["MO".to_owned()];
        let f = with_freq(&f, RecurrenceFreq::Daily);
        assert!(f.rec.byday.is_empty());
    }

    #[test]
    fn with_all_day_toggles() {
        let f = with_all_day(&form(), true);
        assert!(f.all_day);
        let f = with_all_day(&f, false);
        assert!(!f.all_day);
        assert_eq!(f.start_time, "09:00");
        assert_eq!(f.end_time, "10:00");
    }

    #[test]
    fn with_start_preserves_duration_across_days() {
        // 09:00–10:30 (90 min) moved to the next day keeps 90 minutes.
        let mut f = form();
        f.start_time = "09:00".to_owned();
        f.end_time = "10:30".to_owned();
        let moved = with_start(&f, d(2026, 7, 16), "09:00");
        assert_eq!(moved.start_date, d(2026, 7, 16));
        assert_eq!(moved.end_date, d(2026, 7, 16));
        assert_eq!(moved.start_time, "09:00");
        assert_eq!(moved.end_time, "10:30");
    }

    #[test]
    fn with_start_preserves_duration_crossing_midnight() {
        // 23:00–23:30 moved to 23:30 starts → ends 00:00 next day.
        let mut f = form();
        f.start_time = "23:00".to_owned();
        f.end_time = "23:30".to_owned();
        let moved = with_start(&f, d(2026, 7, 15), "23:30");
        assert_eq!(moved.start_time, "23:30");
        assert_eq!(moved.end_date, d(2026, 7, 16), "end rolls to next day");
        assert_eq!(moved.end_time, "00:00");
    }

    #[test]
    fn with_start_all_day_keeps_day_length() {
        let mut f = form();
        f.all_day = true;
        f.start_date = d(2026, 7, 15);
        f.end_date = d(2026, 7, 17); // 2-day event
        let moved = with_start(&f, d(2026, 8, 1), "09:00");
        assert_eq!(moved.start_date, d(2026, 8, 1));
        assert_eq!(moved.end_date, d(2026, 8, 3), "keeps 2-day length");
    }

    #[test]
    fn preserve_duration_uses_old_pair() {
        // Old: 09:00–10:00 (60 min). New start 14:00 → end 15:00.
        let mut f = form();
        f.start_date = d(2026, 7, 15);
        f.start_time = "14:00".to_owned(); // already the NEW start
        let old_start = (d(2026, 7, 15), "09:00".to_owned());
        let old_end = (d(2026, 7, 15), "10:00".to_owned());
        let out = preserve_duration(&f, old_start, old_end);
        assert_eq!(out.start_time, "14:00");
        assert_eq!(out.end_time, "15:00", "60-minute duration preserved");
        assert_eq!(out.end_date, d(2026, 7, 15));
    }
}
