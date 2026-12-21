//! iTIP message builders: REPLY, REQUEST, CANCEL, occurrence CANCEL,
//! COUNTER, DECLINECOUNTER, PUBLISH.

use super::{
    ItipMethod, MAX_DESCRIPTION, Partstat, new_calendar, pick_component, portable_time_prop,
};
use crate::calendar::ics::{
    Component, Property, mailto_address, parse_calendar, serialize_calendar,
};
use crate::calendar::tz::format_utc_ics;

pub struct ReplyOptions {
    pub attendee_email: String,
    pub attendee_name: Option<String>,
    pub partstat: Partstat,
    pub comment: Option<String>,
    pub now_ms: i64,
    pub recurrence_id: Option<String>,
    pub sent_by: Option<String>,
}

/// METHOD:REPLY per RFC 5546 §3.2.3: exactly ONE ATTENDEE (the user) with
/// the new PARTSTAT, ORGANIZER, UID, DTSTAMP, SEQUENCE of the invitation
/// and — for a single-occurrence invitation — RECURRENCE-ID. Times go out
/// in UTC so no VTIMEZONE has to be sent along.
pub fn build_reply_ics(source_ics: &str, opts: &ReplyOptions) -> Result<String, String> {
    let src = parse_calendar(source_ics).map_err(|e| e.to_string())?;
    let comp = pick_component(&src, opts.recurrence_id.as_deref())
        .ok_or("the invitation contains no event")?;
    let mut root = new_calendar(Some(ItipMethod::Reply.as_str()));
    let mut ev = Component::new("VEVENT");
    let uid = comp.prop_value("UID").unwrap_or("").to_owned();
    ev.set_prop("UID", &uid);
    ev.set_prop("DTSTAMP", &format_utc_ics(opts.now_ms));
    let seq = comp
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    ev.set_prop("SEQUENCE", &seq.to_string());
    if let Some(org) = comp.prop("ORGANIZER") {
        let mut prop = Property::new("ORGANIZER", &org.value);
        if let Some(cn) = org.param("CN") {
            prop.set_param("CN", cn);
        }
        ev.add_prop(prop);
    }
    let mut att = Property::new("ATTENDEE", &format!("mailto:{}", opts.attendee_email));
    if let Some(name) = &opts.attendee_name {
        att.set_param("CN", name);
    }
    att.set_param("PARTSTAT", opts.partstat.as_str());
    if let Some(sent_by) = &opts.sent_by
        && !sent_by.eq_ignore_ascii_case(&opts.attendee_email)
    {
        att.set_param("SENT-BY", &format!("mailto:{sent_by}"));
    }
    ev.add_prop(att);
    if let Some(summary) = comp.prop_value("SUMMARY")
        && !summary.is_empty()
    {
        ev.set_prop("SUMMARY", summary);
    }
    for name in ["DTSTART", "DTEND", "RECURRENCE-ID"] {
        if let Some(prop) = portable_time_prop(name, comp.prop(name)) {
            ev.add_prop(prop);
        }
    }
    if let Some(comment) = &opts.comment {
        let trimmed = comment.trim();
        if !trimmed.is_empty() {
            ev.set_prop("COMMENT", &trimmed.chars().take(2000).collect::<String>());
        }
    }
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

/// Parameters that are instructions to the organizer's own server
/// (RFC 6638 §7), not for guests.
const SERVER_ONLY_PARAMS: [&str; 3] = ["SCHEDULE-AGENT", "SCHEDULE-STATUS", "SCHEDULE-FORCE-SEND"];

fn strip_for_sending(ev: &mut Component, comment: Option<&str>) {
    ev.remove_children("VALARM");
    for name in ["ATTENDEE", "ORGANIZER"] {
        for prop in ev.props_named_mut(name) {
            for param in SERVER_ONLY_PARAMS {
                prop.remove_param(param);
            }
        }
    }
    ev.remove_props("COMMENT");
    if let Some(text) = comment {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            ev.set_prop(
                "COMMENT",
                &trimmed.chars().take(MAX_DESCRIPTION).collect::<String>(),
            );
        }
    }
}

fn send_root(stored_ics: &str, method: &str) -> Result<Component, String> {
    let mut root = parse_calendar(stored_ics).map_err(|e| e.to_string())?;
    root.remove_props("METHOD");
    root.set_prop("METHOD", method);
    root.children
        .retain(|c| c.name == "VEVENT" || c.name == "VTIMEZONE");
    Ok(root)
}

/// METHOD:REQUEST from the stored resource (the organizer's alarms stay
/// private).
pub fn build_request_ics(
    stored_ics: &str,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let mut root = send_root(stored_ics, ItipMethod::Request.as_str())?;
    for ev in root.children_named_mut("VEVENT") {
        strip_for_sending(ev, comment);
        ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    }
    Ok(serialize_calendar(&root))
}

/// METHOD:CANCEL for the whole resource. `only` restricts the ATTENDEE list
/// (removed attendees). SEQUENCE is incremented (RFC 5546 §3.2.5).
pub fn build_cancel_ics(
    stored_ics: &str,
    now_ms: i64,
    only: Option<&std::collections::HashSet<String>>,
    comment: Option<&str>,
) -> Result<String, String> {
    let mut root = send_root(stored_ics, ItipMethod::Cancel.as_str())?;
    for ev in root.children_named_mut("VEVENT") {
        strip_for_sending(ev, comment);
        ev.set_prop("STATUS", "CANCELLED");
        ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
        let seq = ev
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        ev.set_prop("SEQUENCE", &(seq + 1).to_string());
        if let Some(only_set) = only {
            ev.props.retain(|p| {
                if p.name != "ATTENDEE" {
                    return true;
                }
                mailto_address(&p.value).is_some_and(|e| only_set.contains(&e))
            });
        }
    }
    Ok(serialize_calendar(&root))
}

/// CANCEL for a single occurrence (or this and all following).
pub fn build_occurrence_cancel_ics(
    stored_ics: &str,
    recurrence_id: &str,
    range: OccurrenceCancelRange,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let src = parse_calendar(stored_ics).map_err(|e| e.to_string())?;
    let base = pick_component(&src, None).ok_or("no VEVENT")?;
    let mut root = new_calendar(Some(ItipMethod::Cancel.as_str()));
    let mut ev = Component::new("VEVENT");
    let uid = base.prop_value("UID").unwrap_or("").to_owned();
    ev.set_prop("UID", &uid);
    ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    let seq = base
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    ev.set_prop("SEQUENCE", &(seq + 1).to_string());
    ev.set_prop("STATUS", "CANCELLED");
    if let Some(summary) = base.prop_value("SUMMARY") {
        ev.set_prop("SUMMARY", summary);
    }
    for name in ["ORGANIZER", "ATTENDEE"] {
        for p in base.props_named(name) {
            ev.add_prop(p.clone());
        }
    }
    strip_for_sending(&mut ev, comment);
    // RECURRENCE-ID
    let all_day = recurrence_id.len() == 10
        && recurrence_id
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-');
    let mut rid_prop = if all_day {
        let mut p = Property::new("RECURRENCE-ID", &recurrence_id.replace('-', ""));
        p.set_param("VALUE", "DATE");
        p
    } else {
        let ms = crate::calendar::ics::recurrence_id_to_utc_ms(recurrence_id)
            .ok_or("invalid recurrence-id")?;
        Property::new("RECURRENCE-ID", &format_utc_ics(ms))
    };
    if range == OccurrenceCancelRange::ThisAndFuture {
        rid_prop.set_param("RANGE", "THISANDFUTURE");
    }
    ev.add_prop(rid_prop);
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceCancelRange {
    This,
    ThisAndFuture,
}

/// METHOD:COUNTER — the attendee proposes a change.
pub fn build_counter_ics(
    source_ics: &str,
    attendee_email: &str,
    attendee_name: Option<&str>,
    proposed_ics: &str,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let src = parse_calendar(source_ics).map_err(|e| e.to_string())?;
    let comp = pick_component(&src, None).ok_or("no VEVENT")?;
    let proposed = parse_calendar(proposed_ics).map_err(|e| e.to_string())?;
    let proposed_comp = pick_component(&proposed, None).ok_or("no VEVENT in proposal")?;
    let mut root = new_calendar(Some(ItipMethod::Counter.as_str()));
    let mut ev = proposed_comp.clone();
    ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    let seq = comp
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    ev.set_prop("SEQUENCE", &seq.to_string());
    if let Some(org) = comp.prop("ORGANIZER") {
        let mut prop = Property::new("ORGANIZER", &org.value);
        if let Some(cn) = org.param("CN") {
            prop.set_param("CN", cn);
        }
        // Replace any existing organizer
        ev.remove_props("ORGANIZER");
        ev.add_prop(prop);
    }
    // Single attendee: the counter-proposer
    ev.remove_props("ATTENDEE");
    let mut att = Property::new("ATTENDEE", &format!("mailto:{attendee_email}"));
    if let Some(name) = attendee_name {
        att.set_param("CN", name);
    }
    ev.add_prop(att);
    if let Some(text) = comment {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            ev.set_prop(
                "COMMENT",
                &trimmed.chars().take(MAX_DESCRIPTION).collect::<String>(),
            );
        }
    }
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

/// METHOD:DECLINECOUNTER — the organizer declines the counter-proposal.
pub fn build_declinecounter_ics(
    source_ics: &str,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let mut root = send_root(source_ics, ItipMethod::DeclineCounter.as_str())?;
    for ev in root.children_named_mut("VEVENT") {
        strip_for_sending(ev, comment);
        ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
        let seq = ev
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        ev.set_prop("SEQUENCE", &(seq + 1).to_string());
    }
    Ok(serialize_calendar(&root))
}

/// METHOD:PUBLISH — publish an event (no attendees, no organizer replies).
pub fn build_publish_ics(stored_ics: &str, now_ms: i64) -> Result<String, String> {
    build_publish_ics_with_comment(stored_ics, now_ms, None)
}

/// METHOD:PUBLISH with an optional organizer note attached as `COMMENT`.
pub fn build_publish_ics_with_comment(
    stored_ics: &str,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let mut root = send_root(stored_ics, ItipMethod::Publish.as_str())?;
    for ev in root.children_named_mut("VEVENT") {
        strip_for_sending(ev, comment);
        ev.remove_props("ATTENDEE");
        ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    }
    Ok(serialize_calendar(&root))
}

/// Recipients of an organizer message: all ATTENDEEs except the organizer;
/// rooms/resources and SCHEDULE-AGENT=NONE are left out.
pub fn invite_recipients(ics: &str, organizer: Option<&str>) -> Vec<String> {
    let mut out = std::collections::HashSet::new();
    if let Ok(root) = parse_calendar(ics) {
        for ev in root.children_named("VEVENT") {
            for p in ev.props_named("ATTENDEE") {
                let Some(email) = mailto_address(&p.value) else {
                    continue;
                };
                if Some(email.as_str()) == organizer {
                    continue;
                }
                let cutype = p
                    .param("CUTYPE")
                    .unwrap_or("INDIVIDUAL")
                    .to_ascii_uppercase();
                if cutype == "ROOM" || cutype == "RESOURCE" {
                    continue;
                }
                let agent = p
                    .param("SCHEDULE-AGENT")
                    .unwrap_or("SERVER")
                    .to_ascii_uppercase();
                if agent == "NONE" {
                    continue;
                }
                out.insert(email);
            }
        }
    }
    let mut v: Vec<String> = out.into_iter().collect();
    v.sort();
    v
}
