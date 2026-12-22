//! Appointments found in mails, waiting for a click. The analysis stores them
//! (`event_suggestions`); here they are listed, put into the calendar or
//! dismissed. Their text comes from mails: plain text only.

use ferripost_core::Language;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::events::create_event;
use super::mailer::{SchedulingError, refuse};
use super::meeting::suggest_calendar_id;
use super::scheduling::SchedulingOptions;
use crate::calendar::{EventPatch, EventTimePatch, Zone};

/// A suggestion as the card shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventSuggestionView {
    pub id: i64,
    pub message_id: i64,
    pub title: String,
    pub all_day: bool,
    /// Wall time `YYYY-MM-DDTHH:mm:ss`, or `YYYY-MM-DD` for a whole day.
    pub start_local: String,
    /// The end; exclusive for whole days.
    pub end_local: String,
    /// The zone the mail names; else the user's.
    pub tzid: Option<String>,
    pub location: Option<String>,
    pub link: Option<String>,
    /// The mail says it is fixed. Otherwise it proposes it.
    pub confirmed: bool,
    /// In the calendar, or handed over to the editor.
    pub accepted: bool,
    pub object_id: Option<i64>,
    /// Where the event would go; `None` without a writable calendar.
    pub calendar_id: Option<i64>,
}

const COLUMNS: &str = "id, message_id, title, all_day, start_local, end_local, tzid, location, \
                       link, kind = 'confirmed', state = 'accepted', cal_object_id";

fn view(row: &Row<'_>) -> rusqlite::Result<EventSuggestionView> {
    Ok(EventSuggestionView {
        id: row.get(0)?,
        message_id: row.get(1)?,
        title: row.get(2)?,
        all_day: row.get(3)?,
        start_local: row.get(4)?,
        end_local: row.get(5)?,
        tzid: row.get(6)?,
        location: row.get(7)?,
        link: row.get(8)?,
        confirmed: row.get(9)?,
        accepted: row.get(10)?,
        object_id: row.get(11)?,
        calendar_id: None,
    })
}

/// The suggestions of a mail that are not dismissed. Open ones disappear
/// after their day; `today` is `YYYY-MM-DD`.
pub fn event_suggestions_of_message(
    db: &Connection,
    message_id: i64,
    today: &str,
) -> Result<Vec<EventSuggestionView>, SchedulingError> {
    let mut found = db
        .prepare_cached(&format!(
            "SELECT {COLUMNS} FROM event_suggestions
             WHERE message_id = ?1 AND state != 'dismissed'
               AND (state = 'accepted' OR substr(start_local, 1, 10) >= ?2)
             ORDER BY start_local"
        ))?
        .query_map(params![message_id, today], view)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !found.is_empty() {
        let calendar_id = calendar_for(db, message_id)?;
        for suggestion in &mut found {
            suggestion.calendar_id = calendar_id;
        }
    }
    Ok(found)
}

fn calendar_for(db: &Connection, message_id: i64) -> Result<Option<i64>, SchedulingError> {
    let account_id: i64 = db.query_row(
        "SELECT account_id FROM messages WHERE id = ?1",
        [message_id],
        |row| row.get(0),
    )?;
    Ok(suggest_calendar_id(db, account_id, None)?)
}

/// Puts a suggestion into the calendar. Returns its title and the calendar.
/// A second click finds the event that is already there.
pub fn accept_event_suggestion(
    db: &Connection,
    id: i64,
    uid: &str,
    lang: Language,
    now_ms: i64,
) -> Result<(String, Option<i64>), SchedulingError> {
    let found = db
        .query_row(
            &format!("SELECT {COLUMNS} FROM event_suggestions WHERE id = ?1"),
            [id],
            view,
        )
        .optional()?;
    let Some(suggestion) = found else {
        return refuse(
            "Terminvorschlag nicht gefunden",
            "Event suggestion not found",
        );
    };
    if suggestion.accepted && suggestion.object_id.is_some() {
        return Ok((suggestion.title, None));
    }
    let Some(calendar_id) = calendar_for(db, suggestion.message_id)? else {
        return refuse(
            "Kein Kalender mit Schreibzugriff",
            "No calendar you can write to",
        );
    };
    let subject: Option<String> = db.query_row(
        "SELECT subject FROM messages WHERE id = ?1",
        [suggestion.message_id],
        |row| row.get(0),
    )?;
    let title = suggestion.title.clone();
    let patch = patch_from(suggestion, subject.as_deref(), lang);
    let object_id = create_event(
        db,
        calendar_id,
        uid,
        patch,
        &SchedulingOptions::default(),
        now_ms,
    )?;
    db.execute(
        "UPDATE event_suggestions SET state = 'accepted', cal_object_id = ?2 WHERE id = ?1",
        params![id, object_id],
    )?;
    Ok((title, Some(calendar_id)))
}

fn patch_from(
    suggestion: EventSuggestionView,
    subject: Option<&str>,
    lang: Language,
) -> EventPatch {
    let from_mail = match lang {
        Language::De => "Aus Mail",
        Language::En => "From mail",
    };
    let source = subject
        .filter(|subject| !subject.trim().is_empty())
        .map(|subject| format!("{from_mail}: {subject}"));
    let description: Vec<String> = suggestion.link.into_iter().chain(source).collect();
    let length = if suggestion.all_day { 10 } else { 19 };
    let cut = |local: &str| local.get(..length).unwrap_or(local).to_owned();
    let zone = suggestion.tzid.or_else(|| Some(Zone::system().id));
    EventPatch {
        summary: Some(suggestion.title),
        location: suggestion.location,
        description: (!description.is_empty()).then(|| description.join("\n")),
        time: Some(EventTimePatch {
            all_day: suggestion.all_day,
            start: cut(&suggestion.start_local),
            end: cut(&suggestion.end_local),
            tzid: zone.filter(|_| !suggestion.all_day),
        }),
        ..EventPatch::default()
    }
}

/// Keeps the entry, so that the same appointment is not suggested again.
pub fn dismiss_event_suggestion(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE event_suggestions SET state = 'dismissed' WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// The user saved the event from the editor.
pub fn settle_event_suggestion(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE event_suggestions SET state = 'accepted' WHERE id = ?1 AND state = 'new'",
        [id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ferripost_test_harness::TestDb;

    use super::*;

    const NOW: i64 = 1_790_000_000_000;

    fn setup(writable: bool) -> (TestDb, i64) {
        let mut db = TestDb::open_in_memory().expect("database");
        let account = db.seed_account("me").expect("account").0.get();
        let folder = db
            .seed_folder(account.try_into().expect("id"), "INBOX")
            .expect("folder");
        let message = db.seed_message(folder, 1, "Lunch").expect("mail").0.get();
        db.conn
            .execute_batch(&format!(
                "INSERT INTO cal_accounts(id, name, server_url, home_url, username, state, created_at)
                   VALUES (1, 'c', 'https://dav.example.invalid', 'https://dav.example.invalid/h', 'me', 'idle', 0);
                 INSERT INTO calendars(id, account_id, url, display_name, read_only)
                   VALUES (7, 1, 'https://dav.example.invalid/h/7/', 'Own', {});
                 INSERT INTO event_suggestions(id, message_id, account_id, thread_key, title, all_day,
                   start_local, end_local, tzid, location, link, kind, created_at)
                 VALUES
                   (1, {message}, {account}, 't', 'Lunch', 0, '2026-10-06T12:00:00', '2026-10-06T13:00:00',
                    'Europe/London', 'Canteen', 'https://example.invalid/menu', 'confirmed', 0),
                   (2, {message}, {account}, 't', 'Trip', 1, '2026-10-08', '2026-10-10', NULL, NULL, NULL, 'proposed', 0);",
                i32::from(!writable)
            ))
            .expect("rows");
        (db, message)
    }

    #[test]
    fn open_suggestions_disappear_after_their_day() {
        let (db, message) = setup(true);
        let titles = |today: &str| -> Vec<String> {
            event_suggestions_of_message(&db.conn, message, today)
                .expect("list")
                .into_iter()
                .map(|suggestion| suggestion.title)
                .collect()
        };
        assert_eq!(titles("2026-10-06"), ["Lunch", "Trip"]);
        assert_eq!(titles("2026-10-07"), ["Trip"]);
        dismiss_event_suggestion(&db.conn, 2).expect("dismiss");
        assert!(titles("2026-10-07").is_empty());
        settle_event_suggestion(&db.conn, 1).expect("settle");
        assert_eq!(titles("2026-12-01"), ["Lunch"]);
    }

    #[test]
    fn accepting_creates_the_event_once() {
        let (db, message) = setup(true);
        let (title, calendar) =
            accept_event_suggestion(&db.conn, 1, "a@x", Language::En, NOW).expect("accept");
        assert_eq!((title.as_str(), calendar), ("Lunch", Some(7)));
        let (_, again) =
            accept_event_suggestion(&db.conn, 1, "b@x", Language::En, NOW).expect("again");
        assert_eq!(again, None);
        let ics: Vec<String> = db
            .conn
            .prepare("SELECT ics FROM cal_objects")
            .expect("query")
            .query_map([], |row| row.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("ics");
        let [ics] = ics.as_slice() else {
            panic!("one event, got {}", ics.len());
        };
        assert!(
            ics.contains("DTSTART;TZID=Europe/London:20261006T120000"),
            "{ics}"
        );
        assert!(ics.contains("LOCATION:Canteen"), "{ics}");
        assert!(ics.contains("From mail: "), "{ics}");
        let shown = event_suggestions_of_message(&db.conn, message, "2026-10-06").expect("list");
        assert!(shown[0].accepted && shown[0].object_id.is_some());
    }

    #[test]
    fn whole_days_keep_their_exclusive_end() {
        let (db, _) = setup(true);
        accept_event_suggestion(&db.conn, 2, "a@x", Language::De, NOW).expect("accept");
        let ics: String = db
            .conn
            .query_row("SELECT ics FROM cal_objects", [], |row| row.get(0))
            .expect("ics");
        assert!(ics.contains("DTSTART;VALUE=DATE:20261008"), "{ics}");
        assert!(ics.contains("DTEND;VALUE=DATE:20261010"), "{ics}");
    }

    #[test]
    fn nothing_is_accepted_without_a_writable_calendar() {
        let (db, message) = setup(false);
        let shown = event_suggestions_of_message(&db.conn, message, "2026-10-06").expect("list");
        assert_eq!(shown[0].calendar_id, None);
        assert!(accept_event_suggestion(&db.conn, 1, "a@x", Language::En, NOW).is_err());
        let shown = event_suggestions_of_message(&db.conn, message, "2026-10-06").expect("list");
        assert!(!shown[0].accepted);
    }
}
