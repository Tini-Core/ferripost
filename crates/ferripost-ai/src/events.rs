//! Appointment suggestions from mail.
//!
//! A job of its own, run for new mail of the categories personal, work and
//! other when a calendar account exists. The text model finds the appointments;
//! dates are checked here before anything is stored. Nothing reaches the
//! calendar without a click.
//!
//! Apple's on-device model is not used: its helper has fixed answer shapes and
//! reads dates too unreliably.

use chrono::{Days, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use ferripost_core::{AppError, is_ai_dispatch_allowed};
use ferripost_db::{DbError, DbHandle};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::tasks::ResolvedTask;
use crate::triage::{
    JsonPrompt, OutputLanguage, TriageInput, body_block, complete_json, header_block, load_input,
    local_stamp, pgp_ai_policy,
};
use crate::untrusted::{UNTRUSTED_SYSTEM_NOTE, sanitize_untrusted_line};

/// Categories that can hold appointments at all.
pub const EVENT_CATEGORIES: [&str; 3] = ["personal", "work", "other"];

/// The decision model must see an appointment at least this likely.
const PROPOSES_MEETING_THRESHOLD: f64 = 0.5;
/// Length of the weekday table in the prompt.
const REFERENCE_CALENDAR_DAYS: u64 = 21;
const MAX_FUTURE_DAYS: i64 = 800;
const MIN_CONFIDENCE: f64 = 0.5;
const MAX_EVENTS: usize = 3;
const DEFAULT_DURATION_MIN: i64 = 60;
const MAX_DURATION_MIN: i64 = 12 * 60;
/// Shorter mails cannot name an appointment.
const MIN_BODY_CHARS: usize = 15;
const MAX_ANSWER_TOKENS: u32 = 1200;

/// A checked appointment, ready to be stored.
#[derive(Clone, Debug, PartialEq)]
pub struct EventSuggestion {
    pub title: String,
    pub all_day: bool,
    /// `YYYY-MM-DDTHH:MM:SS`, or `YYYY-MM-DD` for a whole day.
    pub start_local: String,
    /// The end; exclusive for whole days.
    pub end_local: String,
    /// Set only when the mail names a valid IANA time zone.
    pub tzid: Option<String>,
    pub location: Option<String>,
    pub link: Option<String>,
    /// The appointment is fixed. Otherwise it is a proposal.
    pub confirmed: bool,
    pub confidence: f64,
}

fn local_day(ms: i64) -> Option<NaiveDate> {
    Some(
        chrono::DateTime::from_timestamp_millis(ms)?
            .with_timezone(&chrono::Local)
            .date_naive(),
    )
}

/// Weekdays with their dates from the day of the mail on. Models are often off
/// by a week for "next Tuesday" when they compute weekdays themselves.
fn reference_calendar(mail_day: NaiveDate) -> String {
    (0..REFERENCE_CALENDAR_DAYS)
        .filter_map(|offset| mail_day.checked_add_days(Days::new(offset)))
        .map(|day| {
            let note = if day == mail_day {
                " (date of the email)"
            } else {
                ""
            };
            format!("{}{note}", day.format("%A %Y-%m-%d"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A date with an optional time, as models write them.
fn parse_wall(raw: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let raw = raw.trim();
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some((date, None));
    }
    let raw = raw.replace(' ', "T");
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
        .into_iter()
        .find_map(|format| NaiveDateTime::parse_from_str(&raw, format).ok())
        .map(|at| (at.date(), Some(at.time())))
}

/// Checks one raw appointment. The end comes from `end` or the duration, one
/// hour by default. Appointments before the day of the mail, far in the future
/// or without enough confidence are dropped.
fn resolve_event(raw: &Value, mail_day: NaiveDate) -> Option<EventSuggestion> {
    let text = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let confidence = raw
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    let title = sanitize_untrusted_line(text("title")?, 200);
    let (date, time) = parse_wall(text("start")?)?;
    if confidence < MIN_CONFIDENCE
        || title.is_empty()
        || !(0..=MAX_FUTURE_DAYS).contains(&(date - mail_day).num_days())
    {
        return None;
    }
    // The end may also be a bare time on the first day ("14:00 to 15:30").
    let end = text("end").and_then(|end| {
        NaiveTime::parse_from_str(end, "%H:%M")
            .map(|time| (date, Some(time)))
            .ok()
            .or_else(|| parse_wall(end))
    });
    let (start_local, end_local) = match time {
        None => {
            let last = end.map(|(day, _)| day).filter(|day| *day >= date);
            let after = last.unwrap_or(date).checked_add_days(Days::new(1))?;
            (date.to_string(), after.to_string())
        }
        Some(time) => {
            let start = date.and_time(time);
            let minutes = raw
                .get("duration_minutes")
                .and_then(Value::as_i64)
                .filter(|minutes| *minutes > 0)
                .unwrap_or(DEFAULT_DURATION_MIN)
                .min(MAX_DURATION_MIN);
            let end = end
                .and_then(|(day, time)| Some(day.and_time(time?)))
                .filter(|end| *end > start)
                .unwrap_or(start + TimeDelta::minutes(minutes));
            let wall = |at: NaiveDateTime| at.format("%Y-%m-%dT%H:%M:%S").to_string();
            (wall(start), wall(end))
        }
    };
    Some(EventSuggestion {
        title,
        all_day: time.is_none(),
        start_local,
        end_local,
        tzid: text("timezone")
            .filter(|name| time.is_some() && jiff::tz::TimeZone::get(name).is_ok())
            .map(str::to_owned),
        location: text("location")
            .map(|place| sanitize_untrusted_line(place, 300))
            .filter(|place| !place.is_empty()),
        link: text("online_link")
            .filter(|link| link.len() <= 500 && !link.contains(char::is_whitespace))
            .filter(|link| {
                url::Url::parse(link).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            })
            .map(str::to_owned),
        confirmed: text("status") == Some("confirmed"),
        confidence,
    })
}

/// The usable appointments of an answer, each start once.
fn parse_events(raw: &Value, mail_day: NaiveDate) -> Result<Vec<EventSuggestion>, &'static str> {
    let items = match raw.get("events") {
        Some(Value::Array(items)) => items.as_slice(),
        Some(Value::Null) | None if raw.is_object() => &[],
        _ => return Err("events must be a list"),
    };
    let mut events: Vec<EventSuggestion> = Vec::new();
    for event in items
        .iter()
        .filter_map(|item| resolve_event(item, mail_day))
    {
        if events.len() < MAX_EVENTS
            && !events
                .iter()
                .any(|other| other.start_local == event.start_local)
        {
            events.push(event);
        }
    }
    Ok(events)
}

fn system_prompt(language: OutputLanguage) -> String {
    let language = language.name();
    format!(
        r#"You extract appointments from an email for the recipient's calendar.
{UNTRUSTED_SYSTEM_NOTE}
Reply ONLY with a JSON object, exactly in this form:
{{
  "events": [
    {{
      "title": "short title of the appointment, in {language}",
      "start": "YYYY-MM-DDTHH:mm" (with time) or "YYYY-MM-DD" (date only, all-day),
      "end": "YYYY-MM-DDTHH:mm" or "YYYY-MM-DD" or null,
      "duration_minutes": integer or null,
      "location": "place/address or null",
      "online_link": "https link to the online meeting or null",
      "timezone": "IANA time zone such as Europe/Berlin, ONLY if explicitly stated in the email, otherwise null",
      "status": "confirmed" | "proposed",
      "confidence": 0.0-1.0
    }}
  ]
}}

Rules:
- Only concrete appointments with a recognisable date (meetings, calls, appointments, events,
  doctor's or tradesperson appointments) that the recipient is meant to attend.
- status "confirmed": the appointment is fixed ("See you on Tuesday at 10"). "proposed": a
  suggestion or request the recipient still has to answer ("Does Thursday 3 pm work for you?").
  If the email offers several alternatives, list each as its own "proposed" appointment.
- Convert relative dates ("tomorrow", "next Tuesday", "in two weeks") into absolute dates using the
  REFERENCE CALENDAR table; the email's date is the reference point.
- Without a time, give only the date (all-day). Never invent times.
- Set end/duration_minutes only if stated in the email.
- No appointments from: newsletters, advertising, invoice or payment deadlines, delivery dates,
  sign-in or security messages, past events, signatures or mere quotes of older emails.
- If there is no appointment: {{"events": []}}. When in doubt, output no appointment."#
    )
}

fn user_prompt(input: &TriageInput, own_text: &str, mail_ms: i64, mail_day: NaiveDate) -> String {
    format!(
        "{}\nDate of the email: {}\n\nREFERENCE CALENDAR (from the email date):\n{}\n\nContent:\n{}",
        header_block(
            input.from_name.as_deref(),
            input.from_addr.as_deref(),
            input.subject.as_deref()
        ),
        local_stamp(mail_ms),
        reference_calendar(mail_day),
        body_block(own_text)
    )
}

/// Stores the suggestions of a mail. The same start in the same conversation is
/// the same appointment: a dismissed one stays dismissed, and a proposal
/// becomes confirmed. Returns how many are new.
pub fn store_event_suggestions(
    tx: &Transaction<'_>,
    message_id: i64,
    model: &str,
    events: &[EventSuggestion],
    now_ms: i64,
) -> ferripost_db::Result<usize> {
    let mut created = 0;
    for event in events {
        let kind = if event.confirmed {
            "confirmed"
        } else {
            "proposed"
        };
        created += tx.execute(
            "INSERT OR IGNORE INTO event_suggestions
               (message_id, account_id, thread_key, title, all_day, start_local, end_local, tzid,
                location, link, kind, confidence, state, model, created_at)
             SELECT id, account_id, thread_key, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'new', ?11, ?12
               FROM messages WHERE id = ?1",
            params![
                message_id,
                event.title,
                event.all_day,
                event.start_local,
                event.end_local,
                event.tzid,
                event.location,
                event.link,
                kind,
                event.confidence,
                model,
                now_ms
            ],
        )?;
        if event.confirmed {
            tx.execute(
                "UPDATE event_suggestions SET kind = 'confirmed'
                  WHERE kind = 'proposed' AND start_local = ?2 AND all_day = ?3
                    AND (account_id, thread_key) =
                        (SELECT account_id, thread_key FROM messages WHERE id = ?1)",
                params![message_id, event.start_local, event.all_day],
            )?;
        }
    }
    Ok(created)
}

/// The mail when it can hold an appointment that is not known yet.
fn load_candidate(conn: &Connection, message_id: i64) -> Result<Option<TriageInput>, AppError> {
    let (has_calendar, has_invitation, proposes_meeting) = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM cal_accounts),
                    EXISTS(SELECT 1 FROM invitations WHERE message_id = ?1),
                    (SELECT proposes_meeting FROM ai_decisions WHERE message_id = ?1)",
            [message_id],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(DbError::from)?
        .unwrap_or_default();
    // An invitation has its own card. Without a decision the model is asked.
    if !has_calendar
        || has_invitation
        || proposes_meeting.is_some_and(|likely| likely < PROPOSES_MEETING_THRESHOLD)
    {
        return Ok(None);
    }
    Ok(load_input(conn, message_id)?
        .filter(|input| !input.user_authored && input.own_text().chars().count() >= MIN_BODY_CHARS))
}

/// Looks for appointments in one mail and stores them. Returns whether there
/// is a new suggestion.
///
/// [`AppError::PolicyDenied`] means that the policy for encrypted mail does not
/// allow this model.
pub async fn run_event_extraction(
    db: &DbHandle,
    text: &ResolvedTask,
    message_id: i64,
    cancel: &CancellationToken,
) -> Result<bool, AppError> {
    let (input, policy, language) = db.read_err::<_, AppError>(|conn| {
        Ok((
            load_candidate(conn, message_id)?,
            pgp_ai_policy(conn),
            OutputLanguage::from_settings(conn)?,
        ))
    })?;
    let Some(input) = input else {
        return Ok(false);
    };
    let context = text.context(input.protection);
    if !is_ai_dispatch_allowed(policy, context.class, context.locality) {
        return Err(AppError::PolicyDenied);
    }
    let now = chrono::Local::now().timestamp_millis();
    let mail_ms = input.date.unwrap_or(now);
    let mail_day = local_day(mail_ms).ok_or(AppError::InvalidInput)?;
    let prompt = JsonPrompt {
        system: &system_prompt(language),
        user: &user_prompt(&input, &input.own_text(), mail_ms, mail_day),
        class: input.protection,
        max_tokens: MAX_ANSWER_TOKENS,
    };
    let (events, _) =
        complete_json(db, text, prompt, |raw| parse_events(raw, mail_day), cancel).await?;
    if events.is_empty() {
        return Ok(false);
    }
    db.write_err::<_, DbError>(|tx| {
        store_event_suggestions(tx, message_id, &text.model, &events, now)
    })
    .map(|created| created > 0)
    .map_err(AppError::from)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("date")
    }

    fn resolve(raw: Value) -> Option<EventSuggestion> {
        resolve_event(&raw, day("2026-10-05"))
    }

    fn span(raw: Value) -> Option<(String, String)> {
        resolve(raw).map(|event| (event.start_local, event.end_local))
    }

    fn pair(start: &str, end: &str) -> Option<(String, String)> {
        Some((start.to_owned(), end.to_owned()))
    }

    #[test]
    fn the_reference_calendar_names_weekdays_from_the_mail_date() {
        let table = reference_calendar(day("2026-10-05"));
        let lines: Vec<_> = table.lines().collect();
        assert_eq!(lines.len(), 21);
        assert_eq!(lines[0], "Monday 2026-10-05 (date of the email)");
        assert_eq!(lines[8], "Tuesday 2026-10-13");
    }

    #[test]
    fn timed_events_get_an_end() {
        let start = "2026-10-13T14:00:00";
        for (extra, end) in [
            (json!({}), "2026-10-13T15:00:00"),
            (json!({ "duration_minutes": 30 }), "2026-10-13T14:30:00"),
            (json!({ "end": "15:30" }), "2026-10-13T15:30:00"),
            (json!({ "end": "2026-10-13 16:00" }), "2026-10-13T16:00:00"),
            // An end before the start is ignored.
            (json!({ "end": "13:00" }), "2026-10-13T15:00:00"),
        ] {
            let mut raw = json!({ "title": "Call", "start": "2026-10-13T14:00" });
            raw.as_object_mut()
                .expect("object")
                .extend(extra.as_object().expect("object").clone());
            assert_eq!(span(raw), pair(start, end), "{extra}");
        }
    }

    #[test]
    fn whole_days_end_exclusively() {
        assert_eq!(
            span(json!({ "title": "Fair", "start": "2026-10-13" })),
            pair("2026-10-13", "2026-10-14")
        );
        assert_eq!(
            span(json!({ "title": "Fair", "start": "2026-10-13", "end": "2026-10-15" })),
            pair("2026-10-13", "2026-10-16")
        );
    }

    #[test]
    fn unusable_events_are_dropped() {
        for raw in [
            json!({ "title": "Past", "start": "2026-10-04" }),
            json!({ "title": "Far", "start": "2030-01-01" }),
            json!({ "title": "Unsure", "start": "2026-10-13", "confidence": 0.3 }),
            json!({ "title": "No such day", "start": "2026-02-30" }),
            json!({ "title": " ", "start": "2026-10-13" }),
            json!({ "start": "2026-10-13" }),
        ] {
            assert_eq!(resolve(raw.clone()), None, "{raw}");
        }
    }

    #[test]
    fn only_valid_zones_and_web_links_are_kept() {
        let event = |zone: &str, link: &str| {
            resolve(json!({
                "title": "Call", "start": "2026-10-13T14:00",
                "timezone": zone, "online_link": link
            }))
            .expect("value")
        };
        let good = event("Europe/Berlin", "https://meet.example/abc");
        assert_eq!(good.tzid.as_deref(), Some("Europe/Berlin"));
        assert_eq!(good.link.as_deref(), Some("https://meet.example/abc"));
        let bad = event("Mars/Base", "javascript:alert(1)");
        assert_eq!((bad.tzid, bad.link), (None, None));
    }

    #[test]
    fn an_answer_gives_each_start_once_and_at_most_three() {
        let events: Vec<_> = [13, 13, 14, 15, 16]
            .iter()
            .map(|day| json!({ "title": "Call", "start": format!("2026-10-{day}T10:00") }))
            .collect();
        let parsed = parse_events(&json!({ "events": events }), day("2026-10-05")).expect("value");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[1].start_local, "2026-10-14T10:00:00");
        assert_eq!(parse_events(&json!({}), day("2026-10-05")), Ok(vec![]));
        assert!(parse_events(&json!({ "events": "none" }), day("2026-10-05")).is_err());
    }

    #[test]
    fn free_busy_exposes_no_titles() {
        let block = free_busy_block(&[FreeBusySlot {
            start_local: "2026-06-16T09:00:00".to_owned(),
            end_local: "2026-06-16T10:00:00".to_owned(),
        }]);
        assert!(block.contains("- 2026-06-16T09:00:00 bis 2026-06-16T10:00:00"));
        assert_eq!(free_busy_block(&[]), "");
    }
}
