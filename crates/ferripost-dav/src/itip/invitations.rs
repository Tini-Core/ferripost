//! iTIP message builders: REPLY, REQUEST, CANCEL, occurrence CANCEL,
//! COUNTER, DECLINECOUNTER, PUBLISH.

use super::{ItipMethod, Partstat, new_calendar, pick_component, portable_time_prop};
use crate::calendar::ics::{
    Component, Property, escape_text, mailto_address, parse_calendar, recurrence_id_to_utc_ms,
    serialize_calendar,
};
use crate::calendar::tz::format_utc_ics;

pub(super) const MAX_COMMENT: usize = 2000;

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
    copy_organizer(comp, &mut ev);
    let mut att = attendee_prop(
        &opts.attendee_email,
        opts.attendee_name.as_deref(),
        opts.sent_by.as_deref(),
    );
    att.set_param("PARTSTAT", opts.partstat.as_str());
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
    set_comment(&mut ev, opts.comment.as_deref());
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
    set_comment(ev, comment);
}

/// The sender's words for this one message (RFC 5546 §3.2.2).
fn set_comment(ev: &mut Component, comment: Option<&str>) {
    ev.remove_props("COMMENT");
    let text: String = comment
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_COMMENT)
        .collect();
    if !text.is_empty() {
        ev.set_prop("COMMENT", &escape_text(&text));
    }
}

/// The comment of a scheduling message, trimmed and capped.
pub fn comment_of(ics: &str) -> Option<String> {
    let root = parse_calendar(ics).ok()?;
    super::text_capped(pick_component(&root, None)?, "COMMENT", MAX_COMMENT)
}

fn sequence_of(comp: &Component) -> i64 {
    comp.prop_value("SEQUENCE")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
        .max(0)
}

/// ORGANIZER with the name only: nothing else is for the receiver.
fn copy_organizer(from: &Component, to: &mut Component) {
    if let Some(source) = from.prop("ORGANIZER") {
        let mut organizer = Property::new("ORGANIZER", &source.value);
        if let Some(name) = source.param("CN") {
            organizer.set_param("CN", name);
        }
        to.add_prop(organizer);
    }
}

fn attendee_prop(email: &str, name: Option<&str>, sent_by: Option<&str>) -> Property {
    let mut attendee = Property::new("ATTENDEE", &format!("mailto:{email}"));
    if let Some(name) = name {
        attendee.set_param("CN", name);
    }
    if let Some(sent_by) = sent_by.filter(|sent_by| !sent_by.eq_ignore_ascii_case(email)) {
        attendee.set_param("SENT-BY", &format!("mailto:{sent_by}"));
    }
    attendee
}

fn recurrence_id_prop(recurrence_id: &str) -> Result<Property, String> {
    if recurrence_id.len() == 10 {
        let mut prop = Property::new("RECURRENCE-ID", &recurrence_id.replace('-', ""));
        prop.set_param("VALUE", "DATE");
        return Ok(prop);
    }
    let ms = recurrence_id_to_utc_ms(recurrence_id).ok_or("invalid recurrence-id")?;
    Ok(Property::new("RECURRENCE-ID", &format_utc_ics(ms)))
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
    let mut rid_prop = recurrence_id_prop(recurrence_id)?;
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

/// A guest's wish for another time (events of hours only, in UTC).
#[derive(Debug, Clone)]
pub struct CounterOptions<'a> {
    pub attendee_email: &'a str,
    pub attendee_name: Option<&'a str>,
    pub sent_by: Option<&'a str>,
    pub start_utc: i64,
    pub end_utc: i64,
    /// The proposal is for this one meeting of a series.
    pub recurrence_id: Option<&'a str>,
    pub comment: Option<&'a str>,
    pub now_ms: i64,
}

/// METHOD:COUNTER from the invitation (RFC 5546 §3.2.7): the event as the
/// guest would like it. UID, SEQUENCE and ORGANIZER are the invitation's; the
/// one ATTENDEE is the guest. A series can only be countered one meeting at a
/// time: a new time for every meeting would need a new rule, which is the
/// organizer's to write.
pub fn build_counter_ics(source_ics: &str, opts: &CounterOptions<'_>) -> Result<String, String> {
    let src = parse_calendar(source_ics).map_err(|e| e.to_string())?;
    let comp = pick_component(&src, opts.recurrence_id).ok_or("no VEVENT")?;
    if (comp.has_prop("RRULE") || comp.has_prop("RDATE")) && opts.recurrence_id.is_none() {
        return Err("a new time can only be proposed for one meeting of a series".into());
    }
    if opts.end_utc <= opts.start_utc {
        return Err("the end is not after the start".into());
    }
    let mut ev = Component::new("VEVENT");
    ev.set_prop("UID", comp.prop_value("UID").unwrap_or_default());
    ev.set_prop("DTSTAMP", &format_utc_ics(opts.now_ms));
    ev.set_prop("SEQUENCE", &sequence_of(comp).to_string());
    copy_organizer(comp, &mut ev);
    ev.add_prop(attendee_prop(
        opts.attendee_email,
        opts.attendee_name,
        opts.sent_by,
    ));
    for name in ["SUMMARY", "LOCATION"] {
        if let Some(value) = comp.prop_value(name).filter(|value| !value.is_empty()) {
            ev.set_prop(name, value);
        }
    }
    ev.set_prop("DTSTART", &format_utc_ics(opts.start_utc));
    ev.set_prop("DTEND", &format_utc_ics(opts.end_utc));
    if let Some(recurrence_id) = opts.recurrence_id {
        ev.add_prop(recurrence_id_prop(recurrence_id)?);
    }
    set_comment(&mut ev, opts.comment);
    let mut root = new_calendar(Some(ItipMethod::Counter.as_str()));
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

/// METHOD:DECLINECOUNTER for a received COUNTER (RFC 5546 §3.2.8): UID,
/// SEQUENCE, ORGANIZER, RECURRENCE-ID and the proposing ATTENDEE are the
/// counter's own, so the guest's program can match it to the proposal.
pub fn build_declinecounter_ics(
    counter_ics: &str,
    now_ms: i64,
    comment: Option<&str>,
) -> Result<String, String> {
    let src = parse_calendar(counter_ics).map_err(|e| e.to_string())?;
    let comp = pick_component(&src, None).ok_or("no VEVENT")?;
    let mut ev = Component::new("VEVENT");
    ev.set_prop("UID", comp.prop_value("UID").unwrap_or_default());
    ev.set_prop("DTSTAMP", &format_utc_ics(now_ms));
    ev.set_prop("SEQUENCE", &sequence_of(comp).to_string());
    copy_organizer(comp, &mut ev);
    for attendee in comp.props_named("ATTENDEE") {
        if let Some(email) = mailto_address(&attendee.value) {
            ev.add_prop(attendee_prop(&email, attendee.param("CN"), None));
        }
    }
    if let Some(prop) = portable_time_prop("RECURRENCE-ID", comp.prop("RECURRENCE-ID")) {
        ev.add_prop(prop);
    }
    if let Some(summary) = comp.prop_value("SUMMARY").filter(|value| !value.is_empty()) {
        ev.set_prop("SUMMARY", summary);
    }
    set_comment(&mut ev, comment);
    let mut root = new_calendar(Some(ItipMethod::DeclineCounter.as_str()));
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

/// METHOD:PUBLISH: the event for people who are not guests. It names no
/// ATTENDEE (RFC 5546 §3.2.1), so the guest list does not travel with it.
pub fn build_publish_ics(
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
