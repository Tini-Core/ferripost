//! Date/time formatting helpers
//! (`mastheadDate`, `rowTime`, `messageTime`, `dueLabel`). Like the
//! originals they format in the machine's local timezone; the locale name
//! tables below reproduce the CLDR patterns the renderer got from
//! `toLocaleDateString` for `de-DE` and `en-GB`.

use crate::Language;
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Timelike, Weekday};
use std::sync::LazyLock;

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
const DE_WEEKDAY_SHORT: [&str; 7] = ["Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa.", "So."];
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
// CLDR de short months keep the dot except for Mai/Juni/Juli/Oktober/Dezember…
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

fn weekday_short(lang: Language, weekday: Weekday) -> &'static str {
    let i = weekday.num_days_from_monday() as usize;
    match lang {
        Language::De => DE_WEEKDAY_SHORT[i],
        Language::En => EN_WEEKDAY_SHORT[i],
    }
}

/// A weekday that stands alone: "Mon" / "Mo". German puts the dot only where
/// a date follows.
fn weekday_alone(lang: Language, weekday: Weekday) -> String {
    weekday_short(lang, weekday)
        .trim_end_matches('.')
        .to_owned()
}

fn weekday_long(lang: Language, weekday: Weekday) -> &'static str {
    let i = weekday.num_days_from_monday() as usize;
    match lang {
        Language::De => DE_WEEKDAY_LONG[i],
        Language::En => EN_WEEKDAY_LONG[i],
    }
}

fn month_short(lang: Language, month: u32) -> &'static str {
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

/// "Monday 5 January 2026" / "Montag, 5. Januar 2026".
pub fn format_full_date(lang: Language, day: NaiveDate) -> String {
    let weekday = weekday_long(lang, day.weekday());
    let date = format_long_date(lang, day);
    match lang {
        Language::En => format!("{weekday} {date}"),
        Language::De => format!("{weekday}, {date}"),
    }
}

/// "5 January 2026" / "5. Januar 2026".
pub fn format_long_date(lang: Language, day: NaiveDate) -> String {
    let month = month_long(lang, day.month());
    match lang {
        Language::En => format!("{} {month} {}", day.day(), day.year()),
        Language::De => format!("{}. {month} {}", day.day(), day.year()),
    }
}

/// "Mon, 5 Jan" / "Mo., 5. Jan."
pub fn format_short_day(lang: Language, day: NaiveDate) -> String {
    let weekday = weekday_short(lang, day.weekday());
    let month = month_short(lang, day.month());
    match lang {
        Language::En => format!("{weekday}, {} {month}", day.day()),
        Language::De => format!("{weekday}, {}. {month}", day.day()),
    }
}

/// Name of a weekday, counted from Monday = 0.
pub fn weekday_name(lang: Language, from_monday: u8) -> &'static str {
    weekday_long(
        lang,
        Weekday::try_from(from_monday % 7).unwrap_or(Weekday::Mon),
    )
}

/// `HH:MM` on the 24-hour clock, zero-padded — what both locales produce for
/// `{ hour: '2-digit', minute: '2-digit' }`.
fn hhmm<Tz: TimeZone>(d: &DateTime<Tz>) -> String {
    format!("{:02}:{:02}", d.hour(), d.minute())
}

fn local(ts_ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ts_ms).single()
}

/// Relative time for list rows: "09:41" today, the weekday within six days,
/// otherwise "7 Jul" / "7. Juli". Missing or epoch-zero timestamps stay empty.
pub fn format_row_time(lang: Language, ts_ms: Option<i64>, now: DateTime<Local>) -> String {
    let Some(ts) = ts_ms.filter(|&t| t != 0) else {
        return String::new();
    };
    let Some(d) = local(ts) else {
        return String::new();
    };
    if d.date_naive() == now.date_naive() {
        return hhmm(&d);
    }
    if now.timestamp_millis() - ts < 6 * 86_400_000 {
        return weekday_alone(lang, d.weekday());
    }
    match lang {
        Language::En => format!("{} {}", d.day(), month_short(lang, d.month())),
        Language::De => format!("{}. {}", d.day(), month_short(lang, d.month())),
    }
}

/// When a message arrived, for its header: "Today at 14:05", "Yesterday at
/// 03:57", "Tuesday at 09:12", then the date ("12 Dec 2026 at 09:12").
pub fn format_message_time(lang: Language, ts_ms: Option<i64>, now: DateTime<Local>) -> String {
    let Some(ts) = ts_ms.filter(|&t| t != 0) else {
        return String::new();
    };
    let Some(d) = local(ts) else {
        return String::new();
    };
    let time = hhmm(&d);
    let de = lang == Language::De;
    let at = if de { " um " } else { " at " };
    let days_ago = (now.date_naive() - d.date_naive()).num_days();
    match days_ago {
        0 => format!("{}{at}{time}", if de { "Heute" } else { "Today" }),
        1 => format!("{}{at}{time}", if de { "Gestern" } else { "Yesterday" }),
        2..=6 => format!("{}{at}{time}", weekday_long(lang, d.weekday())),
        _ => {
            let date = match lang {
                Language::En => {
                    format!("{} {} {}", d.day(), month_short(lang, d.month()), d.year())
                }
                Language::De => {
                    format!("{}. {} {}", d.day(), month_short(lang, d.month()), d.year())
                }
            };
            format!("{date}{at}{time}")
        }
    }
}

/// When a snoozed mail returns or returned: "18:00" today, "tomorrow 08:00",
/// "Mon 08:00" within six days, otherwise with the date.
pub fn format_wake_time(lang: Language, ts_ms: i64, now: DateTime<Local>) -> String {
    let Some(at) = local(ts_ms) else {
        return String::new();
    };
    let time = hhmm(&at);
    let de = lang == Language::De;
    match (at.date_naive() - now.date_naive()).num_days() {
        0 => time,
        1 => format!("{} {time}", if de { "morgen" } else { "tomorrow" }),
        -1 => format!("{} {time}", if de { "gestern" } else { "yesterday" }),
        -6..=6 => format!("{} {time}", weekday_alone(lang, at.weekday())),
        _ => {
            let (day, month) = (at.day(), month_short(lang, at.month()));
            let date = if de {
                format!("{day}. {month}")
            } else {
                format!("{day} {month}")
            };
            if at.year() == now.year() {
                format!("{date} {time}")
            } else {
                format!("{date} {} {time}", at.year())
            }
        }
    }
}

/// How a due date relates to today.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DueWhen {
    /// Overdue.
    Past,
    /// Today or tomorrow.
    Soon,
    /// Later (or not a date at all).
    Later,
}

/// A due date in words, plus its relation to today.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DueLabel {
    pub text: String,
    pub when: DueWhen,
}

static ISO_DATE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$").expect("valid ISO date regex")
});

/// Due date in words: "Today", "Tomorrow", "Wed", "16 Dec" (with the year when
/// it differs). Text that is not an ISO date — or an impossible one — is
/// shown as it is (the renderer rolled invalid dates over; refusing them is
/// the hardened behaviour).
pub fn due_label(lang: Language, due: &str, now: DateTime<Local>) -> DueLabel {
    let as_is = || DueLabel {
        text: due.to_owned(),
        when: DueWhen::Later,
    };
    let Some(caps) = ISO_DATE.captures(due) else {
        return as_is();
    };
    let (Ok(year), Ok(month), Ok(day)) = (
        caps[1].parse::<i32>(),
        caps[2].parse::<u32>(),
        caps[3].parse::<u32>(),
    ) else {
        return as_is();
    };
    let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
        return as_is();
    };
    let de = lang == Language::De;
    let days = (date - now.date_naive()).num_days();
    match days {
        0 => DueLabel {
            text: if de { "Heute" } else { "Today" }.to_owned(),
            when: DueWhen::Soon,
        },
        1 => DueLabel {
            text: if de { "Morgen" } else { "Tomorrow" }.to_owned(),
            when: DueWhen::Soon,
        },
        -1 => DueLabel {
            text: if de { "Gestern" } else { "Yesterday" }.to_owned(),
            when: DueWhen::Past,
        },
        _ => {
            let when = if days < 0 {
                DueWhen::Past
            } else {
                DueWhen::Later
            };
            if (2..7).contains(&days) {
                return DueLabel {
                    text: weekday_alone(lang, date.weekday()),
                    when,
                };
            }
            let same_year = date.year() == now.year();
            let text = match (lang, same_year) {
                (Language::En, true) => {
                    format!("{} {}", date.day(), month_short(lang, date.month()))
                }
                (Language::En, false) => format!(
                    "{} {} {}",
                    date.day(),
                    month_short(lang, date.month()),
                    date.year()
                ),
                (Language::De, true) => {
                    format!("{}. {}", date.day(), month_short(lang, date.month()))
                }
                (Language::De, false) => format!(
                    "{}. {} {}",
                    date.day(),
                    month_short(lang, date.month()),
                    date.year()
                ),
            };
            DueLabel { text, when }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .expect("valid local time")
    }

    #[test]
    fn row_time_switches_between_time_weekday_and_date() {
        let now = at(2026, 7, 7, 12, 0);
        let today = at(2026, 7, 7, 9, 41);
        assert_eq!(
            format_row_time(Language::En, Some(today.timestamp_millis()), now),
            "09:41"
        );
        let three_days_ago = at(2026, 7, 4, 9, 41); // Saturday
        assert_eq!(
            format_row_time(Language::En, Some(three_days_ago.timestamp_millis()), now),
            "Sat"
        );
        assert_eq!(
            format_row_time(Language::De, Some(three_days_ago.timestamp_millis()), now),
            "Sa"
        );
        let last_month = at(2026, 6, 7, 9, 41);
        assert_eq!(
            format_row_time(Language::En, Some(last_month.timestamp_millis()), now),
            "7 Jun"
        );
        assert_eq!(
            format_row_time(Language::De, Some(last_month.timestamp_millis()), now),
            "7. Juni"
        );
        assert_eq!(format_row_time(Language::En, None, now), "");
        assert_eq!(format_row_time(Language::En, Some(0), now), "");
    }

    #[test]
    fn message_time_covers_today_yesterday_weekday_and_date() {
        let now = at(2026, 7, 7, 12, 0); // Tuesday
        let today = at(2026, 7, 7, 14, 5);
        assert_eq!(
            format_message_time(Language::En, Some(today.timestamp_millis()), now),
            "Today at 14:05"
        );
        assert_eq!(
            format_message_time(Language::De, Some(today.timestamp_millis()), now),
            "Heute um 14:05"
        );
        let yesterday = at(2026, 7, 6, 3, 57);
        assert_eq!(
            format_message_time(Language::En, Some(yesterday.timestamp_millis()), now),
            "Yesterday at 03:57"
        );
        let friday = at(2026, 7, 3, 9, 12);
        assert_eq!(
            format_message_time(Language::En, Some(friday.timestamp_millis()), now),
            "Friday at 09:12"
        );
        assert_eq!(
            format_message_time(Language::De, Some(friday.timestamp_millis()), now),
            "Freitag um 09:12"
        );
        let old = at(2025, 12, 12, 9, 12);
        assert_eq!(
            format_message_time(Language::En, Some(old.timestamp_millis()), now),
            "12 Dec 2025 at 09:12"
        );
        assert_eq!(
            format_message_time(Language::De, Some(old.timestamp_millis()), now),
            "12. Dez. 2025 um 09:12"
        );
    }

    #[test]
    fn due_label_covers_all_branches() {
        let now = at(2026, 7, 7, 12, 0); // Tuesday
        let label = |due: &str| due_label(Language::En, due, now);
        assert_eq!(
            label("2026-07-07"),
            DueLabel {
                text: "Today".to_owned(),
                when: DueWhen::Soon
            }
        );
        assert_eq!(label("2026-07-08").text, "Tomorrow");
        assert_eq!(label("2026-07-06").when, DueWhen::Past);
        assert_eq!(label("2026-07-06").text, "Yesterday");
        assert_eq!(label("2026-07-09").text, "Thu");
        assert_eq!(label("2026-07-09").when, DueWhen::Later);
        assert_eq!(label("2026-07-20").text, "20 Jul");
        assert_eq!(label("2027-07-20").text, "20 Jul 2027");
        assert_eq!(label("2026-07-01").when, DueWhen::Past);
        // Not a date, or an impossible date: shown as-is.
        assert_eq!(
            label("next week"),
            DueLabel {
                text: "next week".to_owned(),
                when: DueWhen::Later
            }
        );
        assert_eq!(label("2026-13-40").text, "2026-13-40");
        let de = due_label(Language::De, "2026-07-08", now);
        assert_eq!(de.text, "Morgen");
        assert_eq!(due_label(Language::De, "2026-07-09", now).text, "Do");
    }
}
