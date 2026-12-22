//! Form helpers of the event editor:
//! validation, recurrence-frequency changes and all-day toggling.

use chrono::NaiveDate;
use ferripost_core::i18n::StringKey;

use crate::calendar_ui::rrule::{
    AlarmChoice, MAX_INTERVAL, NO_RECURRENCE, RecurrenceEnd, RecurrenceFreq, RecurrenceSpec,
    WEEKDAYS,
};
use crate::calendar_ui::types::{EventForm, EventSuggestionView, Transparency};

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

/// The editor's fields for an event that was found in a mail.
pub fn form_from_suggestion(suggestion: &EventSuggestionView) -> Option<EventForm> {
    let day = |local: &str| local.get(..10)?.parse::<NaiveDate>().ok();
    let time = |local: &str| local.get(11..16).map(str::to_owned);
    let start_date = day(&suggestion.start_local)?;
    let end_date = day(&suggestion.end_local)?;
    let all_day = suggestion.all_day;
    let system = Some(ferripost_dav::calendar::Zone::system().id);
    Some(EventForm {
        summary: suggestion.title.clone(),
        location: suggestion.location.clone().unwrap_or_default(),
        description: suggestion.link.clone().unwrap_or_default(),
        conference: String::new(),
        all_day,
        start_date,
        start_time: time(&suggestion.start_local).unwrap_or_else(|| "09:00".to_owned()),
        // The end of whole days is exclusive; the form shows the last day.
        end_date: if all_day {
            end_date.pred_opt()?.max(start_date)
        } else {
            end_date
        },
        end_time: time(&suggestion.end_local).unwrap_or_else(|| "10:00".to_owned()),
        tzid: suggestion.tzid.clone().filter(|_| !all_day).or(system),
        calendar_id: suggestion.calendar_id,
        rec: NO_RECURRENCE,
        rec_custom: None,
        alarm: AlarmChoice::None,
        transparency: Transparency::Opaque,
    })
}

/// Turns a weekday of a weekly series on or off. One day always stays.
pub fn with_weekday_toggled(form: &mut EventForm, day: &str) {
    let days = &mut form.rec.byday;
    match days.iter().position(|d| d == day) {
        Some(_) if days.len() == 1 => {}
        Some(at) => {
            days.remove(at);
        }
        None => {
            days.push(day.to_owned());
            days.sort_by_key(|d| WEEKDAYS.iter().position(|w| w == d));
        }
    }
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
    next.start_date = start_date;
    next.start_time = start_time.to_owned();
    let duration = old_end - old_start;
    if duration <= 0 {
        return next;
    }
    let (end_date, end_time) = from_minutes(new_start + duration);
    next.end_date = end_date;
    next.end_time = end_time;
    next
}

/// The times of a series after one of its occurrences was moved from
/// `occurrence` to `moved`.
pub fn moved_series(series: &EventForm, occurrence: &EventForm, moved: EventForm) -> EventForm {
    let start = |form: &EventForm| {
        let time = if form.all_day {
            "00:00"
        } else {
            &form.start_time
        };
        to_minutes(form.start_date, time)
    };
    let (Some(first), Some(from), Some(to)) = (start(series), start(occurrence), start(&moved))
    else {
        return moved;
    };
    let (day, time) = from_minutes(first + to - from);
    with_start(&moved, day, &time)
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
    fn a_series_moves_as_far_as_its_occurrence() {
        let series = form();
        let mut occurrence = form();
        occurrence.start_date = d(2026, 7, 22);
        occurrence.end_date = d(2026, 7, 22);
        let mut moved = occurrence.clone();
        moved.start_time = "14:30".to_owned();
        moved.end_time = "16:00".to_owned();
        let out = moved_series(&series, &occurrence, moved);
        assert_eq!(out.start_date, d(2026, 7, 15));
        assert_eq!(
            (out.start_time, out.end_time),
            ("14:30".into(), "16:00".into())
        );
    }

    #[test]
    fn a_weekly_series_keeps_one_day() {
        let mut form = with_freq(&form(), RecurrenceFreq::Weekly);
        with_weekday_toggled(&mut form, "WE");
        assert_eq!(form.rec.byday, ["WE"]);
        with_weekday_toggled(&mut form, "MO");
        assert_eq!(form.rec.byday, ["MO", "WE"]);
        with_weekday_toggled(&mut form, "WE");
        assert_eq!(form.rec.byday, ["MO"]);
    }
}
