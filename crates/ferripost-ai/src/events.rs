//! Event suggestion extraction support.
//!
//! - [`reference_calendar`] injects the next 21 days of the user's calendar
//!   into the extraction prompt so the model can propose free slots.
//! - [`validate_suggestions`] validates model-proposed dates
//!   deterministically: past dates, dates more than 800 days out, and
//!   confidence below 0.5 are stripped. Suggestions are never written to the
//!   calendar automatically — only after a click.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};

/// Days of calendar injected as reference.
pub const REFERENCE_CALENDAR_DAYS: i64 = 21;
/// Furthest acceptable suggestion distance.
pub const MAX_SUGGESTION_DAYS: i64 = 800;
/// Minimum confidence for a suggestion to survive validation.
pub const MIN_CONFIDENCE: f64 = 0.5;

/// One existing calendar event for the reference injection (title optional:
/// free/busy-only callers pass `None` so no titles leak into prompts).
#[derive(Clone, Debug)]
pub struct ReferenceEvent {
    /// Wall time `YYYY-MM-DDTHH:mm:ss` (all-day: `YYYY-MM-DD`).
    pub start_local: String,
    pub end_local: String,
    pub all_day: bool,
    pub title: Option<String>,
}

/// Renders the reference calendar block for the prompt: the next
/// [`REFERENCE_CALENDAR_DAYS`] days, oldest first. Events outside the window
/// are dropped; unparseable rows are skipped, never panicked on.
pub fn reference_calendar(
    events: &[ReferenceEvent],
    now: DateTime<Local>,
    titles_visible: bool,
) -> String {
    let window_end = now + Duration::days(REFERENCE_CALENDAR_DAYS);
    let today = now.date_naive();
    let mut lines: Vec<String> = Vec::new();
    for event in events {
        let Some(start) = parse_event_boundary(&event.start_local, event.all_day, None) else {
            continue;
        };
        let start_date = start.date();
        if start_date < today || start_date > window_end.date_naive() {
            continue;
        }
        let title = if titles_visible {
            event.title.as_deref().unwrap_or("(busy)")
        } else {
            "(busy)"
        };
        let end = if event.end_local.is_empty() {
            event.start_local.clone()
        } else {
            event.end_local.clone()
        };
        lines.push(format!(
            "- {} bis {} {}{}",
            event.start_local,
            end,
            title,
            if event.all_day { " (ganztägig)" } else { "" }
        ));
    }
    if lines.is_empty() {
        return format!("REFERENCE CALENDAR (next {REFERENCE_CALENDAR_DAYS} days): no events");
    }
    lines.sort();
    format!(
        "REFERENCE CALENDAR (next {REFERENCE_CALENDAR_DAYS} days):\n{}",
        lines.join("\n")
    )
}

/// A typed event boundary: either an all-day date or a timed local datetime.
/// Timed events carry an optional IANA timezone; all-day events are pure
/// dates. Comparing full timestamps (not just dates) catches same-day
/// end-before-start inversions.
#[derive(Clone, Debug, PartialEq)]
pub enum EventBoundary {
    AllDay(NaiveDate),
    Timed {
        datetime: NaiveDateTime,
        tzid: Option<String>,
    },
}

impl EventBoundary {
    /// The date portion, for window filtering.
    pub fn date(&self) -> NaiveDate {
        match self {
            Self::AllDay(d) => *d,
            Self::Timed { datetime, .. } => datetime.date(),
        }
    }

    /// Full ordering key: all-day events sort at start-of-day; timed events
    /// by their full datetime. Comparing two boundaries of different kinds
    /// uses the date at 00:00 for the all-day side.
    pub fn sort_key(&self) -> NaiveDateTime {
        match self {
            Self::AllDay(d) => d.and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("midnight")),
            Self::Timed { datetime, .. } => *datetime,
        }
    }
}

/// Parses a raw suggestion boundary string into a typed [`EventBoundary`].
///
/// - `all_day=true` requires strict `YYYY-MM-DD` (date-only syntax).
/// - `all_day=false` requires strict `YYYY-MM-DDTHH:mm:ss` — a timed event
///   can NOT use date-only syntax (that would silently drop the time).
/// - `tzid` is validated as a plausible IANA zone name when present.
pub fn parse_event_boundary(raw: &str, all_day: bool, tzid: Option<&str>) -> Option<EventBoundary> {
    let raw = raw.trim();
    // Validate the timezone hint first: only plausible IANA names pass.
    let tzid = tzid.map(str::trim).filter(|t| !t.is_empty());
    if let Some(tz) = tzid
        && !is_plausible_tzid(tz)
    {
        return None;
    }
    if all_day {
        // All-day: strict date-only. A datetime string is rejected.
        if raw.len() != 10 {
            return None;
        }
        let date = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
        Some(EventBoundary::AllDay(date))
    } else {
        // Timed: strict datetime. Date-only syntax is rejected — a timed
        // event must carry an explicit time.
        if raw.len() != 19 {
            return None;
        }
        let datetime = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S").ok()?;
        Some(EventBoundary::Timed {
            datetime,
            tzid: tzid.map(str::to_owned),
        })
    }
}

/// True for a plausible IANA timezone name (`Area/Location`, optionally with
/// a third segment). Rejects empty segments, leading/trailing dots and
/// characters outside the IANA alphabet.
fn is_plausible_tzid(tz: &str) -> bool {
    if tz.len() > 100 || tz.starts_with('/') || tz.ends_with('/') {
        return false;
    }
    let segments: Vec<&str> = tz.split('/').collect();
    if segments.is_empty() || segments.len() > 3 {
        return false;
    }
    segments.iter().all(|seg| {
        !seg.is_empty()
            && seg.len() <= 32
            && !seg.starts_with('.')
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
    })
}

/// True when a conference link is a valid HTTPS URL (no plain HTTP, no
/// embedded credentials).
pub fn is_valid_conference_link(link: &str) -> bool {
    let Ok(url) = url::Url::parse(link.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.has_host()
}

/// A raw model-proposed event suggestion (untrusted until validated).
#[derive(Clone, Debug)]
pub struct RawSuggestion {
    pub title: String,
    pub start_local: String,
    pub end_local: String,
    pub all_day: bool,
    pub tzid: Option<String>,
    pub location: Option<String>,
    pub link: Option<String>,
    /// "proposed" or "confirmed".
    pub kind: String,
    pub confidence: f64,
}

/// A suggestion that survived [`validate_suggestions`].
#[derive(Clone, Debug, PartialEq)]
pub struct ValidSuggestion {
    pub title: String,
    pub start_local: String,
    pub end_local: String,
    pub all_day: bool,
    pub tzid: Option<String>,
    pub location: Option<String>,
    pub link: Option<String>,
    pub kind: String,
    pub confidence: f64,
}

/// Deterministic validation of model-proposed dates: strips past starts, starts more than [`MAX_SUGGESTION_DAYS`]
/// out, unparseable dates, empty titles and confidence below
/// [`MIN_CONFIDENCE`].
///
/// Full-timestamp ordering: a timed event whose end is before its start —
/// including same-day inversions the old date-only comparison missed — is
/// REJECTED (not silently repaired). Timed events using date-only syntax are
/// rejected. Conference links must be valid HTTPS URLs.
pub fn validate_suggestions(raw: Vec<RawSuggestion>, now: DateTime<Local>) -> Vec<ValidSuggestion> {
    let today = now.date_naive();
    let max_date = today + Duration::days(MAX_SUGGESTION_DAYS);
    let mut out = Vec::new();
    for suggestion in raw {
        if suggestion.confidence < MIN_CONFIDENCE {
            continue;
        }
        let title = suggestion.title.trim();
        if title.is_empty() {
            continue;
        }
        // Conference links must be HTTPS.
        if let Some(link) = &suggestion.link
            && !link.trim().is_empty()
            && !is_valid_conference_link(link)
        {
            continue;
        }
        let Some(start) = parse_event_boundary(
            &suggestion.start_local,
            suggestion.all_day,
            suggestion.tzid.as_deref(),
        ) else {
            continue;
        };
        let start_date = start.date();
        if start_date < today || start_date > max_date {
            continue;
        }
        // The end must parse with the same all-day/timed shape and must not
        // precede the start — compared as FULL timestamps, not just dates.
        let end_raw = if suggestion.end_local.trim().is_empty() {
            suggestion.start_local.clone()
        } else {
            suggestion.end_local.clone()
        };
        let Some(end) =
            parse_event_boundary(&end_raw, suggestion.all_day, suggestion.tzid.as_deref())
        else {
            continue;
        };
        if end.sort_key() < start.sort_key() {
            // End before start (including same-day time inversion): reject.
            continue;
        }
        let kind = if suggestion.kind == "confirmed" {
            "confirmed"
        } else {
            "proposed"
        };
        out.push(ValidSuggestion {
            title: title.to_owned(),
            start_local: suggestion.start_local.clone(),
            end_local: end_raw,
            all_day: suggestion.all_day,
            tzid: suggestion.tzid,
            location: suggestion.location,
            link: suggestion.link,
            kind: kind.to_owned(),
            confidence: suggestion.confidence,
        });
    }
    out
}

/// Free/busy slot for draft scheduling: only start/end are exposed — never
/// titles or attendees.
#[derive(Clone, Debug, PartialEq)]
pub struct FreeBusySlot {
    pub start_local: String,
    pub end_local: String,
}

/// Renders free-time slots for a draft prompt (no titles, no attendees).
pub fn free_busy_block(slots: &[FreeBusySlot]) -> String {
    if slots.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = slots
        .iter()
        .map(|s| format!("- {} bis {}", s.start_local, s.end_local))
        .collect();
    format!(
        "\n\nFreie Zeiten (nur Start/Ende, keine Titel oder Teilnehmer):\n{}",
        lines.join("\n")
    )
}

/// Day-of-week helper for prompt date context.
pub fn weekday_de(date: NaiveDate) -> &'static str {
    match date.weekday() {
        chrono::Weekday::Mon => "Montag",
        chrono::Weekday::Tue => "Dienstag",
        chrono::Weekday::Wed => "Mittwoch",
        chrono::Weekday::Thu => "Donnerstag",
        chrono::Weekday::Fri => "Freitag",
        chrono::Weekday::Sat => "Samstag",
        chrono::Weekday::Sun => "Sonntag",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Local> {
        // Fixed reference: 2026-06-15 12:00 local.
        Local
            .from_local_datetime(
                &NaiveDateTime::parse_from_str("2026-06-15T12:00:00", "%Y-%m-%dT%H:%M:%S")
                    .expect("dt"),
            )
            .single()
            .expect("local")
    }

    use chrono::TimeZone;

    fn suggestion(start: &str, confidence: f64) -> RawSuggestion {
        RawSuggestion {
            title: "Termin".to_owned(),
            start_local: start.to_owned(),
            end_local: start.to_owned(),
            all_day: false,
            tzid: None,
            location: None,
            link: None,
            kind: "proposed".to_owned(),
            confidence,
        }
    }

    #[test]
    fn validation_strips_past_far_and_low_confidence() {
        let raw = vec![
            suggestion("2026-06-14T10:00:00", 0.9), // past
            suggestion("2026-06-20T10:00:00", 0.9), // ok
            suggestion("2029-01-01T10:00:00", 0.9), // > 800 days
            suggestion("2026-06-21T10:00:00", 0.4), // low confidence
            suggestion("nicht ein datum", 0.9),     // unparseable
            RawSuggestion {
                title: "  ".to_owned(),
                ..suggestion("2026-06-22T10:00:00", 0.9)
            }, // empty title
        ];
        let valid = validate_suggestions(raw, now());
        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].start_local, "2026-06-20T10:00:00");
    }

    #[test]
    fn end_before_start_is_rejected() {
        // Same-day time inversion: end 09:00 < start 10:00 on the same day.
        // The old date-only comparison missed this; full timestamps catch it.
        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.end_local = "2026-06-20T09:00:00".to_owned();
        let valid = validate_suggestions(vec![raw], now());
        assert!(
            valid.is_empty(),
            "same-day end-before-start must be rejected"
        );

        // Cross-day end before start is also rejected.
        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.end_local = "2026-06-19T10:00:00".to_owned();
        let valid = validate_suggestions(vec![raw], now());
        assert!(
            valid.is_empty(),
            "cross-day end-before-start must be rejected"
        );
    }

    #[test]
    fn timed_event_rejects_date_only_syntax() {
        // A timed event (all_day=false) with date-only syntax is rejected.
        let raw = suggestion("2026-06-20", 0.9);
        let valid = validate_suggestions(vec![raw], now());
        assert!(
            valid.is_empty(),
            "timed event with date-only syntax must be rejected"
        );
    }

    #[test]
    fn all_day_event_rejects_datetime_syntax() {
        // An all-day event with a datetime string is rejected.
        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.all_day = true;
        let valid = validate_suggestions(vec![raw], now());
        assert!(
            valid.is_empty(),
            "all-day event with datetime syntax must be rejected"
        );
    }

    #[test]
    fn all_day_dates_validate() {
        let mut raw = suggestion("2026-06-20", 0.9);
        raw.all_day = true;
        raw.end_local = "2026-06-21".to_owned();
        let valid = validate_suggestions(vec![raw], now());
        assert_eq!(valid.len(), 1);
        assert!(valid[0].all_day);
    }

    #[test]
    fn invalid_timezone_is_rejected() {
        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.tzid = Some("../etc/passwd".to_owned());
        let valid = validate_suggestions(vec![raw], now());
        assert!(valid.is_empty(), "path traversal tzid must be rejected");

        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.tzid = Some("Europe/Berlin".to_owned());
        let valid = validate_suggestions(vec![raw], now());
        assert_eq!(valid.len(), 1, "valid IANA tzid must be accepted");
    }

    #[test]
    fn non_https_conference_link_is_rejected() {
        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.link = Some("http://insecure.example.com/meet".to_owned());
        let valid = validate_suggestions(vec![raw], now());
        assert!(valid.is_empty(), "plain HTTP link must be rejected");

        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.link = Some("https://meet.example.com/room".to_owned());
        let valid = validate_suggestions(vec![raw], now());
        assert_eq!(valid.len(), 1, "HTTPS link must be accepted");

        let mut raw = suggestion("2026-06-20T10:00:00", 0.9);
        raw.link = Some("https://user:pass@evil.example.com/".to_owned());
        let valid = validate_suggestions(vec![raw], now());
        assert!(
            valid.is_empty(),
            "link with embedded credentials must be rejected"
        );
    }

    #[test]
    fn reference_calendar_window_and_titles() {
        let events = vec![
            ReferenceEvent {
                start_local: "2026-06-10T09:00:00".to_owned(), // past: dropped
                end_local: "2026-06-10T10:00:00".to_owned(),
                all_day: false,
                title: Some("Alt".to_owned()),
            },
            ReferenceEvent {
                start_local: "2026-06-16T09:00:00".to_owned(),
                end_local: "2026-06-16T10:00:00".to_owned(),
                all_day: false,
                title: Some("Geheim".to_owned()),
            },
            ReferenceEvent {
                start_local: "2026-08-01T09:00:00".to_owned(), // beyond 21 days
                end_local: "2026-08-01T10:00:00".to_owned(),
                all_day: false,
                title: Some("Spaet".to_owned()),
            },
        ];
        // With titles: the in-window event appears with its title.
        let block = reference_calendar(&events, now(), true);
        assert!(block.contains("Geheim"));
        assert!(!block.contains("Alt"));
        assert!(!block.contains("Spaet"));
        // Without titles (free/busy only): no title leaks.
        let block = reference_calendar(&events, now(), false);
        assert!(!block.contains("Geheim"));
        assert!(block.contains("(busy)"));
        // Empty calendar renders a clear notice.
        let block = reference_calendar(&[], now(), true);
        assert!(block.contains("no events"));
    }

    #[test]
    fn free_busy_exposes_no_titles() {
        let slots = vec![FreeBusySlot {
            start_local: "2026-06-16T09:00:00".to_owned(),
            end_local: "2026-06-16T10:00:00".to_owned(),
        }];
        let block = free_busy_block(&slots);
        assert!(block.contains("2026-06-16T09:00:00"));
        assert!(!block.contains("Geheim"));
        assert_eq!(free_busy_block(&[]), "");
    }

    #[test]
    fn weekday_names() {
        let date = NaiveDate::parse_from_str("2026-06-15", "%Y-%m-%d").expect("date");
        assert_eq!(weekday_de(date), "Montag");
    }
}
