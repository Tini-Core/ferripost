//! The user's own copy of an event somebody else organizes: what of an
//! invitation is stored, and how answers and newer versions change it.

use std::collections::HashMap;

use super::{MutationProof, Partstat, component_recurrence_id, occurrence_of};
use crate::calendar::edit::occurrence_component;
use crate::calendar::ics::{
    Component, IcsError, Property, mailto_address, parse_calendar, read_time, recurrence_id_of,
    serialize_calendar, split_components,
};

/// Convert a received invitation ICS into a storable calendar resource:
/// METHOD, VALARM and ATTACH are dropped (untrusted), only VEVENT/VTIMEZONE
/// remain.
pub struct StoredCopyOptions {
    pub my_addresses: std::collections::HashSet<String>,
    pub partstat: Option<Partstat>,
    pub schedule_agent_client: bool,
}

pub fn build_stored_copy(
    source_ics: &str,
    opts: &StoredCopyOptions,
    _proof: &MutationProof,
) -> Result<String, String> {
    let mut root = parse_calendar(source_ics).map_err(|e| e.to_string())?;
    root.remove_props("METHOD");
    root.children
        .retain(|c| c.name == "VEVENT" || c.name == "VTIMEZONE");
    if root.children_named("VEVENT").next().is_none() {
        return Err("no VEVENT".to_owned());
    }
    for ev in root.children_named_mut("VEVENT") {
        ev.remove_children("VALARM");
        ev.remove_props("ATTACH");
        if opts.schedule_agent_client
            && let Some(org) = ev.prop_mut("ORGANIZER")
        {
            org.set_param("SCHEDULE-AGENT", "CLIENT");
        }
        if let Some(ps) = opts.partstat {
            for prop in ev.props_named_mut("ATTENDEE") {
                let Some(email) = mailto_address(&prop.value) else {
                    continue;
                };
                if !opts.my_addresses.contains(&email) {
                    continue;
                }
                prop.set_param("PARTSTAT", ps.as_str());
                if ps != Partstat::NeedsAction {
                    prop.remove_param("RSVP");
                }
                prop.remove_param("SCHEDULE-STATUS");
            }
        }
    }
    if root.prop_value("PRODID").is_none() {
        root.set_prop("PRODID", crate::calendar::ics::PRODID);
    }
    Ok(serialize_calendar(&root))
}

/// Set the PARTSTAT of matching ATTENDEE entries in an existing resource.
pub struct PartstatResult {
    pub ics: String,
    pub matched: bool,
    pub changed: bool,
}

pub fn set_attendee_partstat(
    ics: &str,
    addresses: &std::collections::HashSet<String>,
    partstat: &str,
    recurrence_id: Option<&str>,
    _proof: &MutationProof,
) -> PartstatResult {
    let Ok(mut root) = parse_calendar(ics) else {
        return PartstatResult {
            ics: ics.to_owned(),
            matched: false,
            changed: false,
        };
    };
    let has = |c: &Component| -> bool {
        c.props_named("ATTENDEE")
            .any(|p| mailto_address(&p.value).is_some_and(|e| addresses.contains(&e)))
    };
    let apply = |c: &mut Component| -> bool {
        let mut changed = false;
        for prop in c.props_named_mut("ATTENDEE") {
            let Some(email) = mailto_address(&prop.value) else {
                continue;
            };
            if !addresses.contains(&email) {
                continue;
            }
            let cur = prop.param("PARTSTAT").unwrap_or("").to_ascii_uppercase();
            if cur != partstat {
                changed = true;
            }
            prop.set_param("PARTSTAT", partstat);
            prop.remove_param("RSVP");
        }
        changed
    };

    if recurrence_id.is_none() {
        let mut any_matched = false;
        let mut any_changed = false;
        for ev in root.children_named_mut("VEVENT") {
            if has(ev) {
                any_matched = true;
                if apply(ev) {
                    any_changed = true;
                }
            }
        }
        if !any_matched {
            return PartstatResult {
                ics: ics.to_owned(),
                matched: false,
                changed: false,
            };
        }
        return PartstatResult {
            ics: if any_changed {
                serialize_calendar(&root)
            } else {
                ics.to_owned()
            },
            matched: true,
            changed: any_changed,
        };
    }

    let rid = recurrence_id.expect("checked above");
    // Find the override for this occurrence
    let override_idx = root.children.iter().position(|c| {
        c.name == "VEVENT"
            && c.has_prop("RECURRENCE-ID")
            && read_time(c.prop("RECURRENCE-ID"), None)
                .is_some_and(|info| recurrence_id_of(&info) == rid)
    });
    if let Some(idx) = override_idx {
        if !has(&root.children[idx]) {
            return PartstatResult {
                ics: ics.to_owned(),
                matched: false,
                changed: false,
            };
        }
        let changed = apply(&mut root.children[idx]);
        return PartstatResult {
            ics: if changed {
                serialize_calendar(&root)
            } else {
                ics.to_owned()
            },
            matched: true,
            changed,
        };
    }
    // The meeting has no version of its own yet: it gets one. An answer is no
    // new revision, so it keeps the organizer's SEQUENCE (RFC 5546 §2.1.4).
    let one = occurrence_of(ics, rid)
        .and_then(|_| occurrence_component(&root, rid).ok())
        .filter(|meeting| has(meeting));
    let Some(mut one) = one else {
        return PartstatResult {
            ics: ics.to_owned(),
            matched: false,
            changed: false,
        };
    };
    apply(&mut one);
    root.children.push(one);
    PartstatResult {
        ics: serialize_calendar(&root),
        matched: true,
        changed: true,
    }
}

/// Puts a received version into the stored event. A mail about the whole
/// event replaces it, one about single meetings replaces only those. The
/// user's own reminders stay.
pub fn merge_invitation(existing_ics: &str, incoming_ics: &str) -> Result<String, IcsError> {
    let mut incoming = parse_calendar(incoming_ics)?;
    let mut target = parse_calendar(existing_ics)?;
    let alarms: HashMap<Option<String>, Vec<Component>> = target
        .children_named("VEVENT")
        .map(|event| {
            (
                component_recurrence_id(event),
                event.children_named("VALARM").cloned().collect(),
            )
        })
        .collect();
    for event in incoming.children_named_mut("VEVENT") {
        if let Some(own) = alarms.get(&component_recurrence_id(event)) {
            event.children.extend(own.iter().cloned());
        }
    }
    if split_components(&incoming, "VEVENT").0.is_some() {
        return Ok(serialize_calendar(&incoming));
    }
    for part in incoming.children {
        if part.name == "VTIMEZONE" {
            let known = target
                .children_named("VTIMEZONE")
                .any(|zone| zone.prop_value("TZID") == part.prop_value("TZID"));
            if !known {
                target.children.insert(0, part);
            }
            continue;
        }
        let rid = component_recurrence_id(&part);
        target
            .children
            .retain(|child| child.name != "VEVENT" || component_recurrence_id(child) != rid);
        target.children.push(part);
        // The meeting takes place (again): a decline may have removed it.
        if let Some(rid) = &rid {
            for series in target.children_named_mut("VEVENT") {
                remove_exdate(series, rid);
            }
        }
    }
    Ok(serialize_calendar(&target))
}

fn remove_exdate(series: &mut Component, rid: &str) {
    for prop in series.props_named_mut("EXDATE") {
        let kept: Vec<&str> = prop
            .value
            .split(',')
            .filter(|value| {
                let one = Property {
                    value: value.trim().to_owned(),
                    ..prop.clone()
                };
                read_time(Some(&one), None).is_none_or(|time| recurrence_id_of(&time) != rid)
            })
            .collect();
        prop.value = kept.join(",");
    }
    series
        .props
        .retain(|prop| prop.name != "EXDATE" || !prop.value.is_empty());
}
