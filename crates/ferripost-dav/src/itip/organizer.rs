//! SEQUENCE after an edit by the organizer, and whether the edit reschedules
//! the event, so that attendees have to answer again.

use super::component_recurrence_id;
use crate::calendar::ics::{
    Component, event_times, mailto_address, parse_calendar, read_time, serialize_calendar,
};

/// Hash of the schedule-defining properties of a component.
fn schedule_hash(c: &Component) -> String {
    [
        "DTSTART", "DTEND", "DURATION", "DUE", "RRULE", "RDATE", "EXDATE",
    ]
    .iter()
    .map(|n| canonical_prop_values(c, n))
    .collect::<Vec<_>>()
    .join("\n")
}

/// Hash of the "significant" properties per RFC 5546 §2.1.4.
fn significant_hash(c: &Component) -> String {
    format!(
        "{}\n{}\n{}",
        schedule_hash(c),
        canonical_prop_values(c, "STATUS"),
        canonical_prop_values(c, "LOCATION")
    )
}

fn canonical_prop_values(c: &Component, name: &str) -> String {
    let mut values: Vec<String> = c.props_named(name).map(|p| p.to_content_line()).collect();
    values.sort();
    values.join("|")
}

fn ask_again(c: &mut Component, organizer: Option<&str>) {
    for prop in c.props_named_mut("ATTENDEE") {
        let email = mailto_address(&prop.value);
        if email.is_none() || email.as_deref() == organizer {
            continue;
        }
        prop.set_param("PARTSTAT", "NEEDS-ACTION");
        prop.set_param("RSVP", "TRUE");
    }
}

/// A new exception that starts at another time than its occurrence, or lasts
/// longer or shorter than the series.
fn exception_moves_occurrence(exception: &Component, old_root: &Component) -> bool {
    let (Some(slot), Some(times)) = (
        read_time(exception.prop("RECURRENCE-ID"), None),
        event_times(exception, None),
    ) else {
        return false;
    };
    if slot.utc_ms != times.start.utc_ms {
        return true;
    }
    old_root
        .children_named("VEVENT")
        .find(|event| !event.has_prop("RECURRENCE-ID"))
        .and_then(|master| event_times(master, None))
        .is_some_and(|was| was.duration_ms != times.duration_ms)
}

pub struct SequenceResult {
    pub ics: String,
    /// At least one component changed significantly (→ REQUEST with higher SEQUENCE).
    pub significant: bool,
    /// Schedule changed (attendees' PARTSTAT was reset).
    pub rescheduled: bool,
}

/// Fix up the SEQUENCE of an edited resource with attendees: unchanged
/// components keep their SEQUENCE, significantly changed ones are guaranteed
/// to be higher than before. When an event is rescheduled, the attendees'
/// replies revert to NEEDS-ACTION (RFC 5546 §2.1.4).
pub fn normalize_sequence(
    old_ics: &str,
    new_ics: &str,
    organizer: Option<&str>,
) -> Result<SequenceResult, String> {
    let old_root = parse_calendar(old_ics).map_err(|e| e.to_string())?;
    let mut new_root = parse_calendar(new_ics).map_err(|e| e.to_string())?;
    let mut old_by_key: std::collections::HashMap<Option<String>, &Component> =
        std::collections::HashMap::new();
    for c in old_root.children_named("VEVENT") {
        old_by_key.insert(component_recurrence_id(c), c);
    }
    let mut significant = false;
    let mut rescheduled = false;
    for c in new_root.children_named_mut("VEVENT") {
        let key = component_recurrence_id(c);
        let Some(old) = old_by_key.get(&key) else {
            significant = true;
            if exception_moves_occurrence(c, &old_root) {
                rescheduled = true;
                ask_again(c, organizer);
            }
            continue;
        };
        let old_seq = old
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let cur_seq = c
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        if significant_hash(old) == significant_hash(c) {
            c.set_prop("SEQUENCE", &old_seq.to_string());
            continue;
        }
        significant = true;
        c.set_prop("SEQUENCE", &cur_seq.max(old_seq + 1).to_string());
        if schedule_hash(old) != schedule_hash(c) {
            rescheduled = true;
            ask_again(c, organizer);
        }
    }
    Ok(SequenceResult {
        ics: serialize_calendar(&new_root),
        significant,
        rescheduled,
    })
}
