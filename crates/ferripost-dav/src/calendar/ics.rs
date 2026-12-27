//! Non-destructive RFC 5545 parser & serializer.
//!
//! Parses VCALENDAR/VEVENT/VTODO/VTIMEZONE/VALARM retaining unknown `X-*`
//! and properties on round-trip write. Line folding follows RFC 5545
//! (74-octet lines + CRLF + space continuation).

use std::borrow::Cow;
use std::fmt::Write as _;

use super::tz::{DAY_MS, Wall, parse_ics_datetime, parse_ics_duration};

pub const PRODID: &str = "-//Ferripost//CalDAV 1.0//EN";
pub const FOLD_OCTETS: usize = 74;

/// A single content-line parameter (e.g. `TZID=Europe/Berlin`).
pub type Params = Vec<(String, String)>;

/// A parsed content line: name, parameters, raw value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub params: Params,
    pub value: String,
}

impl Property {
    pub fn new(name: &str, value: &str) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            params: Vec::new(),
            value: value.to_owned(),
        }
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        let upper = name.to_ascii_uppercase();
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&upper))
            .map(|(_, v)| v.as_str())
    }

    pub fn set_param(&mut self, name: &str, value: &str) {
        let upper = name.to_ascii_uppercase();
        self.params.retain(|(k, _)| !k.eq_ignore_ascii_case(&upper));
        self.params.push((upper, value.to_owned()));
    }

    pub fn remove_param(&mut self, name: &str) {
        let upper = name.to_ascii_uppercase();
        self.params.retain(|(k, _)| !k.eq_ignore_ascii_case(&upper));
    }

    /// Serialize this property as a content line (unfolded).
    pub fn to_content_line(&self) -> String {
        let mut out = self.name.clone();
        for (k, v) in &self.params {
            let _ = write!(out, ";{}", k);
            let v = if k == "TZID" {
                super::vtimezone::zone_name(v)
            } else {
                v
            };
            let v = one_line(v).replace('"', "'");
            if v.contains([':', ';', ',']) {
                let _ = write!(out, "=\"{v}\"");
            } else {
                let _ = write!(out, "={v}");
            }
        }
        let _ = write!(out, ":{}", one_line(&self.value));
        out
    }
}

/// A line break in a raw value would start a new property.
fn one_line(value: &str) -> Cow<'_, str> {
    if value.contains(|c: char| c.is_control() && c != '\t') {
        value
            .replace("\r\n", " ")
            .replace(|c: char| c.is_control() && c != '\t', " ")
            .into()
    } else {
        value.into()
    }
}

/// A parsed iCalendar component (VCALENDAR, VEVENT, VTODO, VTIMEZONE, VALARM…).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub name: String,
    pub props: Vec<Property>,
    pub children: Vec<Component>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn prop(&self, name: &str) -> Option<&Property> {
        let upper = name.to_ascii_uppercase();
        self.props.iter().find(|p| p.name == upper)
    }

    pub fn prop_mut(&mut self, name: &str) -> Option<&mut Property> {
        let upper = name.to_ascii_uppercase();
        self.props.iter_mut().find(|p| p.name == upper)
    }

    pub fn props_named<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Property> + 'a {
        let upper = name.to_ascii_uppercase();
        self.props.iter().filter(move |p| p.name == upper)
    }

    pub fn props_named_mut<'a>(
        &'a mut self,
        name: &str,
    ) -> impl Iterator<Item = &'a mut Property> + 'a {
        let upper = name.to_ascii_uppercase();
        self.props.iter_mut().filter(move |p| p.name == upper)
    }

    pub fn prop_value(&self, name: &str) -> Option<&str> {
        self.prop(name).map(|p| p.value.as_str())
    }

    pub fn prop_text(&self, name: &str) -> Option<String> {
        self.prop_value(name).and_then(|v| {
            let unescaped = unescape_text(v);
            if unescaped.is_empty() {
                None
            } else {
                Some(unescaped)
            }
        })
    }

    pub fn set_prop(&mut self, name: &str, value: &str) {
        let upper = name.to_ascii_uppercase();
        if let Some(p) = self.prop_mut(&upper) {
            p.value = value.to_owned();
        } else {
            self.props.push(Property::new(&upper, value));
        }
    }

    pub fn remove_props(&mut self, name: &str) {
        let upper = name.to_ascii_uppercase();
        self.props.retain(|p| p.name != upper);
    }

    pub fn add_prop(&mut self, prop: Property) {
        self.props.push(prop);
    }

    pub fn children_named<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Component> + 'a {
        let upper = name.to_ascii_uppercase();
        self.children.iter().filter(move |c| c.name == upper)
    }

    pub fn children_named_mut<'a>(
        &'a mut self,
        name: &str,
    ) -> impl Iterator<Item = &'a mut Component> + 'a {
        let upper = name.to_ascii_uppercase();
        self.children.iter_mut().filter(move |c| c.name == upper)
    }

    pub fn remove_children(&mut self, name: &str) {
        let upper = name.to_ascii_uppercase();
        self.children.retain(|c| c.name != upper);
    }

    pub fn has_prop(&self, name: &str) -> bool {
        self.prop(name).is_some()
    }
}

/// Unfold content lines (CRLF/LF + space/tab continuation).
pub fn unfold_lines(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if line.is_empty() {
            continue;
        }
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            let last = out.last_mut().expect("non-empty");
            last.push_str(&line[1..]);
        } else {
            out.push(line.to_owned());
        }
    }
    out
}

/// Fold a content line to 74 octets with CRLF + space continuation.
pub fn fold_line(line: &str) -> String {
    let bytes = line.as_bytes();
    if bytes.len() <= FOLD_OCTETS {
        return line.to_owned();
    }
    let mut out = String::new();
    let mut pos = 0;
    let mut first = true;
    while pos < bytes.len() {
        let limit = if first { FOLD_OCTETS } else { FOLD_OCTETS - 1 };
        let end = (pos + limit).min(bytes.len());
        // Don't split a UTF-8 multi-byte sequence.
        let mut safe_end = end;
        while safe_end > pos && safe_end < bytes.len() && (bytes[safe_end] & 0xC0) == 0x80 {
            safe_end -= 1;
        }
        if safe_end == pos {
            safe_end = end;
        }
        if !first {
            out.push_str("\r\n ");
        }
        out.push_str(&line[pos..safe_end]);
        pos = safe_end;
        first = false;
    }
    out
}

/// Parse a content line into name, params, value.
fn parse_content_line(line: &str) -> Option<Property> {
    let colon = find_unquoted(line, ':')?;
    if colon == 0 {
        return None;
    }
    let head = &line[..colon];
    let value = &line[colon + 1..];
    let mut parts = split_unquoted(head, ';');
    let raw_name = parts.next()?;
    // Strip group prefix (item1.EMAIL → EMAIL)
    let name = raw_name
        .rsplit('.')
        .next()
        .unwrap_or(raw_name)
        .trim()
        .to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = Vec::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('"').to_owned();
            params.push((key, val));
        }
    }
    Some(Property {
        name,
        params,
        value: value.to_owned(),
    })
}

fn find_unquoted(s: &str, ch: char) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ch && !quoted {
            return Some(i);
        }
    }
    None
}

fn split_unquoted(s: &str, sep: char) -> impl Iterator<Item = &str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts.into_iter()
}

/// Maximum component nesting depth (VCALENDAR > VEVENT > VALARM = 3 typical).
pub const MAX_COMPONENT_DEPTH: usize = 32;

/// Parse an iCalendar text into a VCALENDAR component tree.
///
/// Enforces balanced `BEGIN:X`/`END:X` component names (a mismatched END is
/// rejected, not silently accepted) and bounds nesting depth before
/// allocating the tree.
pub fn parse_calendar(text: &str) -> Result<Component, IcsError> {
    let lines = unfold_lines(text);
    let mut stack: Vec<Component> = Vec::new();
    let mut root: Option<Component> = None;
    for line in &lines {
        let upper = line.to_ascii_uppercase();
        if let Some(name) = upper.strip_prefix("BEGIN:") {
            if stack.len() >= MAX_COMPONENT_DEPTH {
                return Err(IcsError::TooDeep);
            }
            let comp = Component::new(name.trim());
            stack.push(comp);
            continue;
        }
        if let Some(end_name) = upper.strip_prefix("END:") {
            let Some(comp) = stack.pop() else {
                return Err(IcsError::UnbalancedEnd);
            };
            // The END name must match the BEGIN name of the open component.
            if comp.name != end_name.trim() {
                return Err(IcsError::MismatchedEnd);
            }
            if let Some(parent) = stack.last_mut() {
                parent.children.push(comp);
            } else {
                if root.is_some() {
                    return Err(IcsError::MultipleRoots);
                }
                root = Some(comp);
            }
            continue;
        }
        let Some(prop) = parse_content_line(line) else {
            continue; // skip unparseable lines (non-destructive: kept raw on write)
        };
        let Some(current) = stack.last_mut() else {
            continue;
        };
        current.props.push(prop);
    }
    if !stack.is_empty() {
        return Err(IcsError::UnclosedComponent);
    }
    let mut root = root.ok_or(IcsError::NoRoot)?;
    if root.name != "VCALENDAR" {
        return Err(IcsError::NotVCalendar);
    }
    super::vtimezone::attach_zone_rules(&mut root);
    Ok(root)
}

/// Serialize a component tree back to iCalendar text (CRLF, folded).
pub fn serialize_calendar(root: &Component) -> String {
    let mut out = String::new();
    serialize_component(root, &mut out);
    out
}

fn serialize_component(comp: &Component, out: &mut String) {
    let _ = write!(out, "{}\r\n", fold_line(&format!("BEGIN:{}", comp.name)));
    for prop in &comp.props {
        let _ = write!(out, "{}\r\n", fold_line(&prop.to_content_line()));
    }
    for child in &comp.children {
        serialize_component(child, out);
    }
    let _ = write!(out, "{}\r\n", fold_line(&format!("END:{}", comp.name)));
}

#[derive(Debug, thiserror::Error)]
pub enum IcsError {
    #[error("no root component")]
    NoRoot,
    #[error("not a VCALENDAR")]
    NotVCalendar,
    #[error("unbalanced END")]
    UnbalancedEnd,
    #[error("END name does not match the open BEGIN component")]
    MismatchedEnd,
    #[error("component nesting too deep")]
    TooDeep,
    #[error("unclosed component")]
    UnclosedComponent,
    #[error("multiple root components")]
    MultipleRoots,
    #[error("missing UID")]
    MissingUid,
    #[error("no VEVENT or VTODO")]
    NoEventOrTodo,
    #[error("invalid date/time: {0}")]
    InvalidDateTime(String),
}

/// Unescape an RFC 5545 TEXT value (`\\` `\,` `\;` `\n`).
pub fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Escape a string as an RFC 5545 TEXT value. Every kind of line break
/// becomes `\n`, so a text can never start a new property.
pub fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push_str("\\n");
            }
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

/// Extract a `mailto:` address from a property value (lowercased).
pub fn mailto_address(value: &str) -> Option<String> {
    let v = value.trim();
    let addr = v
        .strip_prefix("mailto:")
        .or_else(|| v.strip_prefix("MAILTO:"))
        .unwrap_or(v)
        .trim();
    if addr.contains('@') && !addr.contains(' ') {
        Some(addr.to_ascii_lowercase())
    } else {
        None
    }
}

/// Split VEVENT/VTODO components into master (no RECURRENCE-ID) and overrides.
pub fn split_components<'a>(
    root: &'a Component,
    kind: &str,
) -> (Option<&'a Component>, Vec<&'a Component>) {
    let all: Vec<&Component> = root.children_named(kind).collect();
    let master = all.iter().find(|c| !c.has_prop("RECURRENCE-ID")).copied();
    let overrides: Vec<&Component> = all
        .into_iter()
        .filter(|c| c.has_prop("RECURRENCE-ID"))
        .collect();
    (master, overrides)
}

/// Time information read from a DTSTART/DTEND/DUE/RECURRENCE-ID property.
#[derive(Debug, Clone)]
pub struct TimeInfo {
    pub all_day: bool,
    /// `Some("UTC")`, `Some(IANA/other TZID)`, or `None` (floating).
    pub tzid: Option<String>,
    pub wall: Wall,
    pub utc_ms: i64,
}

/// Read a time property (DTSTART, DTEND, DUE, RECURRENCE-ID, …).
pub fn read_time(prop: Option<&Property>, default_tzid: Option<&str>) -> Option<TimeInfo> {
    let prop = prop?;
    let (wall, is_date, is_utc) = parse_ics_datetime(&prop.value)?;
    if is_date {
        return Some(TimeInfo {
            all_day: true,
            tzid: None,
            wall,
            utc_ms: wall.as_utc_ms(),
        });
    }
    if is_utc {
        return Some(TimeInfo {
            all_day: false,
            tzid: Some("UTC".to_owned()),
            wall,
            utc_ms: wall.as_utc_ms(),
        });
    }
    let tzid = prop
        .param("TZID")
        .map(str::to_owned)
        .or_else(|| default_tzid.map(str::to_owned));
    let zone = super::tz::resolve_zone(tzid.as_deref());
    let utc_ms = zone.wall_to_utc_ms(wall);
    Some(TimeInfo {
        all_day: false,
        tzid,
        wall,
        utc_ms,
    })
}

/// Start/end of a VEVENT or VTODO (DTEND/DUE, DURATION or default).
#[derive(Debug, Clone)]
pub struct EventTimes {
    pub start: TimeInfo,
    pub end_utc: i64,
    pub duration_ms: i64,
    /// All-day: last day exclusive (`YYYY-MM-DD`).
    pub end_day: Option<String>,
    pub has_explicit_end: bool,
}

pub fn event_times(comp: &Component, fallback_duration_ms: Option<i64>) -> Option<EventTimes> {
    let start = read_time(comp.prop("DTSTART"), None)?;
    let end_prop = comp.prop("DTEND").or_else(|| comp.prop("DUE"));
    let mut explicit = true;
    let end_utc = if let Some(end) = read_time(end_prop, start.tzid.as_deref()) {
        let mut e = end.utc_ms;
        if start.all_day && !end.all_day {
            e = end.wall.as_utc_ms();
        }
        if e < start.utc_ms {
            e = start.utc_ms;
        }
        e
    } else if let Some(dur_str) = comp.prop_value("DURATION") {
        let secs = parse_ics_duration(dur_str).unwrap_or(0);
        let mut e = start.utc_ms + secs.max(0) * 1000;
        if start.all_day {
            e = e.max(start.utc_ms + DAY_MS);
        }
        e
    } else if let Some(fb) = fallback_duration_ms {
        explicit = false;
        start.utc_ms + fb
    } else {
        explicit = false;
        if start.all_day {
            start.utc_ms + DAY_MS
        } else {
            start.utc_ms
        }
    };
    let end_day = if start.all_day {
        let end_wall = super::tz::Zone::utc().utc_to_wall(end_utc);
        Some(end_wall.to_date_string())
    } else {
        None
    };
    let duration_ms = end_utc - start.utc_ms;
    Some(EventTimes {
        start,
        end_utc,
        duration_ms,
        end_day,
        has_explicit_end: explicit,
    })
}

/// Canonical occurrence ID: date for all-day, otherwise UTC ISO.
pub fn recurrence_id_of(info: &TimeInfo) -> String {
    if info.all_day {
        info.wall.to_date_string()
    } else {
        super::tz::format_utc_ics(info.utc_ms)
    }
}

/// Parse a canonical occurrence ID back to UTC ms.
pub fn recurrence_id_to_utc_ms(rid: &str) -> Option<i64> {
    if rid.len() == 10 && rid.chars().all(|c| c.is_ascii_digit() || c == '-') {
        let w = super::tz::parse_wall_iso(rid)?;
        return Some(w.as_utc_ms());
    }
    let (wall, _, _) = parse_ics_datetime(rid)?;
    Some(wall.as_utc_ms())
}

/// Object fields extracted from a calendar resource (columns in `cal_objects`).
#[derive(Debug, Clone)]
pub struct ObjectFields {
    pub uid: String,
    pub component: String,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub dtstart_utc: Option<i64>,
    pub dtend_utc: Option<i64>,
    pub tzid: Option<String>,
    pub all_day: bool,
    pub has_rrule: bool,
    pub status: Option<String>,
    pub organizer: Option<String>,
    pub sequence: i64,
    pub last_modified: Option<i64>,
}

pub fn extract_object_fields(root: &Component) -> Result<ObjectFields, IcsError> {
    let kinds = ["VEVENT", "VTODO", "VJOURNAL"];
    let kind = kinds
        .iter()
        .find(|k| root.children_named(k).next().is_some())
        .ok_or(IcsError::NoEventOrTodo)?;
    let (master, overrides) = split_components(root, kind);
    let primary = master
        .or_else(|| overrides.first().copied())
        .or_else(|| root.children_named(kind).next())
        .ok_or(IcsError::NoEventOrTodo)?;
    let uid = primary.prop_text("UID").ok_or(IcsError::MissingUid)?;
    let times = if *kind == "VJOURNAL" {
        None
    } else {
        event_times(primary, None)
    };
    let organizer = primary.prop_value("ORGANIZER").and_then(mailto_address);
    let sequence = primary
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let last_modified = primary
        .prop("LAST-MODIFIED")
        .or_else(|| primary.prop("DTSTAMP"))
        .and_then(|p| read_time(Some(p), None))
        .map(|t| t.utc_ms);
    let has_rrule = master.is_some_and(|m| m.has_prop("RRULE") || m.has_prop("RDATE"));
    Ok(ObjectFields {
        uid,
        component: kind.to_string(),
        summary: primary.prop_text("SUMMARY"),
        location: primary.prop_text("LOCATION"),
        dtstart_utc: times.as_ref().map(|t| t.start.utc_ms),
        dtend_utc: times.as_ref().map(|t| t.end_utc),
        tzid: times
            .as_ref()
            .and_then(|t| t.start.tzid.as_deref())
            .map(|tzid| super::vtimezone::zone_name(tzid).to_owned()),
        all_day: times.as_ref().is_some_and(|t| t.start.all_day),
        has_rrule,
        status: primary.prop_text("STATUS").map(|s| s.to_ascii_uppercase()),
        organizer,
        sequence,
        last_modified,
    })
}

/// A calendar alarm (VALARM).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarAlarm {
    pub action: String,
    pub relative_to: String,
    pub offset_seconds: i64,
    pub absolute_utc: Option<i64>,
    pub description: Option<String>,
}

pub fn read_alarms(comp: &Component) -> Vec<CalendarAlarm> {
    let mut out = Vec::new();
    for alarm in comp.children_named("VALARM") {
        let action = alarm
            .prop_value("ACTION")
            .unwrap_or("DISPLAY")
            .to_ascii_uppercase();
        if action != "DISPLAY" && action != "AUDIO" && action != "EMAIL" {
            continue;
        }
        let Some(trigger) = alarm.prop("TRIGGER") else {
            continue;
        };
        let description = alarm.prop_text("DESCRIPTION");
        if let Some(secs) = parse_ics_duration(&trigger.value) {
            let related = trigger
                .param("RELATED")
                .map(|r| r.to_ascii_uppercase())
                .unwrap_or_else(|| "START".to_owned());
            out.push(CalendarAlarm {
                action,
                relative_to: if related == "END" {
                    "END".into()
                } else {
                    "START".into()
                },
                offset_seconds: secs,
                absolute_utc: None,
                description,
            });
        } else if let Some((wall, _, _)) = parse_ics_datetime(&trigger.value) {
            let utc_ms = wall.as_utc_ms();
            out.push(CalendarAlarm {
                action,
                relative_to: "START".to_owned(),
                offset_seconds: 0,
                absolute_utc: Some(utc_ms),
                description,
            });
        }
    }
    out
}

/// An event attendee.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CalendarAttendee {
    pub email: String,
    pub name: Option<String>,
    pub role: String,
    pub partstat: String,
    pub rsvp: bool,
    pub cutype: String,
}

pub fn read_attendees(comp: &Component) -> Vec<CalendarAttendee> {
    let mut out = Vec::new();
    for prop in comp.props_named("ATTENDEE") {
        let Some(email) = mailto_address(&prop.value) else {
            continue;
        };
        let param = |n: &str, d: &str| -> String {
            prop.param(n)
                .filter(|v| !v.is_empty())
                .map(|v| v.to_ascii_uppercase())
                .unwrap_or_else(|| d.to_owned())
        };
        out.push(CalendarAttendee {
            email,
            name: prop
                .param("CN")
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
            role: param("ROLE", "REQ-PARTICIPANT"),
            partstat: param("PARTSTAT", "NEEDS-ACTION"),
            rsvp: param("RSVP", "FALSE") == "TRUE",
            cutype: param("CUTYPE", "INDIVIDUAL"),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_and_parameters_stay_on_their_line() {
        let mut event = Component::new("VEVENT");
        for value in [
            "a\r\nATTENDEE:mailto:x@evil.example",
            "a\nEND:VEVENT\nBEGIN:VALARM",
            "a\rX-EVIL:1",
        ] {
            event.add_prop(Property::new("LOCATION", value));
        }
        let mut organizer = Property::new("ORGANIZER", "mailto:me@example.org");
        for name in ["CN", "X-A", "X-B"] {
            organizer.set_param(name, "\"a\":mailto:x@evil.example\r\nX-EVIL:1");
        }
        organizer.set_param("X-C", "one\"");
        event.add_prop(organizer);
        let mut root = Component::new("VCALENDAR");
        root.children.push(event);

        let read = parse_calendar(&serialize_calendar(&root)).expect("still a calendar");
        let event = read.children_named("VEVENT").next().expect("event");
        assert_eq!(event.props.len(), 4, "{event:?}");
        assert!(event.children.is_empty());
        assert_eq!(event.prop_value("ORGANIZER"), Some("mailto:me@example.org"));
        // A tab may stand in a text.
        let tab = Property::new("SUMMARY", "a\tb").to_content_line();
        assert_eq!(tab, "SUMMARY:a\tb");
    }
}
