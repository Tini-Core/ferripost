//! Non-destructive ICS editor: create, update (scopes All/This/Following),
//! delete. The existing component is always modified (never recreated) so
//! unknown properties (`X-*`, `ATTACH`, …) are preserved.

use super::ics::{
    Component, IcsError, Property, escape_text, mailto_address, parse_calendar, recurrence_id_of,
    recurrence_id_to_utc_ms, serialize_calendar, split_components,
};
use super::recurrence::{ExpandOptions, expand_resource};
use super::tz::{DAY_MS, Wall, format_utc_ics, parse_wall_iso, resolve_zone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditScope {
    All,
    This,
    Following,
}

/// Attendee entry applied by [`EventPatch::attendees`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchAttendee {
    pub email: String,
    pub name: Option<String>,
    pub role: String,
}

/// Organizer entry applied by [`EventPatch::organizer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchOrganizer {
    pub email: String,
    pub name: Option<String>,
    /// Set `SCHEDULE-AGENT=CLIENT` when Ferripost (not the CalDAV server) sends iTIP mails.
    pub client_schedules: bool,
}

/// Fields a user can edit on an event.
#[derive(Debug, Clone, Default)]
pub struct EventPatch {
    pub summary: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub conference: Option<Option<String>>,
    pub time: Option<EventTimePatch>,
    pub rrule: Option<Option<String>>,
    pub status: Option<Option<String>>,
    pub transparency: Option<Option<String>>,
    /// None preserves existing alarms, Some(None) clears them.
    pub alarm_minutes: Option<Option<u32>>,
    /// None preserves existing ATTENDEE properties; Some(list) replaces the set
    /// while keeping existing PARTSTAT / RSVP / SCHEDULE-STATUS for kept emails.
    pub attendees: Option<Vec<PatchAttendee>>,
    /// None preserves existing ORGANIZER; Some(None) removes it; Some(Some(o)) sets it.
    pub organizer: Option<Option<PatchOrganizer>>,
}

#[derive(Debug, Clone)]
pub struct EventTimePatch {
    pub all_day: bool,
    /// `YYYY-MM-DD` (all-day) or `YYYY-MM-DDTHH:MM:SS` (wall time).
    pub start: String,
    pub end: String,
    pub tzid: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error(transparent)]
    Ics(#[from] IcsError),
    #[error("no event found")]
    NoEvent,
    #[error("DTSTART is missing")]
    MissingDtstart,
    #[error("occurrence not found")]
    OccurrenceNotFound,
    #[error("occurrence ID is missing")]
    MissingRecurrenceId,
    #[error("no repeat rule")]
    NoRepeatRule,
    #[error("invalid repeat rule")]
    InvalidRule,
    #[error("the end is before the start")]
    EndBeforeStart,
    #[error("only secure https addresses can be added")]
    InsecureConference,
    #[error("invalid time: {0}")]
    InvalidTime(String),
}

fn stamp_now(comp: &mut Component, now_ms: i64, bump_sequence: bool) {
    let stamp = format_utc_ics(now_ms);
    comp.set_prop("DTSTAMP", &stamp);
    comp.set_prop("LAST-MODIFIED", &stamp);
    if bump_sequence {
        let seq = comp
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        comp.set_prop("SEQUENCE", &(seq + 1).to_string());
    }
}

fn set_or_remove(comp: &mut Component, name: &str, value: Option<&str>) {
    match value {
        Some(v) if !v.is_empty() => comp.set_prop(name, v),
        _ => comp.remove_props(name),
    }
}

fn make_time_prop(name: &str, all_day: bool, wall: Wall, tzid: Option<&str>) -> Property {
    let mut prop = Property::new(name, "");
    if all_day {
        prop.set_param("VALUE", "DATE");
        prop.value = format!("{:04}{:02}{:02}", wall.y, wall.m, wall.d);
    } else {
        let is_utc = tzid.is_none() || tzid == Some("UTC");
        if is_utc {
            prop.value = format!(
                "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
                wall.y, wall.m, wall.d, wall.h, wall.mi, wall.s
            );
        } else {
            if let Some(tz) = tzid {
                prop.set_param("TZID", tz);
            }
            prop.value = format!(
                "{:04}{:02}{:02}T{:02}{:02}{:02}",
                wall.y, wall.m, wall.d, wall.h, wall.mi, wall.s
            );
        }
    }
    prop
}

fn write_time(comp: &mut Component, time: &EventTimePatch) -> Result<(), EditError> {
    let start =
        parse_wall_iso(&time.start).ok_or_else(|| EditError::InvalidTime(time.start.clone()))?;
    let end = parse_wall_iso(&time.end).ok_or_else(|| EditError::InvalidTime(time.end.clone()))?;
    let start_ms = start.as_utc_ms();
    let end_ms = end.as_utc_ms();
    if end_ms < start_ms {
        return Err(EditError::EndBeforeStart);
    }
    let tzid = if time.all_day {
        None
    } else {
        time.tzid.as_deref()
    };
    comp.remove_props("DTSTART");
    comp.remove_props("DTEND");
    comp.remove_props("DURATION");
    comp.remove_props("DUE");
    comp.add_prop(make_time_prop("DTSTART", time.all_day, start, tzid));
    if time.all_day {
        // All-day: end exclusive, at least one day
        let e = if end_ms <= start_ms {
            super::tz::Zone::utc().utc_to_wall(start_ms + DAY_MS)
        } else {
            end
        };
        comp.add_prop(make_time_prop("DTEND", true, e, None));
    } else {
        comp.add_prop(make_time_prop("DTEND", false, end, tzid));
    }
    Ok(())
}

/// Validate a conference URL: HTTPS only.
pub fn https_address(raw: &str) -> Option<String> {
    let v = raw.trim();
    let url = url::Url::parse(v).ok()?;
    if url.scheme() == "https" && url.host_str().is_some() {
        Some(url.to_string())
    } else {
        None
    }
}

fn apply_patch(
    comp: &mut Component,
    patch: &EventPatch,
    allow_rule: bool,
) -> Result<(), EditError> {
    if let Some(summary) = &patch.summary {
        comp.set_prop("SUMMARY", &escape_text(summary));
    }
    if let Some(location) = &patch.location {
        set_or_remove(comp, "LOCATION", Some(&escape_text(location)));
    }
    if let Some(description) = &patch.description {
        set_or_remove(comp, "DESCRIPTION", Some(&escape_text(description)));
    }
    if let Some(conference) = &patch.conference {
        comp.remove_props("CONFERENCE");
        if let Some(url) = conference {
            let safe = https_address(url).ok_or(EditError::InsecureConference)?;
            let mut prop = Property::new("CONFERENCE", &safe);
            prop.set_param("FEATURE", "VIDEO");
            prop.set_param("LABEL", "Video call");
            comp.add_prop(prop);
        }
    }
    if let Some(time) = &patch.time {
        write_time(comp, time)?;
    }
    if allow_rule && let Some(rrule) = &patch.rrule {
        comp.remove_props("RRULE");
        if let Some(rule) = rrule {
            // Validate
            if super::recurrence::Recur::parse(rule).is_none() {
                return Err(EditError::InvalidRule);
            }
            comp.set_prop("RRULE", rule);
        }
    }
    if let Some(status) = &patch.status {
        set_or_remove(comp, "STATUS", status.as_deref());
    }
    if let Some(minutes) = patch.alarm_minutes {
        comp.remove_children("VALARM");
        if let Some(minutes) = minutes {
            let mut alarm = Component::new("VALARM");
            alarm.set_prop("ACTION", "DISPLAY");
            alarm.set_prop("TRIGGER", &format!("-PT{minutes}M"));
            alarm.set_prop(
                "DESCRIPTION",
                comp.prop_value("SUMMARY").unwrap_or("Reminder"),
            );
            comp.children.push(alarm);
        }
    }
    if let Some(transp) = &patch.transparency {
        set_or_remove(comp, "TRANSP", transp.as_deref());
    }
    if let Some(org_patch) = &patch.organizer {
        comp.remove_props("ORGANIZER");
        if let Some(org) = org_patch {
            let email = org.email.trim().to_ascii_lowercase();
            if !email.is_empty() {
                let mut prop = Property::new("ORGANIZER", &format!("mailto:{email}"));
                if let Some(cn) = org.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    prop.set_param("CN", cn);
                }
                if org.client_schedules {
                    prop.set_param("SCHEDULE-AGENT", "CLIENT");
                }
                comp.add_prop(prop);
            }
        }
    }
    if let Some(list) = &patch.attendees {
        let existing: std::collections::HashMap<String, Property> = comp
            .props_named("ATTENDEE")
            .filter_map(|p| mailto_address(&p.value).map(|e| (e, p.clone())))
            .collect();
        comp.remove_props("ATTENDEE");
        let mut seen = std::collections::HashSet::new();
        for att in list {
            let email = att.email.trim().to_ascii_lowercase();
            if email.is_empty() || !seen.insert(email.clone()) {
                continue;
            }
            let role = match att.role.trim().to_ascii_uppercase().as_str() {
                "OPT-PARTICIPANT" => "OPT-PARTICIPANT",
                "NON-PARTICIPANT" => "NON-PARTICIPANT",
                "CHAIR" => "CHAIR",
                _ => "REQ-PARTICIPANT",
            };
            if let Some(mut prev) = existing.get(&email).cloned() {
                prev.set_param("ROLE", role);
                if let Some(cn) = att.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    prev.set_param("CN", cn);
                }
                comp.add_prop(prev);
            } else {
                let mut prop = Property::new("ATTENDEE", &format!("mailto:{email}"));
                if let Some(cn) = att.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    prop.set_param("CN", cn);
                }
                prop.set_param("CUTYPE", "INDIVIDUAL");
                prop.set_param("ROLE", role);
                prop.set_param("PARTSTAT", "NEEDS-ACTION");
                prop.set_param("RSVP", "TRUE");
                comp.add_prop(prop);
            }
        }
    }
    Ok(())
}

/// Create a new VEVENT resource. Returns (ics, uid).
pub fn create_event_ics(
    summary: &str,
    time: &EventTimePatch,
    uid: &str,
    now_ms: i64,
) -> Result<String, EditError> {
    create_patched_event(
        &EventPatch {
            summary: Some(summary.to_owned()),
            time: Some(time.clone()),
            ..Default::default()
        },
        uid,
        now_ms,
    )
}

/// Create with the same validated field semantics used by edits.
pub fn create_patched_event(
    patch: &EventPatch,
    uid: &str,
    now_ms: i64,
) -> Result<String, EditError> {
    if patch.time.is_none() {
        return Err(EditError::MissingDtstart);
    }
    let mut root = Component::new("VCALENDAR");
    root.set_prop("VERSION", "2.0");
    root.set_prop("PRODID", super::ics::PRODID);
    let mut ev = Component::new("VEVENT");
    ev.set_prop("UID", uid);
    ev.set_prop("CREATED", &format_utc_ics(now_ms));
    ev.set_prop("SEQUENCE", "0");
    stamp_now(&mut ev, now_ms, false);
    apply_patch(&mut ev, patch, true)?;
    root.children.push(ev);
    Ok(serialize_calendar(&root))
}

pub struct UpdateArgs {
    pub scope: EditScope,
    /// Canonical occurrence ID (for This/Following), otherwise `None`.
    pub recurrence_id: Option<String>,
    pub patch: EventPatch,
}

pub struct UpdateResult {
    /// New version of the existing resource.
    pub ics: String,
    /// For "this and following": new resource for the split-off series.
    pub created: Option<(String, String)>,
}

fn find_override<'a>(root: &'a Component, rid: &str) -> Option<&'a Component> {
    let (_, overrides) = split_components(root, "VEVENT");
    for o in overrides {
        let Some(info) = super::ics::read_time(o.prop("RECURRENCE-ID"), None) else {
            continue;
        };
        let key = super::ics::recurrence_id_of(&info);
        if key == rid {
            return Some(o);
        }
    }
    None
}

fn assert_occurrence(root: &Component, rid: &str) -> Result<(), EditError> {
    if find_override(root, rid).is_some() {
        return Ok(());
    }
    let Some(ms) = recurrence_id_to_utc_ms(rid) else {
        return Err(EditError::OccurrenceNotFound);
    };
    let found = expand_resource(
        root,
        &ExpandOptions {
            window_start: ms - DAY_MS,
            window_end: ms + 3 * DAY_MS,
            ..Default::default()
        },
    )
    .iter()
    .any(|o| o.recurrence_id.as_deref() == Some(rid));
    if found {
        Ok(())
    } else {
        Err(EditError::OccurrenceNotFound)
    }
}

/// Use the same effective VEVENT for the editor and for creating an override.
/// The RECURRENCE-ID remains the original slot even after a reschedule.
pub fn occurrence_component(root: &Component, rid: &str) -> Result<Component, EditError> {
    let (master, _) = split_components(root, "VEVENT");
    let master = master
        .filter(|m| m.has_prop("RRULE") || m.has_prop("RDATE"))
        .ok_or(EditError::NoEvent)?;
    if let Some(event) = find_override(root, rid) {
        return Ok(event.clone());
    }
    let master_times = super::ics::event_times(master, None).ok_or(EditError::MissingDtstart)?;
    let mut ov = master.clone();
    ov.remove_props("RRULE");
    ov.remove_props("RDATE");
    ov.remove_props("EXDATE");
    ov.remove_props("RECURRENCE-ID");
    let start_utc = recurrence_id_to_utc_ms(rid).ok_or(EditError::OccurrenceNotFound)?;
    let zone = resolve_zone(master_times.start.tzid.as_deref());
    let (start_wall, end_wall) = if master_times.start.all_day {
        let sw = parse_wall_iso(rid).ok_or(EditError::OccurrenceNotFound)?;
        let ew = super::tz::Zone::utc().utc_to_wall(start_utc + master_times.duration_ms);
        (sw, ew)
    } else {
        (
            zone.utc_to_wall(start_utc),
            zone.utc_to_wall(start_utc + master_times.duration_ms),
        )
    };
    ov.remove_props("DTSTART");
    ov.remove_props("DTEND");
    ov.remove_props("DURATION");
    ov.add_prop(make_time_prop(
        "DTSTART",
        master_times.start.all_day,
        start_wall,
        master_times.start.tzid.as_deref(),
    ));
    ov.add_prop(make_time_prop(
        "DTEND",
        master_times.start.all_day,
        end_wall,
        master_times.start.tzid.as_deref(),
    ));
    // RECURRENCE-ID property
    let rid_prop = make_time_prop(
        "RECURRENCE-ID",
        master_times.start.all_day,
        start_wall,
        master_times.start.tzid.as_deref(),
    );
    ov.add_prop(rid_prop);
    Ok(ov)
}

/// Apply an edit to an existing resource.
pub fn update_ics(
    ics: &str,
    args: &UpdateArgs,
    now_ms: i64,
    new_uid: &str,
) -> Result<UpdateResult, EditError> {
    let mut root = parse_calendar(ics)?;
    let (master_idx, override_idxs) = {
        let (master, overrides) = split_components(&root, "VEVENT");
        let midx = master.map(|m| {
            root.children
                .iter()
                .position(|c| std::ptr::eq(c, m))
                .unwrap_or(0)
        });
        let oidxs: Vec<usize> = overrides
            .iter()
            .filter_map(|o| root.children.iter().position(|c| std::ptr::eq(c, *o)))
            .collect();
        (midx, oidxs)
    };

    let Some(master_idx) = master_idx else {
        // Only exceptions without master / non-recurring
        let target_idx = args
            .recurrence_id
            .as_deref()
            .and_then(|rid| find_override(&root, rid))
            .and_then(|o| root.children.iter().position(|c| std::ptr::eq(c, o)))
            .or_else(|| override_idxs.first().copied())
            .ok_or(EditError::NoEvent)?;
        let target = &mut root.children[target_idx];
        apply_patch(target, &args.patch, false)?;
        stamp_now(target, now_ms, true);
        return Ok(UpdateResult {
            ics: serialize_calendar(&root),
            created: None,
        });
    };

    let recurring = {
        let m = &root.children[master_idx];
        m.has_prop("RRULE") || m.has_prop("RDATE")
    };
    let master_times = super::ics::event_times(&root.children[master_idx], None)
        .ok_or(EditError::MissingDtstart)?;
    let first_rid = recurrence_id_of(&master_times.start);

    let scope = if !recurring
        || args.recurrence_id.is_none()
        || (args.scope == EditScope::Following
            && args.recurrence_id.as_deref() == Some(first_rid.as_str()))
    {
        EditScope::All
    } else {
        args.scope
    };

    match scope {
        EditScope::All => {
            let schedule_changed = patch_touches_schedule(&args.patch, &root.children[master_idx]);
            {
                let master = &mut root.children[master_idx];
                apply_patch(master, &args.patch, true)?;
                if schedule_changed {
                    master.remove_props("EXDATE");
                }
                stamp_now(master, now_ms, true);
            }
            if schedule_changed {
                // Remove orphaned exceptions
                let mut i = 0;
                while i < root.children.len() {
                    if root.children[i].name == "VEVENT"
                        && root.children[i].has_prop("RECURRENCE-ID")
                    {
                        root.children.remove(i);
                    } else {
                        i += 1;
                    }
                }
            }
            Ok(UpdateResult {
                ics: serialize_calendar(&root),
                created: None,
            })
        }
        EditScope::This => {
            let rid = args
                .recurrence_id
                .as_deref()
                .ok_or(EditError::MissingRecurrenceId)?;
            assert_occurrence(&root, rid)?;
            if let Some(existing_idx) = find_override(&root, rid)
                .and_then(|o| root.children.iter().position(|c| std::ptr::eq(c, o)))
            {
                let existing = &mut root.children[existing_idx];
                apply_patch(existing, &args.patch, false)?;
                stamp_now(existing, now_ms, true);
                return Ok(UpdateResult {
                    ics: serialize_calendar(&root),
                    created: None,
                });
            }
            let mut ov = occurrence_component(&root, rid)?;
            apply_patch(&mut ov, &args.patch, false)?;
            stamp_now(&mut ov, now_ms, true);
            root.children.push(ov);
            Ok(UpdateResult {
                ics: serialize_calendar(&root),
                created: None,
            })
        }
        EditScope::Following => {
            let rid = args
                .recurrence_id
                .as_deref()
                .ok_or(EditError::MissingRecurrenceId)?;
            assert_occurrence(&root, rid)?;
            let split_utc = recurrence_id_to_utc_ms(rid).ok_or(EditError::OccurrenceNotFound)?;
            let orig_rule_str = root.children[master_idx]
                .prop_value("RRULE")
                .ok_or(EditError::NoRepeatRule)?
                .to_owned();
            let orig_rule =
                super::recurrence::Recur::parse(&orig_rule_str).ok_or(EditError::InvalidRule)?;

            // COUNT: remainder of the series from the split point
            let remaining = orig_rule.count.map(|count| {
                let before = expand_resource(
                    &root,
                    &ExpandOptions {
                        all: true,
                        ..Default::default()
                    },
                )
                .iter()
                .filter(|o| o.start_utc < split_utc && !o.is_override)
                .count() as i64;
                (count - before).max(1)
            });

            // New series from a clone of the master
            let mut new_root = Component::new("VCALENDAR");
            new_root.set_prop("VERSION", "2.0");
            new_root.set_prop("PRODID", super::ics::PRODID);
            for vtz in root.children_named("VTIMEZONE") {
                new_root.children.push(vtz.clone());
            }
            let mut fresh = root.children[master_idx].clone();
            fresh.set_prop("UID", new_uid);
            fresh.remove_props("RECURRENCE-ID");
            fresh.set_prop("SEQUENCE", "0");
            fresh.set_prop("CREATED", &format_utc_ics(now_ms));
            let zone = resolve_zone(master_times.start.tzid.as_deref());
            let (start_wall, end_wall) = if master_times.start.all_day {
                let sw = parse_wall_iso(rid).ok_or(EditError::OccurrenceNotFound)?;
                let ew = super::tz::Zone::utc().utc_to_wall(split_utc + master_times.duration_ms);
                (sw, ew)
            } else {
                (
                    zone.utc_to_wall(split_utc),
                    zone.utc_to_wall(split_utc + master_times.duration_ms),
                )
            };
            fresh.remove_props("DTSTART");
            fresh.remove_props("DTEND");
            fresh.remove_props("DURATION");
            fresh.add_prop(make_time_prop(
                "DTSTART",
                master_times.start.all_day,
                start_wall,
                master_times.start.tzid.as_deref(),
            ));
            fresh.add_prop(make_time_prop(
                "DTEND",
                master_times.start.all_day,
                end_wall,
                master_times.start.tzid.as_deref(),
            ));
            if let Some(rem) = remaining {
                let mut rule = orig_rule.clone();
                rule.count = Some(rem);
                fresh.set_prop("RRULE", &rule.to_value_string());
            }
            let shifts = patch_touches_schedule(&args.patch, &fresh) || args.patch.time.is_some();
            apply_patch(&mut fresh, &args.patch, true)?;
            if shifts {
                fresh.remove_props("EXDATE");
            }
            stamp_now(&mut fresh, now_ms, false);
            new_root.children.push(fresh);

            // Original series ends before the split point
            {
                let master = &mut root.children[master_idx];
                set_until(master, &master_times.start, split_utc)?;
                stamp_now(master, now_ms, true);
            }
            // Remove exceptions at/after the split point from the original
            let mut i = 0;
            while i < root.children.len() {
                let is_moved_exception = {
                    let c = &root.children[i];
                    if c.name == "VEVENT" && c.has_prop("RECURRENCE-ID") {
                        super::ics::read_time(c.prop("RECURRENCE-ID"), None)
                            .is_some_and(|info| info.utc_ms >= split_utc)
                    } else {
                        false
                    }
                };
                if is_moved_exception {
                    let moved = root.children.remove(i);
                    if !shifts {
                        let mut m = moved;
                        m.set_prop("UID", new_uid);
                        new_root.children.push(m);
                    }
                } else {
                    i += 1;
                }
            }

            Ok(UpdateResult {
                ics: serialize_calendar(&root),
                created: Some((serialize_calendar(&new_root), new_uid.to_owned())),
            })
        }
    }
}

fn patch_touches_schedule(patch: &EventPatch, master: &Component) -> bool {
    if let Some(rrule) = &patch.rrule {
        let current = master.prop_value("RRULE");
        if current != rrule.as_deref() {
            return true;
        }
    }
    if patch.time.is_some() {
        return true;
    }
    false
}

fn set_until(
    comp: &mut Component,
    start: &super::ics::TimeInfo,
    before_utc: i64,
) -> Result<(), EditError> {
    let value = comp.prop_value("RRULE").ok_or(EditError::NoRepeatRule)?;
    let mut rule = super::recurrence::Recur::parse(value).ok_or(EditError::InvalidRule)?;
    rule.count = None;
    let until_str = if start.all_day {
        let day_before = super::tz::Zone::utc().utc_to_wall(before_utc - DAY_MS);
        format!("{:04}{:02}{:02}", day_before.y, day_before.m, day_before.d)
    } else if start.tzid.is_none() {
        // floating
        let zone = resolve_zone(None);
        let w = zone.utc_to_wall(before_utc - 1000);
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            w.y, w.m, w.d, w.h, w.mi, w.s
        )
    } else {
        format_utc_ics(before_utc - 1000)
    };
    rule.until = Some(until_str);
    comp.set_prop("RRULE", &rule.to_value_string());
    Ok(())
}

pub enum DeleteResult {
    Delete,
    Update(String),
}

/// Delete an event or occurrence from a resource.
pub fn delete_from_ics(
    ics: &str,
    scope: EditScope,
    recurrence_id: Option<&str>,
    now_ms: i64,
    as_guest: bool,
) -> Result<DeleteResult, EditError> {
    let mut root = parse_calendar(ics)?;
    let (master, _) = split_components(&root, "VEVENT");
    let recurring = master.is_some_and(|m| m.has_prop("RRULE") || m.has_prop("RDATE"));
    let rid = recurrence_id;
    if master.is_none() || !recurring || rid.is_none() || scope == EditScope::All {
        return Ok(DeleteResult::Delete);
    }
    let master = master.expect("checked above");
    let master_idx = root
        .children
        .iter()
        .position(|c| std::ptr::eq(c, master))
        .unwrap_or(0);
    let master_times = super::ics::event_times(master, None);
    let Some(master_times) = master_times else {
        return Ok(DeleteResult::Delete);
    };
    let rid = rid.expect("checked above");
    if scope == EditScope::Following && rid == recurrence_id_of(&master_times.start) {
        return Ok(DeleteResult::Delete);
    }
    assert_occurrence(&root, rid)?;
    let split_utc = recurrence_id_to_utc_ms(rid).ok_or(EditError::OccurrenceNotFound)?;

    match scope {
        EditScope::This => {
            // Remove existing override
            if let Some(idx) = find_override(&root, rid)
                .and_then(|o| root.children.iter().position(|c| std::ptr::eq(c, o)))
            {
                root.children.remove(idx);
            }
            // Removing an exception may shift the master to an earlier index.
            let master_idx = root
                .children
                .iter()
                .position(|c| c.name == "VEVENT" && !c.has_prop("RECURRENCE-ID"))
                .ok_or(EditError::NoEvent)?;
            // Add EXDATE to master
            let zone = resolve_zone(master_times.start.tzid.as_deref());
            let wall = if master_times.start.all_day {
                parse_wall_iso(rid).unwrap_or(master_times.start.wall)
            } else {
                zone.utc_to_wall(split_utc)
            };
            let exdate = make_time_prop(
                "EXDATE",
                master_times.start.all_day,
                wall,
                master_times.start.tzid.as_deref(),
            );
            let master = &mut root.children[master_idx];
            master.add_prop(exdate);
            stamp_now(master, now_ms, !as_guest);
            Ok(DeleteResult::Update(serialize_calendar(&root)))
        }
        EditScope::Following => {
            // Remove exceptions at/after split
            let mut i = 0;
            while i < root.children.len() {
                let remove = {
                    let c = &root.children[i];
                    c.name == "VEVENT"
                        && c.has_prop("RECURRENCE-ID")
                        && super::ics::read_time(c.prop("RECURRENCE-ID"), None)
                            .is_some_and(|info| info.utc_ms >= split_utc)
                };
                if remove {
                    root.children.remove(i);
                } else {
                    i += 1;
                }
            }
            let master = &mut root.children[master_idx];
            set_until(master, &master_times.start, split_utc)?;
            stamp_now(master, now_ms, true);
            Ok(DeleteResult::Update(serialize_calendar(&root)))
        }
        EditScope::All => Ok(DeleteResult::Delete),
    }
}
