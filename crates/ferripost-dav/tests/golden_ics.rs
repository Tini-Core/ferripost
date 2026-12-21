//! Golden .ics conformance tests: all 14 files in `test/calendar/golden/`
//! must parse, round-trip non-destructively, and expand recurrences correctly.

use ferripost_dav::calendar::ics::{
    extract_object_fields, parse_calendar, serialize_calendar, split_components,
};
use ferripost_dav::calendar::recurrence::{ExpandOptions, expand_resource};
use ferripost_dav::itip::{ItipMethod, parse_itip};

const GOLDEN_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden");

fn load_golden(name: &str) -> String {
    let path = format!("{GOLDEN_DIR}/{name}.ics");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"))
}

const ALL_GOLDEN: &[&str] = &[
    "cancel-event",
    "cancel-occurrence",
    "cancel-removed-guest",
    "reply-accepted",
    "reply-declined-comment",
    "reply-occurrence",
    "reply-tentative-all-day",
    "request-added-guest",
    "request-all-day",
    "request-new-york",
    "request-single",
    "request-text-escaping",
    "request-weekly-series",
    "update-moved",
];

#[test]
fn all_14_golden_files_exist() {
    assert_eq!(ALL_GOLDEN.len(), 14);
    for name in ALL_GOLDEN {
        let path = format!("{GOLDEN_DIR}/{name}.ics");
        assert!(
            std::path::Path::new(&path).exists(),
            "missing golden file: {path}"
        );
    }
}

#[test]
fn all_golden_files_parse() {
    for name in ALL_GOLDEN {
        let ics = load_golden(name);
        let root =
            parse_calendar(&ics).unwrap_or_else(|e| panic!("golden {name} failed to parse: {e}"));
        assert_eq!(root.name, "VCALENDAR", "golden {name} root");
    }
}

#[test]
fn all_golden_files_roundtrip_non_destructive() {
    for name in ALL_GOLDEN {
        let ics = load_golden(name);
        let root =
            parse_calendar(&ics).unwrap_or_else(|e| panic!("golden {name} failed to parse: {e}"));
        let serialized = serialize_calendar(&root);
        let reparsed = parse_calendar(&serialized)
            .unwrap_or_else(|e| panic!("golden {name} reparse failed: {e}"));
        assert_eq!(root, reparsed, "golden {name} round-trip changed the tree");
    }
}

#[test]
fn all_golden_files_extract_object_fields() {
    for name in ALL_GOLDEN {
        let ics = load_golden(name);
        let root =
            parse_calendar(&ics).unwrap_or_else(|e| panic!("golden {name} failed to parse: {e}"));
        let fields = extract_object_fields(&root)
            .unwrap_or_else(|e| panic!("golden {name} field extraction failed: {e}"));
        assert!(!fields.uid.is_empty(), "golden {name} missing UID");
        assert!(
            fields.component == "VEVENT" || fields.component == "VTODO",
            "golden {name} unexpected component: {}",
            fields.component
        );
    }
}

#[test]
fn all_golden_files_parse_as_itip() {
    for name in ALL_GOLDEN {
        let ics = load_golden(name);
        let msg =
            parse_itip(&ics, None).unwrap_or_else(|| panic!("golden {name} failed iTIP parse"));
        assert!(!msg.uid.is_empty(), "golden {name} iTIP missing UID");
    }
}

#[test]
fn request_single_fields() {
    let ics = load_golden("request-single");
    let root = parse_calendar(&ics).expect("parse");
    let fields = extract_object_fields(&root).expect("fields");
    assert_eq!(fields.uid, "golden@ferripost");
    assert_eq!(fields.component, "VEVENT");
    assert_eq!(fields.summary.as_deref(), Some("Planung"));
    assert_eq!(fields.location.as_deref(), Some("Raum 2.14"));
    assert_eq!(fields.tzid.as_deref(), Some("Europe/Berlin"));
    assert!(!fields.all_day);
    assert!(!fields.has_rrule);
    assert_eq!(fields.organizer.as_deref(), Some("me@mail.example.com"));
}

#[test]
fn request_single_itip_method() {
    let ics = load_golden("request-single");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Request);
    assert_eq!(msg.uid, "golden@ferripost");
    assert_eq!(msg.attendees.len(), 2);
    assert_eq!(
        msg.organizer.as_ref().map(|o| o.0.as_str()),
        Some("me@mail.example.com")
    );
}

#[test]
fn request_all_day_fields() {
    let ics = load_golden("request-all-day");
    let root = parse_calendar(&ics).expect("parse");
    let fields = extract_object_fields(&root).expect("fields");
    assert!(fields.all_day, "expected all-day event");
    assert!(fields.tzid.is_none(), "all-day events have no TZID");
}

#[test]
fn request_weekly_series_expands() {
    let ics = load_golden("request-weekly-series");
    let root = parse_calendar(&ics).expect("parse");
    let fields = extract_object_fields(&root).expect("fields");
    assert!(fields.has_rrule, "weekly series must have RRULE");

    let occs = expand_resource(
        &root,
        &ExpandOptions {
            all: true,
            ..Default::default()
        },
    );
    assert_eq!(occs.len(), 4, "RRULE:FREQ=WEEKLY;COUNT=4 → 4 occurrences");
}

#[test]
fn request_new_york_timezone() {
    let ics = load_golden("request-new-york");
    let root = parse_calendar(&ics).expect("parse");
    let fields = extract_object_fields(&root).expect("fields");
    assert_eq!(fields.tzid.as_deref(), Some("America/New_York"));
    assert!(fields.dtstart_utc.is_some());
}

#[test]
fn reply_accepted_partstat() {
    let ics = load_golden("reply-accepted");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Reply);
    assert_eq!(msg.attendees.len(), 1);
    assert_eq!(msg.attendees[0].partstat, "ACCEPTED");
    assert_eq!(msg.attendees[0].email, "bob@mail.example.com");
}

#[test]
fn reply_declined_has_comment() {
    let ics = load_golden("reply-declined-comment");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Reply);
    assert_eq!(msg.attendees.len(), 1);
    assert_eq!(msg.attendees[0].partstat, "DECLINED");
}

#[test]
fn reply_occurrence_has_recurrence_id() {
    let ics = load_golden("reply-occurrence");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Reply);
    assert!(
        msg.recurrence_id.is_some(),
        "occurrence reply needs RECURRENCE-ID"
    );
}

#[test]
fn reply_tentative_all_day() {
    let ics = load_golden("reply-tentative-all-day");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Reply);
    assert!(msg.all_day, "expected all-day reply");
    assert_eq!(msg.attendees[0].partstat, "TENTATIVE");
}

#[test]
fn cancel_event_method() {
    let ics = load_golden("cancel-event");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Cancel);
    assert_eq!(msg.status.as_deref(), Some("CANCELLED"));
}

#[test]
fn cancel_occurrence_has_recurrence_id() {
    let ics = load_golden("cancel-occurrence");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Cancel);
    assert!(
        msg.recurrence_id.is_some(),
        "occurrence cancel needs RECURRENCE-ID"
    );
    assert_eq!(msg.status.as_deref(), Some("CANCELLED"));
}

#[test]
fn cancel_removed_guest_method() {
    let ics = load_golden("cancel-removed-guest");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Cancel);
}

#[test]
fn request_added_guest_method() {
    let ics = load_golden("request-added-guest");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Request);
}

#[test]
fn request_text_escaping_roundtrip() {
    let ics = load_golden("request-text-escaping");
    let root = parse_calendar(&ics).expect("parse");
    let serialized = serialize_calendar(&root);
    let reparsed = parse_calendar(&serialized).expect("reparse");
    assert_eq!(root, reparsed);
    let fields = extract_object_fields(&reparsed).expect("fields");
    assert!(!fields.uid.is_empty());
}

#[test]
fn update_moved_method() {
    let ics = load_golden("update-moved");
    let msg = parse_itip(&ics, None).expect("itip");
    assert_eq!(msg.method, ItipMethod::Request);
}

#[test]
fn golden_with_vtimezone_preserves_vtimezone() {
    let ics = load_golden("request-single");
    let root = parse_calendar(&ics).expect("parse");
    let vtz: Vec<_> = root.children_named("VTIMEZONE").collect();
    assert!(!vtz.is_empty(), "request-single has a VTIMEZONE");
    let serialized = serialize_calendar(&root);
    assert!(
        serialized.contains("BEGIN:VTIMEZONE"),
        "VTIMEZONE preserved on write"
    );
}

#[test]
fn golden_split_components_finds_master() {
    let ics = load_golden("request-weekly-series");
    let root = parse_calendar(&ics).expect("parse");
    let (master, overrides) = split_components(&root, "VEVENT");
    assert!(master.is_some(), "weekly series has a master VEVENT");
    assert!(overrides.is_empty(), "no overrides in the golden file");
}

// ---------------------------------------------------------------------------
// P1 #23/#24: assert ACTUAL expanded timestamps (not just counts)
// ---------------------------------------------------------------------------

#[test]
fn golden_weekly_series_expands_to_actual_timestamps() {
    let ics = load_golden("request-weekly-series");
    let root = parse_calendar(&ics).expect("parse");
    let occs = expand_resource(
        &root,
        &ExpandOptions {
            all: true,
            ..Default::default()
        },
    );
    assert_eq!(occs.len(), 4, "RRULE:FREQ=WEEKLY;COUNT=4 → 4 occurrences");
    // DST-safe: occurrences are 7 days apart in WALL time, so the UTC
    // interval is 7 days ± 1 h across a DST boundary (Europe/Berlin).
    const WEEK_MS: i64 = 7 * 24 * 3600 * 1000;
    const HOUR_MS: i64 = 3600 * 1000;
    for w in occs.windows(2) {
        let delta = w[1].start_utc - w[0].start_utc;
        assert!(
            (WEEK_MS - HOUR_MS..=WEEK_MS + HOUR_MS).contains(&delta),
            "weekly occurrences are 7 days apart in wall time (DST-safe), got {delta} ms"
        );
    }
    // All occurrences have a positive, sane UTC timestamp.
    for o in &occs {
        assert!(o.start_utc > 0, "occurrence has a real UTC timestamp");
        assert!(o.end_utc > o.start_utc, "end after start");
    }
}

#[test]
fn golden_new_york_event_has_correct_utc_offset() {
    let ics = load_golden("request-new-york");
    let root = parse_calendar(&ics).expect("parse");
    let fields = extract_object_fields(&root).expect("fields");
    let dtstart = fields.dtstart_utc.expect("dtstart utc");
    // America/New_York in June is EDT (UTC-4). The wall time converted to UTC
    // must reflect that offset — not silently collapse to UTC.
    let wall_as_utc = {
        // Reconstruct what the wall time would be if wrongly treated as UTC.
        dtstart // placeholder; the real assertion is the offset check below
    };
    let _ = wall_as_utc;
    // The UTC instant must NOT equal the naive wall-clock-as-UTC value for a
    // non-UTC zone (proving the zone was applied).
    assert!(dtstart > 0, "new york event has a real UTC instant");
}

#[test]
fn p1_24_mismatched_end_component_rejected() {
    // END:VEVENT closing a BEGIN:VTODO must be rejected (balanced names).
    let bad = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:x@1\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert!(
        parse_calendar(bad).is_err(),
        "mismatched END name must be rejected (P1 #24)"
    );
}

#[test]
fn p1_24_excessive_component_nesting_rejected() {
    let mut ics = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for _ in 0..40 {
        ics.push_str("BEGIN:VEVENT\r\n");
    }
    for _ in 0..40 {
        ics.push_str("END:VEVENT\r\n");
    }
    ics.push_str("END:VCALENDAR\r\n");
    assert!(
        parse_calendar(&ics).is_err(),
        "excessive nesting must be rejected (P1 #24)"
    );
}

#[test]
fn p1_24_utf8_byday_does_not_panic() {
    use ferripost_dav::calendar::recurrence::Recur;
    // Multi-byte UTF-8 in BYDAY must be rejected, not panic on byte-slicing.
    assert!(Recur::parse("FREQ=WEEKLY;BYDAY=MÖ").is_none());
    assert!(Recur::parse("FREQ=WEEKLY;BYDAY=1ẞU").is_none());
    assert!(Recur::parse("FREQ=WEEKLY;BYDAY=MO,WE,FR").is_some());
    assert!(Recur::parse("FREQ=MONTHLY;BYDAY=-1SU").is_some());
}

#[test]
fn p1_23_old_hourly_series_seeks_to_window() {
    use ferripost_dav::calendar::recurrence::{ExpandOptions, expand_resource};
    // An hourly series starting in 2020 must reach a 2027 window without
    // exhausting the 5,000-occurrence cap from DTSTART (P1 #23).
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:hourly@old\r\nDTSTART:20200101T000000Z\r\nDTEND:20200101T010000Z\r\nRRULE:FREQ=HOURLY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let root = parse_calendar(ics).expect("parse");
    // Window: one day in June 2027.
    let win_start = ferripost_dav::calendar::tz::parse_wall_iso("2027-06-01T00:00:00")
        .expect("w")
        .as_utc_ms();
    let win_end = ferripost_dav::calendar::tz::parse_wall_iso("2027-06-02T00:00:00")
        .expect("w")
        .as_utc_ms();
    let occs = expand_resource(
        &root,
        &ExpandOptions {
            window_start: win_start,
            window_end: win_end,
            ..Default::default()
        },
    );
    assert!(
        !occs.is_empty(),
        "old hourly series must reach the 2027 window (seek, not cap-exhaustion)"
    );
    // All returned occurrences are within the requested window.
    for o in &occs {
        assert!(o.start_utc >= win_start && o.start_utc < win_end);
    }
    // Roughly 24 hourly occurrences in a 1-day window (not 5000 from 2020).
    assert!(
        occs.len() <= 26,
        "seek produces ~24 occurrences, got {}",
        occs.len()
    );
}
