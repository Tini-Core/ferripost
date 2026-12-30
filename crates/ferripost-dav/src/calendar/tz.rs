//! Time zone layer: IANA TZDB via `jiff`, Windows→IANA mapping, wall-clock
//! arithmetic that is DST-safe.
//!
//! All recurrence expansion uses wall time + zone so that DST transitions
//! come out right (RFC 5545 §3.3.5: ambiguous times take the first instant,
//! non-existent ones use the offset before the transition).

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

/// The names of all known time zones.
pub fn time_zone_names() -> Vec<String> {
    jiff::tz::db()
        .available()
        .map(|name| name.to_string())
        .collect()
}

/// A wall-clock time (no zone attached).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Wall {
    pub y: i16,
    pub m: i8,
    pub d: i8,
    pub h: i8,
    pub mi: i8,
    pub s: i8,
}

impl Wall {
    pub fn new(y: i16, m: i8, d: i8, h: i8, mi: i8, s: i8) -> Self {
        Self { y, m, d, h, mi, s }
    }

    pub fn date(y: i16, m: i8, d: i8) -> Self {
        Self {
            y,
            m,
            d,
            h: 0,
            mi: 0,
            s: 0,
        }
    }

    pub fn to_datetime(self) -> Option<DateTime> {
        Date::new(self.y, self.m, self.d)
            .ok()?
            .to_datetime(Time::new(self.h, self.mi, self.s, 0).ok()?)
            .into()
    }

    /// Wall time interpreted as UTC → Unix milliseconds.
    pub fn as_utc_ms(self) -> i64 {
        let Some(dt) = self.to_datetime() else {
            return 0;
        };
        dt.to_zoned(TimeZone::UTC)
            .ok()
            .map(|z| z.timestamp().as_millisecond())
            .unwrap_or(0)
    }

    pub fn to_date_string(self) -> String {
        format!("{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }

    pub fn to_iso_string(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.y, self.m, self.d, self.h, self.mi, self.s
        )
    }
}

/// Parse `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SS` into a [`Wall`].
pub fn parse_wall_iso(value: &str) -> Option<Wall> {
    let (date_part, time_part) = match value.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (value, None),
    };
    let mut dparts = date_part.split('-');
    let y = dparts.next()?.parse::<i16>().ok()?;
    let m = dparts.next()?.parse::<i8>().ok()?;
    let d = dparts.next()?.parse::<i8>().ok()?;
    if dparts.next().is_some() {
        return None;
    }
    let (h, mi, s) = match time_part {
        Some(t) => {
            let mut tparts = t.split(':');
            let h = tparts.next()?.parse::<i8>().ok()?;
            let mi = tparts.next().unwrap_or("0").parse::<i8>().ok()?;
            let s = tparts.next().unwrap_or("0").parse::<i8>().ok()?;
            (h, mi, s)
        }
        None => (0, 0, 0),
    };
    Some(Wall::new(y, m, d, h, mi, s))
}

/// A resolved time zone: IANA name + offset arithmetic.
#[derive(Debug, Clone)]
pub struct Zone {
    pub id: String,
    tz: TimeZone,
}

impl Zone {
    pub fn utc() -> Self {
        Self {
            id: "UTC".to_owned(),
            tz: TimeZone::UTC,
        }
    }

    /// The zone of this computer.
    pub fn system() -> Self {
        let tz = TimeZone::system();
        Self {
            id: tz.iana_name().unwrap_or("UTC").to_owned(),
            tz,
        }
    }

    pub fn iana(tzid: &str) -> Option<Self> {
        let tz = TimeZone::get(tzid).ok()?;
        Some(Self {
            id: tzid.to_owned(),
            tz,
        })
    }

    /// Wall time → UTC milliseconds. Ambiguous times (autumn) take the
    /// first instant; non-existent ones (spring gap) use the offset before
    /// the transition (RFC 5545 §3.3.5) — this is `jiff`'s default
    /// `Disambiguation::Compatible` behaviour.
    pub fn wall_to_utc_ms(&self, w: Wall) -> i64 {
        let Some(dt) = w.to_datetime() else {
            return w.as_utc_ms();
        };
        dt.to_zoned(self.tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond())
            .unwrap_or_else(|| w.as_utc_ms())
    }

    /// UTC milliseconds → wall time in this zone.
    pub fn utc_to_wall(&self, ms: i64) -> Wall {
        let ts = Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH);
        let zoned = Zoned::new(ts, self.tz.clone());
        let dt = zoned.datetime();
        Wall {
            y: dt.year(),
            m: dt.month(),
            d: dt.day(),
            h: dt.hour(),
            mi: dt.minute(),
            s: dt.second(),
        }
    }

    /// Short name of the zone at `utc_ms` for the reader: European zones by
    /// their name, all others by their offset ("GMT-5"), which is what
    /// readers in Germany and Britain are used to.
    pub fn short_name(&self, lang: ferripost_core::Language, utc_ms: i64) -> String {
        if self.id == "UTC" {
            return "UTC".to_owned();
        }
        let german = lang == ferripost_core::Language::De;
        let ts = Timestamp::from_millisecond(utc_ms).unwrap_or(Timestamp::UNIX_EPOCH);
        let info = self.tz.to_offset_info(ts);
        let known = match info.abbreviation() {
            "GMT" => Some("GMT"),
            "BST" if !german => Some("BST"),
            "CET" => Some(if german { "MEZ" } else { "CET" }),
            "CEST" => Some(if german { "MESZ" } else { "CEST" }),
            "EET" => Some(if german { "OEZ" } else { "EET" }),
            "EEST" => Some(if german { "OESZ" } else { "EEST" }),
            "WET" => Some(if german { "WEZ" } else { "WET" }),
            "WEST" => Some(if german { "WESZ" } else { "WEST" }),
            _ => None,
        };
        if let Some(name) = known {
            return name.to_owned();
        }
        let minutes = info.offset().seconds() / 60;
        let sign = if minutes < 0 { '-' } else { '+' };
        match (minutes.abs() / 60, minutes.abs() % 60) {
            (0, 0) => "GMT".to_owned(),
            (hours, 0) => format!("GMT{sign}{hours}"),
            (hours, rest) => format!("GMT{sign}{hours}:{rest:02}"),
        }
    }

    /// Offset (ms, positive = east of UTC) of the zone at `utc_ms`.
    pub fn offset_at_ms(&self, utc_ms: i64) -> i64 {
        let wall = self.utc_to_wall(utc_ms);
        wall.as_utc_ms() - utc_ms
    }
}

/// Windows and Exchange time zone names with their IANA names, from the
/// Unicode CLDR (`windowsZones`, territory 001).
pub const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Alberta Standard Time", "America/Edmonton"),
    ("Aleutian Standard Time", "America/Adak"),
    ("Altai Standard Time", "Asia/Barnaul"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Argentina Standard Time", "America/Buenos_Aires"),
    ("Astrakhan Standard Time", "Europe/Astrakhan"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Aus Central W. Standard Time", "Australia/Eucla"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Bahia Standard Time", "America/Bahia"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("Bougainville Standard Time", "Pacific/Bougainville"),
    ("British Columbia Standard Time", "America/Vancouver"),
    ("Canada Central Standard Time", "America/Regina"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    ("Caucasus Standard Time", "Asia/Yerevan"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Central Asia Standard Time", "Asia/Bishkek"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("Central Pacific Standard Time", "Pacific/Guadalcanal"),
    ("Central Standard Time", "America/Chicago"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Chatham Islands Standard Time", "Pacific/Chatham"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Cuba Standard Time", "America/Havana"),
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Easter Island Standard Time", "Pacific/Easter"),
    ("Eastern Standard Time", "America/New_York"),
    ("Eastern Standard Time (Mexico)", "America/Cancun"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("FLE Standard Time", "Europe/Kiev"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("GMT Standard Time", "Europe/London"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Greenland Standard Time", "America/Godthab"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Haiti Standard Time", "America/Port-au-Prince"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("India Standard Time", "Asia/Kolkata"),
    ("Iran Standard Time", "Asia/Tehran"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("Libya Standard Time", "Africa/Tripoli"),
    ("Line Islands Standard Time", "Pacific/Kiritimati"),
    ("Lord Howe Standard Time", "Australia/Lord_Howe"),
    ("Magadan Standard Time", "Asia/Magadan"),
    ("Magallanes Standard Time", "America/Punta_Arenas"),
    ("Manitoba Standard Time", "America/Winnipeg"),
    ("Marquesas Standard Time", "Pacific/Marquesas"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("Mountain Standard Time", "America/Denver"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("Myanmar Standard Time", "Asia/Rangoon"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("Nepal Standard Time", "Asia/Katmandu"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("Norfolk Standard Time", "Pacific/Norfolk"),
    ("North Asia East Standard Time", "Asia/Irkutsk"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("North Korea Standard Time", "Asia/Pyongyang"),
    ("Omsk Standard Time", "Asia/Omsk"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Qyzylorda Standard Time", "Asia/Qyzylorda"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Russia Time Zone 10", "Asia/Srednekolymsk"),
    ("Russia Time Zone 11", "Asia/Kamchatka"),
    ("Russia Time Zone 3", "Europe/Samara"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("Saint Pierre Standard Time", "America/Miquelon"),
    ("Sakhalin Standard Time", "Asia/Sakhalin"),
    ("Samoa Standard Time", "Pacific/Apia"),
    ("Sao Tome Standard Time", "Africa/Sao_Tome"),
    ("Saratov Standard Time", "Europe/Saratov"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("South Sudan Standard Time", "Africa/Juba"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Sudan Standard Time", "Africa/Khartoum"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Tocantins Standard Time", "America/Araguaina"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Tomsk Standard Time", "Asia/Tomsk"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("Transbaikal Standard Time", "Asia/Chita"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Turks And Caicos Standard Time", "America/Grand_Turk"),
    ("US Eastern Standard Time", "America/Indianapolis"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("UTC", "UTC"),
    ("UTC+12", "Etc/GMT-12"),
    ("UTC+13", "Etc/GMT-13"),
    ("UTC-02", "Etc/GMT+2"),
    ("UTC-08", "Etc/GMT+8"),
    ("UTC-09", "Etc/GMT+9"),
    ("UTC-11", "Etc/GMT+11"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("Volgograd Standard Time", "Europe/Volgograd"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("W. Mongolia Standard Time", "Asia/Hovd"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("West Bank Standard Time", "Asia/Hebron"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    ("Yukon Standard Time", "America/Whitehorse"),
];

pub fn windows_to_iana(tzid: &str) -> Option<&'static str> {
    WINDOWS_ZONES
        .iter()
        .find(|(w, _)| *w == tzid)
        .map(|(_, iana)| *iana)
}

/// True when `tzid` is a valid IANA zone name (`Region/City` or `UTC`).
pub fn is_valid_iana(tzid: &str) -> bool {
    if tzid == "UTC" {
        return true;
    }
    // Require Region/City shape; reject bare offsets and POSIX strings.
    let valid_shape = {
        let mut parts = tzid.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(a), Some(b), None) => {
                !a.is_empty()
                    && !b.is_empty()
                    && a.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
                    && b.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c))
            }
            (Some(a), Some(b), Some(c)) if parts.next().is_none() => {
                !a.is_empty()
                    && !b.is_empty()
                    && !c.is_empty()
                    && a.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
            }
            _ => false,
        }
    };
    valid_shape && TimeZone::get(tzid).is_ok()
}

/// Find the zone a TZID names: UTC, an IANA name, a Windows zone name, or an
/// IANA name behind a path prefix. `None` if none of these applies.
pub fn find_zone(tzid: &str) -> Option<Zone> {
    if tzid.eq_ignore_ascii_case("UTC") || tzid == "Z" {
        return Some(Zone::utc());
    }
    if is_valid_iana(tzid) {
        return Zone::iana(tzid);
    }
    if let Some(iana) = windows_to_iana(tzid) {
        return Zone::iana(iana);
    }
    if let Some(rule) = super::vtimezone::zone_rule(tzid) {
        return Some(Zone {
            id: super::vtimezone::zone_name(tzid).to_owned(),
            tz: TimeZone::posix(rule).ok()?,
        });
    }
    // Path prefixes like /freeassociation.sourceforge.net/Europe/Berlin
    let segs: Vec<&str> = tzid.split('/').collect();
    for n in (1..=2).rev() {
        if segs.len() >= n {
            let tail = segs[segs.len() - n..].join("/");
            if is_valid_iana(&tail) {
                return Zone::iana(&tail);
            }
        }
    }
    None
}

/// Resolve a TZID to a zone. A time without one, or with a name nobody knows,
/// is meant in the zone of this computer.
pub fn resolve_zone(tzid: Option<&str>) -> Zone {
    tzid.and_then(find_zone).unwrap_or_else(Zone::system)
}

pub const DAY_MS: i64 = 24 * 3600 * 1000;

/// Format a Unix-ms timestamp as an RFC 5545 UTC date-time (`YYYYMMDDTHHMMSSZ`).
pub fn format_utc_ics(ms: i64) -> String {
    let ts = Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let zoned = Zoned::new(ts, TimeZone::UTC);
    let dt = zoned.datetime();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

/// Parse an RFC 5545 date or date-time value.
/// Returns (wall, is_date, is_utc).
pub fn parse_ics_datetime(value: &str) -> Option<(Wall, bool, bool)> {
    let v = value.trim();
    if v.len() == 8 && v.chars().all(|c| c.is_ascii_digit()) {
        // DATE: YYYYMMDD
        let y = v[0..4].parse::<i16>().ok()?;
        let m = v[4..6].parse::<i8>().ok()?;
        let d = v[6..8].parse::<i8>().ok()?;
        return Some((Wall::date(y, m, d), true, false));
    }
    let (datetime, is_utc) = match v.strip_suffix('Z') {
        Some(rest) => (rest, true),
        None => (v, false),
    };
    if datetime.len() != 15 || !datetime.chars().all(|c| c.is_ascii_digit() || c == 'T') {
        return None;
    }
    let y = datetime[0..4].parse::<i16>().ok()?;
    let mo = datetime[4..6].parse::<i8>().ok()?;
    let d = datetime[6..8].parse::<i8>().ok()?;
    let h = datetime[9..11].parse::<i8>().ok()?;
    let mi = datetime[11..13].parse::<i8>().ok()?;
    let s = datetime[13..15].parse::<i8>().ok()?;
    Some((Wall::new(y, mo, d, h, mi, s), false, is_utc))
}

/// Parse an RFC 5545 duration (`P15D`, `PT1H30M`, `-PT15M`, `P1W`).
pub fn parse_ics_duration(value: &str) -> Option<i64> {
    let v = value.trim();
    let (sign, rest) = match v.strip_prefix('-') {
        Some(r) => (-1i64, r),
        None => match v.strip_prefix('+') {
            Some(r) => (1i64, r),
            None => (1i64, v),
        },
    };
    let rest = rest.strip_prefix('P')?;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };
    let mut total_seconds: i64 = 0;
    total_seconds += parse_duration_part(date_part, &[('W', 7 * 86400), ('D', 86400)])?;
    if let Some(t) = time_part {
        total_seconds += parse_duration_part(t, &[('H', 3600), ('M', 60), ('S', 1)])?;
    }
    Some(sign * total_seconds)
}

fn parse_duration_part(part: &str, units: &[(char, i64)]) -> Option<i64> {
    if part.is_empty() {
        return Some(0);
    }
    let mut total: i64 = 0;
    let mut num = String::new();
    for c in part.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else if let Some((_, secs)) = units.iter().find(|(u, _)| *u == c) {
            let n = num.parse::<i64>().ok()?;
            total += n * secs;
            num.clear();
        } else {
            return None;
        }
    }
    if !num.is_empty() {
        return None;
    }
    Some(total)
}

/// Add days to a wall date (calendar arithmetic, DST-safe).
pub fn add_days(w: Wall, days: i64) -> Wall {
    let Some(date) = Date::new(w.y, w.m, w.d).ok() else {
        return w;
    };
    let span = jiff::Span::new().days(days);
    let Ok(new_date) = date.checked_add(span) else {
        return w;
    };
    Wall {
        y: new_date.year(),
        m: new_date.month(),
        d: new_date.day(),
        ..w
    }
}

/// Day of week: 0 = Monday … 6 = Sunday (ISO 8601).
pub fn day_of_week(w: Wall) -> Option<u8> {
    let date = Date::new(w.y, w.m, w.d).ok()?;
    u8::try_from(date.weekday().to_monday_zero_offset()).ok()
}

/// Days in the given month.
pub fn days_in_month(y: i16, m: i8) -> i8 {
    let Ok(date) = Date::new(y, m, 1) else {
        return 28;
    };
    date.days_in_month()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_utc_roundtrip() {
        let w = Wall::new(2027, 6, 25, 10, 0, 0);
        let ms = w.as_utc_ms();
        let zone = Zone::utc();
        assert_eq!(zone.utc_to_wall(ms), w);
    }

    #[test]
    fn weeks_start_on_monday_as_day_zero() {
        // 2027-06-21 is a Monday.
        for day in 0..7u8 {
            let date = add_days(Wall::date(2027, 6, 21), i64::from(day));
            assert_eq!(day_of_week(date), Some(day));
        }
    }

    #[test]
    fn berlin_dst_wall_to_utc() {
        let zone = Zone::iana("Europe/Berlin").expect("berlin");
        // Summer: CEST = UTC+2
        let summer = Wall::new(2027, 6, 25, 10, 0, 0);
        let ms = zone.wall_to_utc_ms(summer);
        assert_eq!(zone.utc_to_wall(ms), summer);
        assert_eq!(zone.offset_at_ms(ms), 2 * 3600 * 1000);
        // Winter: CET = UTC+1
        let winter = Wall::new(2027, 1, 15, 10, 0, 0);
        let ms_w = zone.wall_to_utc_ms(winter);
        assert_eq!(zone.offset_at_ms(ms_w), 3600 * 1000);
    }

    #[test]
    fn new_york_dst() {
        let zone = Zone::iana("America/New_York").expect("ny");
        let summer = Wall::new(2027, 7, 15, 9, 0, 0);
        let ms = zone.wall_to_utc_ms(summer);
        assert_eq!(zone.offset_at_ms(ms), -4 * 3600 * 1000);
        let winter = Wall::new(2027, 1, 15, 9, 0, 0);
        let ms_w = zone.wall_to_utc_ms(winter);
        assert_eq!(zone.offset_at_ms(ms_w), -5 * 3600 * 1000);
    }

    #[test]
    fn windows_zone_mapping() {
        assert_eq!(
            windows_to_iana("W. Europe Standard Time"),
            Some("Europe/Berlin")
        );
        assert_eq!(
            windows_to_iana("Eastern Standard Time"),
            Some("America/New_York")
        );
        for (windows, iana) in WINDOWS_ZONES {
            assert!(find_zone(iana).is_some(), "{windows}: {iana}");
        }
    }

    #[test]
    fn find_zone_fallbacks() {
        assert!(find_zone("UTC").is_some());
        assert!(find_zone("Europe/Berlin").is_some());
        assert!(find_zone("W. Europe Standard Time").is_some());
        assert!(find_zone("/freeassociation.sourceforge.net/Europe/Berlin").is_some());
        assert!(find_zone("Nonexistent/Zone").is_none());
    }

    #[test]
    fn parse_ics_datetimes() {
        let (w, is_date, is_utc) = parse_ics_datetime("20270625T100000Z").expect("parse");
        assert!(!is_date && is_utc);
        assert_eq!(w, Wall::new(2027, 6, 25, 10, 0, 0));
        let (w2, is_date2, _) = parse_ics_datetime("20270625").expect("parse date");
        assert!(is_date2);
        assert_eq!(w2, Wall::date(2027, 6, 25));
    }

    #[test]
    fn parse_durations() {
        assert_eq!(parse_ics_duration("PT15M"), Some(900));
        assert_eq!(parse_ics_duration("-PT15M"), Some(-900));
        assert_eq!(parse_ics_duration("P1D"), Some(86400));
        assert_eq!(parse_ics_duration("P1W"), Some(604800));
        assert_eq!(parse_ics_duration("PT1H30M"), Some(5400));
    }

    #[test]
    fn format_utc() {
        let w = Wall::new(2027, 6, 25, 10, 0, 0);
        assert_eq!(format_utc_ics(w.as_utc_ms()), "20270625T100000Z");
    }

    #[test]
    fn add_days_crosses_month() {
        let w = Wall::date(2027, 1, 31);
        let next = add_days(w, 1);
        assert_eq!(next.to_date_string(), "2027-02-01");
    }
}
