//! Display formats of the calendar view: 24 h clock, Monday weeks, DE/EN
//! locale names. Timed values use the same local timezone as the grids.

use chrono::{DateTime, Datelike, NaiveDate, Timelike};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::calendar_ui::state::CalendarViewMode;
use ferripost_dav::calendar::Zone;

const EN_WEEKDAY_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const EN_WEEKDAY_LONG: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const DE_WEEKDAY_SHORT: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];
const DE_WEEKDAY_LONG: [&str; 7] = [
    "Montag",
    "Dienstag",
    "Mittwoch",
    "Donnerstag",
    "Freitag",
    "Samstag",
    "Sonntag",
];
const EN_MONTH_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const EN_MONTH_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DE_MONTH_SHORT: [&str; 12] = [
    "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez.",
];
const DE_MONTH_LONG: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

pub fn weekday_short(lang: Language, d: NaiveDate) -> &'static str {
    let i = d.weekday().num_days_from_monday() as usize;
    match lang {
        Language::De => DE_WEEKDAY_SHORT[i],
        Language::En => EN_WEEKDAY_SHORT[i],
    }
}

fn weekday_long(lang: Language, d: NaiveDate) -> &'static str {
    let i = d.weekday().num_days_from_monday() as usize;
    match lang {
        Language::De => DE_WEEKDAY_LONG[i],
        Language::En => EN_WEEKDAY_LONG[i],
    }
}

pub fn month_short(lang: Language, month: u32) -> &'static str {
    let i = (month.saturating_sub(1) % 12) as usize;
    match lang {
        Language::De => DE_MONTH_SHORT[i],
        Language::En => EN_MONTH_SHORT[i],
    }
}

fn month_long(lang: Language, month: u32) -> &'static str {
    let i = (month.saturating_sub(1) % 12) as usize;
    match lang {
        Language::De => DE_MONTH_LONG[i],
        Language::En => EN_MONTH_LONG[i],
    }
}

/// The local date-time of a millisecond timestamp.
fn local_dt(ms: i64) -> Option<DateTime<chrono::Local>> {
    DateTime::from_timestamp_millis(ms).map(|dt| dt.with_timezone(&chrono::Local))
}

/// `HH:mm` (24 h) of a UTC ms timestamp (`hhmm`).
pub fn hhmm(ms: i64) -> String {
    local_dt(ms)
        .map(|d| format!("{:02}:{:02}", d.hour(), d.minute()))
        .unwrap_or_default()
}

/// Day and time of a UTC ms timestamp, such as "Sat 26 Dec, 08:00". Another
/// year than the current one is named.
pub fn day_and_time(lang: Language, ms: i64) -> String {
    let Some(at) = local_dt(ms) else {
        return String::new();
    };
    let day = at.date_naive();
    let (weekday, month) = (weekday_short(lang, day), month_short(lang, day.month()));
    let mut text = match lang {
        Language::En => format!("{weekday} {} {month}", day.day()),
        Language::De => format!("{weekday}, {}. {month}", day.day()),
    };
    if day.year() != chrono::Local::now().year() {
        text = format!("{text} {}", day.year());
    }
    format!("{text}, {}", hhmm(ms))
}

/// `HH:mm–HH:mm` of an event (`timeRange`).
pub fn time_range(start_utc: i64, end_utc: i64) -> String {
    format!("{}–{}", hhmm(start_utc), hhmm(end_utc))
}

/// Time label of an event for ONE day (`dayTimeLabel`). Events running past
/// midnight show the start with "→" on the first day, only "→ end" on the
/// following day. `start_only`: on the start day only the start time (month
/// chips).
pub fn day_time_label(start_utc: i64, end_utc: i64, day: NaiveDate, start_only: bool) -> String {
    let day_start = super::ms_of_local_midnight(day, &chrono::Local);
    let day_end = super::ms_of_local_midnight(super::add_days(day, 1), &chrono::Local);
    let starts_here = start_utc >= day_start;
    let ends_here = end_utc <= day_end;
    if starts_here && ends_here {
        return if start_only {
            hhmm(start_utc)
        } else {
            time_range(start_utc, end_utc)
        };
    }
    if starts_here {
        return if start_only {
            hhmm(start_utc)
        } else {
            format!("{} →", hhmm(start_utc))
        };
    }
    if ends_here {
        return format!("→ {}", hhmm(end_utc));
    }
    "→".to_owned()
}

/// Short uppercase weekday (`weekdayShort`): "MO", "DI", … (DE dots stripped).
pub fn weekday_short_upper(lang: Language, d: NaiveDate) -> String {
    weekday_short(lang, d).replace('.', "").to_uppercase()
}

/// Toolbar title per view (`periodTitle`).
pub fn period_title(
    lang: Language,
    mode: CalendarViewMode,
    anchor: NaiveDate,
    days: &[NaiveDate],
) -> String {
    match mode {
        CalendarViewMode::Month => {
            format!("{} {}", month_long(lang, anchor.month()), anchor.year())
        }
        CalendarViewMode::Day => {
            let wd = weekday_long(lang, anchor);
            let mon = month_long(lang, anchor.month());
            match lang {
                Language::En => format!("{wd}, {} {mon} {}", anchor.day(), anchor.year()),
                Language::De => format!("{wd}, {}. {mon} {}", anchor.day(), anchor.year()),
            }
        }
        CalendarViewMode::Week => {
            let first = days.first().copied().unwrap_or(anchor);
            let last = days.last().copied().unwrap_or(first);
            let dot = if lang == Language::De { "." } else { "" };
            let end = format!(
                "{}{dot} {} {}",
                last.day(),
                month_short(lang, last.month()),
                last.year()
            );
            let start = format!("{}{dot}", first.day());
            if first.year() != last.year() {
                let month = month_short(lang, first.month());
                return format!("{start} {month} {} – {end}", first.year());
            }
            if first.month() != last.month() {
                return format!("{start} {} – {end}", month_short(lang, first.month()));
            }
            match lang {
                Language::En => format!("{start} – {end}"),
                Language::De => format!("{start}–{end}"),
            }
        }
    }
}

/// The week-number label (`weekLabel`): "KW 28" / "W 28".
pub fn week_label(lang: Language, d: NaiveDate) -> String {
    let prefix = if lang == Language::De { "KW" } else { "W" };
    format!("{prefix} {}", crate::calendar_ui::dates::iso_week(d))
}

/// Month + year for the mini-month header: "July 2026" / "Juli 2026".
pub fn month_year(lang: Language, d: NaiveDate) -> String {
    format!("{} {}", month_long(lang, d.month()), d.year())
}

/// A date as it stands in a letter: "5 January 2027" / "5. Januar 2027".
pub fn letter_date(lang: Language, d: NaiveDate) -> String {
    let mon = month_long(lang, d.month());
    match lang {
        Language::En => format!("{} {mon} {}", d.day(), d.year()),
        Language::De => format!("{}. {mon} {}", d.day(), d.year()),
    }
}

/// A full day name for headings: "Monday, 6 July" / "Montag, 6. Juli".
pub fn full_day(lang: Language, d: NaiveDate) -> String {
    let wd = weekday_long(lang, d);
    let mon = month_long(lang, d.month());
    match lang {
        Language::En => format!("{wd}, {} {mon}", d.day()),
        Language::De => format!("{wd}, {}. {mon}", d.day()),
    }
}

/// Medium date for lists: "6 Jul 2026" / "6. Juli 2026".
pub fn medium_date(lang: Language, d: NaiveDate) -> String {
    let mon = month_short(lang, d.month());
    match lang {
        Language::En => format!("{} {mon} {}", d.day(), d.year()),
        Language::De => format!("{}. {mon} {}", d.day(), d.year()),
    }
}

/// Short day + month for recurrence ids: "Tue 13 Oct" / "Di. 13. Okt.".
pub fn short_day_month(lang: Language, d: NaiveDate) -> String {
    let wd = weekday_short(lang, d);
    let mon = month_short(lang, d.month());
    match lang {
        Language::En => format!("{wd} {} {mon}", d.day()),
        Language::De => format!("{wd} {}. {mon}", d.day()),
    }
}

/// The day of one meeting of a series, from its RECURRENCE-ID (`meetingDay`).
pub fn meeting_day(recurrence_id: &str, lang: Language) -> String {
    let date = NaiveDate::parse_from_str(recurrence_id, "%Y-%m-%d")
        .ok()
        .or_else(|| {
            let at = ferripost_dav::calendar::ics::recurrence_id_to_utc_ms(recurrence_id)?;
            local_dt(at).map(|at| at.date_naive())
        });
    match date {
        Some(d) => short_day_month(lang, d),
        None => recurrence_id.to_owned(),
    }
}

/// `formatInvitationWhen`: the invitation time in the viewer's zone (all-day =
/// calendar days, never shifted).
pub fn format_invitation_when(
    start_utc: Option<i64>,
    end_utc: Option<i64>,
    all_day: bool,
    start_day: Option<NaiveDate>,
    end_day: Option<NaiveDate>,
    lang: Language,
) -> String {
    if all_day && let Some(start) = start_day {
        let last = end_day
            .map(|e| crate::calendar_ui::dates::add_days(e, -1))
            .unwrap_or(start);
        let all_day_word = t(lang, StringKey::IcWeekAllDay);
        if last > start {
            return format!(
                "{} – {} ({all_day_word})",
                full_day_with_year(lang, start),
                full_day_with_year(lang, last)
            );
        }
        return format!("{} ({all_day_word})", full_day_with_year(lang, start));
    }
    let Some(start) = start_utc else {
        return String::new();
    };
    let Some(dt) = local_dt(start) else {
        return String::new();
    };
    let day = dt.date_naive();
    let head = format!("{}, {}", full_day_with_year(lang, day), hhmm(start));
    let end = end_utc.filter(|&e| e > start);
    let zone = Zone::system().short_name(lang, start);
    let when = match end {
        None => head,
        Some(end) => {
            let end_dt = local_dt(end);
            let same_day = end_dt.map(|e| e.date_naive() == day).unwrap_or(false);
            if same_day {
                format!("{head} – {}", hhmm(end))
            } else if let Some(e) = end_dt {
                format!(
                    "{head} – {}, {}",
                    full_day_with_year(lang, e.date_naive()),
                    hhmm(end)
                )
            } else {
                head
            }
        }
    };
    format!("{when} {zone}")
}

fn full_day_with_year(lang: Language, d: NaiveDate) -> String {
    let wd = weekday_long(lang, d);
    let mon = month_long(lang, d.month());
    match lang {
        Language::En => format!("{wd}, {} {mon} {}", d.day(), d.year()),
        Language::De => format!("{wd}, {}. {mon} {}", d.day(), d.year()),
    }
}

/// `recurrenceSummary`: „Jede Woche (Dienstag)" from an RRULE; unknown
/// patterns as „Wiederkehrend"/"Recurring".
pub fn recurrence_summary(rrule: Option<&str>, lang: Language) -> Option<String> {
    let rule = rrule?.trim();
    if rule.is_empty() {
        return None;
    }
    let rule = rule
        .strip_prefix("RRULE:")
        .or_else(|| rule.strip_prefix("rrule:"))
        .unwrap_or(rule);
    let mut parts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for p in rule.split(';') {
        if let Some(eq) = p.find('=') {
            parts.insert(p[..eq].to_uppercase(), p[eq + 1..].to_owned());
        }
    }
    let de = lang == Language::De;
    let freq = parts.get("FREQ").map(|s| s.as_str()).unwrap_or("");
    let (every, many) = match (freq, de) {
        ("DAILY", true) => ("Jeden Tag", "Tage"),
        ("DAILY", false) => ("Every day", "days"),
        ("WEEKLY", true) => ("Jede Woche", "Wochen"),
        ("WEEKLY", false) => ("Every week", "weeks"),
        ("MONTHLY", true) => ("Jeden Monat", "Monate"),
        ("MONTHLY", false) => ("Every month", "months"),
        ("YEARLY", true) => ("Jedes Jahr", "Jahre"),
        ("YEARLY", false) => ("Every year", "years"),
        (_, true) => return Some("Wiederkehrend".to_owned()),
        (_, false) => return Some("Recurring".to_owned()),
    };
    let interval = parts
        .get("INTERVAL")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let mut text = if interval == 1 {
        every.to_owned()
    } else if de {
        format!("Alle {interval} {many}")
    } else {
        format!("Every {interval} {many}")
    };
    if freq == "WEEKLY"
        && let Some(byday) = parts.get("BYDAY")
    {
        let names: Vec<&str> = byday
            .split(',')
            .filter_map(|d| {
                // The last two characters, after an ordinal as in "1MO". The
                // rule comes from a mail, so they can be anything.
                weekday_long_by_abbr(d.get(d.len().checked_sub(2)?..)?, lang)
            })
            .collect();
        if !names.is_empty() {
            if de {
                text += &format!(" ({})", names.join(", "));
            } else {
                text += &format!(" on {}", names.join(", "));
            }
        }
    }
    if let Some(count) = parts.get("COUNT") {
        if de {
            text += &format!(", {count}×");
        } else {
            text += &format!(", {count} times");
        }
    } else if let Some(until) = parts.get("UNTIL") {
        let digits: String = until.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 8 {
            let (y, m, d) = (&digits[0..4], &digits[4..6], &digits[6..8]);
            if de {
                text += &format!(", bis {d}.{m}.{y}");
            } else {
                text += &format!(", until {y}-{m}-{d}");
            }
        }
    }
    Some(text)
}

fn weekday_long_by_abbr(abbr: &str, lang: Language) -> Option<&'static str> {
    let idx = crate::calendar_ui::rrule::WEEKDAYS
        .iter()
        .position(|d| *d == abbr)?;
    Some(match lang {
        Language::De => DE_WEEKDAY_LONG[idx],
        Language::En => EN_WEEKDAY_LONG[idx],
    })
}

/// `proposedWhen`: a proposed time range for proposal cards.
pub fn proposed_when(start_utc: i64, end_utc: i64, lang: Language) -> String {
    let Some(start) = local_dt(start_utc) else {
        return String::new();
    };
    let day = short_day_month(lang, start.date_naive());
    format!("{day}, {} – {}", hhmm(start_utc), hhmm(end_utc))
}

/// Parse the `YYYY-MM-DD` head of a suggestion's local wall time.
fn suggestion_day(local: &str) -> Option<NaiveDate> {
    local.get(..10)?.parse().ok()
}

/// The `HH:mm` of a suggestion's local wall time (`YYYY-MM-DDTHH:mm:ss`).
fn suggestion_hhmm(local: &str) -> &str {
    local.get(11..16).unwrap_or("")
}

/// `formatSuggestionWhen`: the suggestion's time as wall time named in the
/// mail (no zone conversion). All-day suggestions have an EXCLUSIVE end.
/// A differing `tzid` is shown in parentheses.
pub fn format_suggestion_when(
    all_day: bool,
    start_local: &str,
    end_local: &str,
    tzid: Option<&str>,
    lang: Language,
    system_tz: &str,
) -> String {
    let Some(start) = suggestion_day(start_local) else {
        return String::new();
    };
    if all_day {
        let all_day_word = t(lang, StringKey::IcWeekAllDay);
        // Exclusive end → last included day.
        let last = suggestion_day(end_local)
            .and_then(|e| e.pred_opt())
            .unwrap_or(start);
        return if last > start {
            format!(
                "{} – {} ({all_day_word})",
                full_day_with_year(lang, start),
                full_day_with_year(lang, last)
            )
        } else {
            format!("{} ({all_day_word})", full_day_with_year(lang, start))
        };
    }
    let start_time = suggestion_hhmm(start_local);
    let end_time = suggestion_hhmm(end_local);
    let head = format!("{}, {start_time}", full_day_with_year(lang, start));
    let same_day = suggestion_day(end_local) == Some(start);
    let tail = if same_day {
        format!(" – {end_time}")
    } else if let Some(end) = suggestion_day(end_local) {
        format!(" – {}, {end_time}", full_day_with_year(lang, end))
    } else {
        String::new()
    };
    let tz = match tzid {
        Some(z) if !z.is_empty() && z != system_tz => format!(" ({z})"),
        _ => String::new(),
    };
    format!("{head}{tail}{tz}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    fn ms(y: i32, mo: u32, day: u32, h: u32, mi: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, day)
            .and_then(|d| d.and_hms_opt(h, mi, 0))
            .and_then(|dt| dt.and_local_timezone(chrono::Local).earliest())
            .map(|dt| dt.timestamp_millis())
            .expect("valid datetime")
    }

    #[test]
    fn hhmm_formats_24h() {
        assert_eq!(hhmm(ms(2026, 7, 6, 9, 5)), "09:05");
        assert_eq!(hhmm(ms(2026, 7, 6, 23, 59)), "23:59");
        assert_eq!(hhmm(ms(2026, 7, 6, 0, 0)), "00:00");
    }

    #[test]
    fn time_range_joins_with_dash() {
        assert_eq!(
            time_range(ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 30)),
            "09:00–10:30"
        );
    }

    #[test]
    fn day_time_label_handles_overnight() {
        let day = d(2026, 7, 6);
        // Starts and ends on the same day
        assert_eq!(
            day_time_label(ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0), day, false),
            "09:00–10:00"
        );
        // Starts here, ends tomorrow
        assert_eq!(
            day_time_label(ms(2026, 7, 6, 22, 0), ms(2026, 7, 7, 2, 0), day, false),
            "22:00 →"
        );
        // Started yesterday, ends here
        assert_eq!(
            day_time_label(ms(2026, 7, 5, 22, 0), ms(2026, 7, 6, 2, 0), day, false),
            "→ 02:00"
        );
        // Spans the whole day
        assert_eq!(
            day_time_label(ms(2026, 7, 5, 22, 0), ms(2026, 7, 7, 2, 0), day, false),
            "→"
        );
        // start_only mode
        assert_eq!(
            day_time_label(ms(2026, 7, 6, 9, 0), ms(2026, 7, 6, 10, 0), day, true),
            "09:00"
        );
    }

    #[test]
    fn weekday_short_upper_strips_dots() {
        assert_eq!(weekday_short_upper(Language::En, d(2026, 7, 6)), "MON");
        assert_eq!(weekday_short_upper(Language::De, d(2026, 7, 6)), "MO");
        assert_eq!(weekday_short_upper(Language::De, d(2026, 7, 7)), "DI");
    }

    #[test]
    fn period_title_covers_all_modes() {
        let anchor = d(2026, 7, 15);
        assert_eq!(
            period_title(Language::En, CalendarViewMode::Month, anchor, &[]),
            "July 2026"
        );
        assert_eq!(
            period_title(Language::De, CalendarViewMode::Month, anchor, &[]),
            "Juli 2026"
        );
        assert_eq!(
            period_title(Language::En, CalendarViewMode::Day, anchor, &[]),
            "Wednesday, 15 July 2026"
        );
        let title = |lang, from: NaiveDate| {
            let week = crate::calendar_ui::dates::view_days(CalendarViewMode::Week, from);
            period_title(lang, CalendarViewMode::Week, from, &week)
        };
        assert_eq!(title(Language::En, d(2026, 12, 22)), "21 – 27 Dec 2026");
        assert_eq!(title(Language::De, d(2026, 12, 22)), "21.–27. Dez. 2026");
        assert_eq!(
            title(Language::De, d(2026, 10, 1)),
            "28. Sept. – 4. Okt. 2026"
        );
        assert_eq!(
            title(Language::De, d(2026, 12, 30)),
            "28. Dez. 2026 – 3. Jan. 2027"
        );
    }

    #[test]
    fn week_label_has_locale_prefix() {
        assert_eq!(week_label(Language::En, d(2026, 7, 6)), "W 28");
        assert_eq!(week_label(Language::De, d(2026, 7, 6)), "KW 28");
    }

    #[test]
    fn format_invitation_when_timed() {
        let when = format_invitation_when(
            Some(ms(2026, 7, 6, 14, 0)),
            Some(ms(2026, 7, 6, 15, 30)),
            false,
            None,
            None,
            Language::En,
        );
        assert!(when.contains("14:00"), "has start: {when}");
        assert!(when.contains("15:30"), "has end: {when}");
        assert!(when.contains("Monday"), "has weekday: {when}");
    }

    #[test]
    fn format_invitation_when_all_day() {
        let when = format_invitation_when(
            None,
            None,
            true,
            Some(d(2026, 7, 6)),
            Some(d(2026, 7, 8)),
            Language::En,
        );
        assert!(when.contains("all day"), "has all-day marker: {when}");
        assert!(when.contains("–"), "multi-day range: {when}");
        let single = format_invitation_when(
            None,
            None,
            true,
            Some(d(2026, 7, 6)),
            Some(d(2026, 7, 7)),
            Language::De,
        );
        assert!(single.contains("ganztägig"), "DE all-day: {single}");
        assert!(!single.contains("–"), "single day has no range: {single}");
    }

    #[test]
    fn recurrence_summary_covers_freqs() {
        assert_eq!(
            recurrence_summary(Some("FREQ=DAILY"), Language::En).as_deref(),
            Some("Every day")
        );
        assert_eq!(
            recurrence_summary(Some("FREQ=WEEKLY;BYDAY=MO,WE"), Language::En).as_deref(),
            Some("Every week on Monday, Wednesday")
        );
        assert_eq!(
            recurrence_summary(Some("FREQ=WEEKLY;BYDAY=TU"), Language::De).as_deref(),
            Some("Jede Woche (Dienstag)")
        );
        assert_eq!(
            recurrence_summary(Some("FREQ=MONTHLY;INTERVAL=3"), Language::En).as_deref(),
            Some("Every 3 months")
        );
        assert_eq!(
            recurrence_summary(Some("FREQ=YEARLY;COUNT=5"), Language::De).as_deref(),
            Some("Jedes Jahr, 5×")
        );
        assert_eq!(
            recurrence_summary(Some("FREQ=HOURLY"), Language::En).as_deref(),
            Some("Recurring")
        );
        assert_eq!(recurrence_summary(None, Language::En), None);
    }

    #[test]
    fn meeting_day_parses_recurrence_ids() {
        assert_eq!(meeting_day("2026-10-13", Language::En), "Tue 13 Oct");
        assert_eq!(meeting_day("20261013T120000Z", Language::En), "Tue 13 Oct");
        assert_eq!(meeting_day("not-a-date", Language::En), "not-a-date");
    }

    #[test]
    fn a_broken_weekday_in_a_rule_is_left_out() {
        let text = |days: &str| {
            let rule = format!("FREQ=WEEKLY;BYDAY={days}");
            recurrence_summary(Some(&rule), Language::En)
        };
        assert_eq!(
            text("€,1€,\u{fffd},M,,1MO").as_deref(),
            Some("Every week on Monday")
        );
        assert_eq!(text("€").as_deref(), Some("Every week"));
    }
}
