//! RRULE builder/parser for the representable subset: FREQ (daily/weekly/monthly/yearly),
//! INTERVAL, BYDAY (weekly only, plain weekdays), end via UNTIL or COUNT.
//! Everything else counts as "custom" and is only shown as text — the editor
//! never rewrites it.

use chrono::{Datelike, NaiveDate};

/// Weekday abbreviations in RFC 5545 order (Monday first).
pub const WEEKDAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/// The recurrence frequency.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RecurrenceFreq {
    #[default]
    None,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

impl RecurrenceFreq {
    /// The RRULE `FREQ=` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Daily => "DAILY",
            Self::Weekly => "WEEKLY",
            Self::Monthly => "MONTHLY",
            Self::Yearly => "YEARLY",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "DAILY" => Some(Self::Daily),
            "WEEKLY" => Some(Self::Weekly),
            "MONTHLY" => Some(Self::Monthly),
            "YEARLY" => Some(Self::Yearly),
            _ => None,
        }
    }
}

/// How a recurrence ends.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum RecurrenceEnd {
    #[default]
    Never,
    Until(NaiveDate),
    Count(u32),
}

/// The representable recurrence selection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecurrenceSpec {
    pub freq: RecurrenceFreq,
    pub interval: u32,
    /// Weekdays (weekly only), subset of [`WEEKDAYS`].
    pub byday: Vec<String>,
    pub end: RecurrenceEnd,
}

/// The empty recurrence.
pub const NO_RECURRENCE: RecurrenceSpec = RecurrenceSpec {
    freq: RecurrenceFreq::None,
    interval: 1,
    byday: Vec::new(),
    end: RecurrenceEnd::Never,
};

/// Maximum interval/count value.
pub const MAX_INTERVAL: u32 = 999;

/// The result of parsing an RRULE.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedRrule {
    /// Representable in the editor.
    Spec(RecurrenceSpec),
    /// Outside the subset: shown as text and kept unchanged.
    Custom(String),
}

/// Weekday abbreviation of a date (`weekdayOf`).
pub fn weekday_of(date: NaiveDate) -> &'static str {
    WEEKDAYS[date.weekday().num_days_from_monday() as usize]
}

/// RRULE value (without `RRULE:` prefix) from the selection; `None` = no
/// recurrence (`buildRrule`). All-day and floating events use a plain date
/// UNTIL; timed events would convert to a UTC instant — the native port keeps
/// the date form, which the backend accepts for both.
pub fn build_rrule(spec: &RecurrenceSpec) -> Option<String> {
    if spec.freq == RecurrenceFreq::None {
        return None;
    }
    let mut parts = vec![format!("FREQ={}", spec.freq.as_str())];
    let interval = spec.interval.clamp(1, MAX_INTERVAL);
    if interval > 1 {
        parts.push(format!("INTERVAL={interval}"));
    }
    if spec.freq == RecurrenceFreq::Weekly && !spec.byday.is_empty() {
        let sorted: Vec<&str> = WEEKDAYS
            .iter()
            .copied()
            .filter(|d| spec.byday.iter().any(|b| b == d))
            .collect();
        parts.push(format!("BYDAY={}", sorted.join(",")));
    }
    match &spec.end {
        RecurrenceEnd::Until(date) => {
            parts.push(format!("UNTIL={}", date.format("%Y%m%d")));
        }
        RecurrenceEnd::Count(count) => {
            parts.push(format!("COUNT={}", (*count).clamp(1, MAX_INTERVAL)));
        }
        RecurrenceEnd::Never => {}
    }
    Some(parts.join(";"))
}

/// RRULE → selection. Everything outside the subset (BYSETPOS, BYMONTHDAY,
/// BYMONTH, BYDAY with ordinal, WKST ≠ MO, UNTIL+COUNT, …) → `Custom` with the
/// original text (`parseRrule`).
pub fn parse_rrule(rule: Option<&str>) -> ParsedRrule {
    let Some(rule) = rule else {
        return ParsedRrule::Spec(NO_RECURRENCE);
    };
    let text = rule.trim();
    if text.is_empty() {
        return ParsedRrule::Spec(NO_RECURRENCE);
    }
    let text = text
        .strip_prefix("RRULE:")
        .or_else(|| text.strip_prefix("rrule:"))
        .unwrap_or(text);
    let custom = || ParsedRrule::Custom(text.to_owned());

    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for part in text.split(';') {
        let Some(eq) = part.find('=') else {
            return custom();
        };
        if eq == 0 {
            return custom();
        }
        let key = part[..eq].to_uppercase();
        if map.contains_key(&key) {
            return custom();
        }
        map.insert(key, part[eq + 1..].to_owned());
    }
    for key in map.keys() {
        if !["FREQ", "INTERVAL", "BYDAY", "UNTIL", "COUNT", "WKST"].contains(&key.as_str()) {
            return custom();
        }
    }
    let Some(freq) = map
        .get("FREQ")
        .and_then(|f| RecurrenceFreq::parse(&f.to_uppercase()))
    else {
        return custom();
    };
    if map.get("WKST").is_some_and(|w| w.to_uppercase() != "MO") {
        return custom();
    }
    let mut interval = 1u32;
    if let Some(raw) = map.get("INTERVAL") {
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return custom();
        }
        let Ok(n) = raw.parse::<u32>() else {
            return custom();
        };
        if !(1..=MAX_INTERVAL).contains(&n) {
            return custom();
        }
        interval = n;
    }
    let mut byday: Vec<String> = Vec::new();
    if let Some(raw) = map.get("BYDAY") {
        if freq != RecurrenceFreq::Weekly {
            return custom();
        }
        for d in raw.to_uppercase().split(',') {
            if !WEEKDAYS.contains(&d) {
                return custom();
            }
            if !byday.iter().any(|b| b == d) {
                byday.push(d.to_owned());
            }
        }
    }
    if map.contains_key("UNTIL") && map.contains_key("COUNT") {
        return custom();
    }
    let end = if let Some(raw) = map.get("UNTIL") {
        match parse_until(raw) {
            Some(date) => RecurrenceEnd::Until(date),
            None => return custom(),
        }
    } else if let Some(raw) = map.get("COUNT") {
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return custom();
        }
        let Ok(n) = raw.parse::<u32>() else {
            return custom();
        };
        if n < 1 {
            return custom();
        }
        RecurrenceEnd::Count(n)
    } else {
        RecurrenceEnd::Never
    };
    // Sorted into WEEKDAYS order like the renderer.
    let byday: Vec<String> = WEEKDAYS
        .iter()
        .filter(|d| byday.iter().any(|b| b == *d))
        .map(|d| (*d).to_owned())
        .collect();
    ParsedRrule::Spec(RecurrenceSpec {
        freq,
        interval,
        byday,
        end,
    })
}

/// Parse an UNTIL value (`YYYYMMDD` or `YYYYMMDDTHHMMSSZ`) to a date.
fn parse_until(raw: &str) -> Option<NaiveDate> {
    let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return None;
    }
    let year = digits[0..4].parse::<i32>().ok()?;
    let month = digits[4..6].parse::<u32>().ok()?;
    let day = digits[6..8].parse::<u32>().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)
}

// ── Alarms ──────────────────────────────

/// The reminder presets of the editor.
pub const ALARM_PRESETS: [(&str, Option<i64>); 8] = [
    ("none", None),
    ("0", Some(0)),
    ("5", Some(5)),
    ("10", Some(10)),
    ("15", Some(15)),
    ("30", Some(30)),
    ("60", Some(60)),
    ("1440", Some(1440)),
];

/// Which preset describes the alarms; `Custom` = not representable.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AlarmChoice {
    #[default]
    None,
    AtStart,
    Minutes(u32),
    /// Several, absolute, relative to the end, … — kept unchanged.
    Custom,
}

impl AlarmChoice {
    /// The preset id (`"none"`, `"0"`, `"5"`, … or `"custom"`).
    pub fn id(&self) -> String {
        match self {
            Self::None => "none".to_owned(),
            Self::AtStart => "0".to_owned(),
            Self::Minutes(m) => m.to_string(),
            Self::Custom => "custom".to_owned(),
        }
    }

    /// Parse a preset id back.
    pub fn from_id(id: &str) -> Self {
        match id {
            "none" => Self::None,
            "0" => Self::AtStart,
            "custom" => Self::Custom,
            other => other
                .parse::<u32>()
                .map(Self::Minutes)
                .unwrap_or(Self::Custom),
        }
    }
}

/// One alarm of an event (simplified port of `CalendarAlarm`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalendarAlarm {
    pub action: String,
    pub relative_to: String,
    /// Seconds relative to START/END; negative = before.
    pub offset_seconds: i64,
    pub absolute_utc: Option<i64>,
}

/// Which preset describes these alarms (`alarmChoiceOf`).
pub fn alarm_choice_of(alarms: &[CalendarAlarm]) -> AlarmChoice {
    if alarms.is_empty() {
        return AlarmChoice::None;
    }
    if alarms.len() > 1 {
        return AlarmChoice::Custom;
    }
    let a = &alarms[0];
    if a.relative_to != "START" || a.absolute_utc.is_some() || a.action == "EMAIL" {
        return AlarmChoice::Custom;
    }
    if a.offset_seconds > 0 || a.offset_seconds % 60 != 0 {
        return AlarmChoice::Custom;
    }
    let minutes = (-a.offset_seconds / 60) as u32;
    match minutes {
        0 => AlarmChoice::AtStart,
        m if ALARM_PRESETS.iter().any(|(_, p)| *p == Some(m as i64)) => AlarmChoice::Minutes(m),
        _ => AlarmChoice::Custom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    #[test]
    fn no_recurrence_builds_none() {
        assert_eq!(build_rrule(&NO_RECURRENCE), None);
    }

    #[test]
    fn daily_with_interval_builds() {
        let spec = RecurrenceSpec {
            freq: RecurrenceFreq::Daily,
            interval: 3,
            byday: vec![],
            end: RecurrenceEnd::Never,
        };
        assert_eq!(build_rrule(&spec).as_deref(), Some("FREQ=DAILY;INTERVAL=3"));
    }

    #[test]
    fn weekly_with_byday_sorts_weekdays() {
        let spec = RecurrenceSpec {
            freq: RecurrenceFreq::Weekly,
            interval: 1,
            byday: vec!["FR".to_owned(), "MO".to_owned()],
            end: RecurrenceEnd::Never,
        };
        assert_eq!(
            build_rrule(&spec).as_deref(),
            Some("FREQ=WEEKLY;BYDAY=MO,FR")
        );
    }

    #[test]
    fn until_and_count_build() {
        let until = RecurrenceSpec {
            freq: RecurrenceFreq::Monthly,
            interval: 1,
            byday: vec![],
            end: RecurrenceEnd::Until(d(2026, 12, 31)),
        };
        assert_eq!(
            build_rrule(&until).as_deref(),
            Some("FREQ=MONTHLY;UNTIL=20261231")
        );
        let count = RecurrenceSpec {
            freq: RecurrenceFreq::Yearly,
            interval: 1,
            byday: vec![],
            end: RecurrenceEnd::Count(10),
        };
        assert_eq!(build_rrule(&count).as_deref(), Some("FREQ=YEARLY;COUNT=10"));
    }

    #[test]
    fn parse_round_trips_representable_rules() {
        for rule in [
            "FREQ=DAILY",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE,FR",
            "FREQ=MONTHLY;UNTIL=20261231",
            "FREQ=YEARLY;COUNT=5",
        ] {
            let ParsedRrule::Spec(spec) = parse_rrule(Some(rule)) else {
                panic!("{rule} should parse as spec");
            };
            assert_eq!(
                build_rrule(&spec).as_deref(),
                Some(rule),
                "round trip {rule}"
            );
        }
    }

    #[test]
    fn parse_empty_and_missing_is_no_recurrence() {
        assert_eq!(parse_rrule(None), ParsedRrule::Spec(NO_RECURRENCE));
        assert_eq!(parse_rrule(Some("")), ParsedRrule::Spec(NO_RECURRENCE));
        assert_eq!(
            parse_rrule(Some("RRULE:FREQ=DAILY")),
            ParsedRrule::Spec(RecurrenceSpec {
                freq: RecurrenceFreq::Daily,
                interval: 1,
                byday: vec![],
                end: RecurrenceEnd::Never,
            })
        );
    }

    #[test]
    fn parse_custom_rules_stay_custom() {
        for rule in [
            "FREQ=WEEKLY;BYSETPOS=1;BYDAY=MO",
            "FREQ=MONTHLY;BYMONTHDAY=15",
            "FREQ=WEEKLY;WKST=SU",
            "FREQ=DAILY;UNTIL=20261231;COUNT=5",
            "FREQ=HOURLY",
            "FREQ=WEEKLY;BYDAY=1MO",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;INTERVAL=1000",
            "FREQ=DAILY;X-UNKNOWN=1",
        ] {
            assert!(
                matches!(parse_rrule(Some(rule)), ParsedRrule::Custom(_)),
                "{rule} should be custom"
            );
        }
    }

    #[test]
    fn weekday_of_maps_monday_first() {
        assert_eq!(weekday_of(d(2026, 7, 6)), "MO"); // Monday
        assert_eq!(weekday_of(d(2026, 7, 12)), "SU"); // Sunday
    }

    #[test]
    fn alarm_choice_detects_presets_and_custom() {
        assert_eq!(alarm_choice_of(&[]), AlarmChoice::None);
        let at_start = CalendarAlarm {
            action: "DISPLAY".to_owned(),
            relative_to: "START".to_owned(),
            offset_seconds: 0,
            absolute_utc: None,
        };
        assert_eq!(alarm_choice_of(&[at_start]), AlarmChoice::AtStart);
        let five_before = CalendarAlarm {
            action: "DISPLAY".to_owned(),
            relative_to: "START".to_owned(),
            offset_seconds: -300,
            absolute_utc: None,
        };
        assert_eq!(alarm_choice_of(&[five_before]), AlarmChoice::Minutes(5));
        let odd = CalendarAlarm {
            action: "DISPLAY".to_owned(),
            relative_to: "START".to_owned(),
            offset_seconds: -90,
            absolute_utc: None,
        };
        assert_eq!(alarm_choice_of(&[odd]), AlarmChoice::Custom);
        let email = CalendarAlarm {
            action: "EMAIL".to_owned(),
            relative_to: "START".to_owned(),
            offset_seconds: -300,
            absolute_utc: None,
        };
        assert_eq!(alarm_choice_of(&[email]), AlarmChoice::Custom);
    }

    #[test]
    fn alarm_choice_id_round_trips() {
        for id in ["none", "0", "5", "15", "1440", "custom"] {
            assert_eq!(AlarmChoice::from_id(id).id(), id);
        }
    }
}
