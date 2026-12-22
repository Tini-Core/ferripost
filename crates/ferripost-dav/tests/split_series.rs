//! Splitting a series at a meeting: what each part keeps.

use ferripost_dav::calendar::{
    DeleteResult, EditScope, EventPatch, UpdateArgs, delete_from_ics, update_ics,
};

/// Ten daily meetings; the second was moved, the third deleted, the eighth
/// deleted. The exception comes first in the file, as some servers write it.
const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n\
BEGIN:VEVENT\r\nUID:s\r\nRECURRENCE-ID:20260107T090000Z\r\nDTSTART:20260107T120000Z\r\nDTEND:20260107T130000Z\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:s\r\nDTSTART:20260101T090000Z\r\nDTEND:20260101T100000Z\r\n\
RRULE:FREQ=DAILY;COUNT=10\r\nEXDATE:20260103T090000Z,20260108T090000Z\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:s\r\nRECURRENCE-ID:20260102T090000Z\r\nDTSTART:20260102T120000Z\r\nDTEND:20260102T130000Z\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";
const SPLIT: &str = "20260106T090000Z";

#[test]
fn both_parts_together_are_the_old_series() {
    let args = UpdateArgs {
        scope: EditScope::Following,
        recurrence_id: Some(SPLIT.into()),
        patch: EventPatch {
            summary: Some("Later".into()),
            ..EventPatch::default()
        },
    };
    let result = update_ics(SERIES, &args, 0, "later").expect("split");
    let later = result.created.expect("later part");
    assert_eq!(later.uid, "later");
    assert!(later.ics.contains("COUNT=5"), "{}", later.ics);
    assert!(later.ics.contains("EXDATE:20260108T090000Z"));
    assert!(later.ics.contains("RECURRENCE-ID:20260107T090000Z"));
    assert!(result.ics.contains("EXDATE:20260103T090000Z"));
    assert!(result.ics.contains("RECURRENCE-ID:20260102T090000Z"));
    assert!(!result.ics.contains("20260107T"));
}

#[test]
fn deleting_the_rest_shortens_the_series_itself() {
    let result = delete_from_ics(SERIES, EditScope::Following, Some(SPLIT), 0, false);
    let Ok(DeleteResult::Update(ics)) = result else {
        panic!("the first meetings stay");
    };
    assert!(
        ics.contains("RRULE:FREQ=DAILY;UNTIL=20260106T085959Z"),
        "{ics}"
    );
    assert!(ics.contains("RECURRENCE-ID:20260102T090000Z"));
    assert!(!ics.contains("20260107T"));
}
