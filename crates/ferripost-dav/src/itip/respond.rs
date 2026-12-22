//! Carrying out the user's answer to an invitation: the calendar, and the
//! reply to the organizer.
//!
//! Where the calendar server answers invitations itself, changing the stored
//! event is the answer. Otherwise the event is stored so that the server
//! stays quiet (SCHEDULE-AGENT=CLIENT) and the reply goes out by mail.

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::answer_as::{chosen_answer_as, reply_sender};
use super::events::{delete_event, existing_event, writable_calendar};
use super::mailer::{SchedulingError, mail_language, refuse};
use super::occurrence::{answer_one_meeting, last_reply_was, record_occurrence_reply};
use super::{
    AnswerMail, AnswerMailKind, DeclinedInput, DeliveryState, ItipMail, ItipMethod, ItipOutbox,
    MailEvent, MailPerson, Partstat, ReplyError, ReplyOptions, RsvpPartstat, SchedulingOptions,
    Span, StoredCopyOptions, build_reply_ics, build_stored_copy, client_schedules,
    compare_revision, find_event_by_uid, forget_declined, list_delivery, mail_when,
    merge_invitation, my_addresses, my_partstat_in, organizer_of, record_declined,
    render_answer_mail, send_itip_mail, set_attendee_partstat, suggest_calendar_id, user_confirmed,
};
use crate::calendar::edit::{DeleteResult, EditScope, delete_from_ics};
use crate::calendar::ics::CalendarAttendee;
use crate::calendar::repo::{self, CalObjectRow};

/// An invitation as it was received (table `invitations`).
#[derive(Debug, Clone)]
pub struct StoredInvitation {
    pub id: i64,
    pub message_id: i64,
    pub uid: String,
    /// `None` for a method this version does not know.
    pub method: Option<ItipMethod>,
    pub sequence: i64,
    pub dtstamp: Option<i64>,
    pub organizer: Option<String>,
    pub organizer_name: Option<String>,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub tzid: Option<String>,
    pub rrule: Option<String>,
    pub recurrence_id: Option<String>,
    pub attendees: Vec<CalendarAttendee>,
    pub my_address: Option<String>,
    pub my_partstat: Option<String>,
    pub ics: String,
    pub state: String,
    pub responded_partstat: Option<String>,
    pub responded_at: Option<i64>,
}

impl StoredInvitation {
    pub(super) fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            message_id: row.get("message_id")?,
            uid: row.get("uid")?,
            method: ItipMethod::parse(&row.get::<_, String>("method")?),
            sequence: row.get("sequence")?,
            dtstamp: row.get("dtstamp")?,
            organizer: row.get("organizer")?,
            organizer_name: row.get("organizer_name")?,
            summary: row.get("summary")?,
            location: row.get("location")?,
            description: row.get("description")?,
            start_utc: row.get("start_utc")?,
            end_utc: row.get("end_utc")?,
            all_day: row.get("all_day")?,
            start_day: row.get("start_day")?,
            end_day: row.get("end_day")?,
            tzid: row.get("tzid")?,
            rrule: row.get("rrule")?,
            recurrence_id: row.get("recurrence_id")?,
            attendees: serde_json::from_str(&row.get::<_, String>("attendees_json")?)
                .unwrap_or_default(),
            my_address: row.get("my_address")?,
            my_partstat: row.get("my_partstat")?,
            ics: row.get("ics")?,
            state: row.get("state")?,
            responded_partstat: row.get("responded_partstat")?,
            responded_at: row.get("responded_at")?,
        })
    }

    pub(super) fn my_address(&self) -> Option<String> {
        self.my_address
            .as_deref()
            .map(str::to_ascii_lowercase)
            .filter(|address| !address.is_empty())
    }

    pub(super) fn span(&self) -> Option<Span> {
        let start_utc = self.start_utc?;
        Some(Span {
            start_utc,
            end_utc: self.end_utc.unwrap_or(start_utc),
            all_day: self.all_day,
            tzid: self.tzid.clone(),
        })
    }

    pub(super) fn revision(&self) -> Revision<'_> {
        Revision {
            uid: &self.uid,
            method: self.method,
            recurrence_id: self.recurrence_id.as_deref(),
            sequence: self.sequence,
            dtstamp: self.dtstamp,
        }
    }
}

/// Which version of an event a message is about.
#[derive(Debug, Clone, Copy)]
pub struct Revision<'a> {
    pub uid: &'a str,
    pub method: Option<ItipMethod>,
    pub recurrence_id: Option<&'a str>,
    pub sequence: i64,
    pub dtstamp: Option<i64>,
}

/// Whether a newer version, or a cancellation, of the same event is known.
pub fn is_outdated(
    db: &Connection,
    revision: &Revision<'_>,
    event: Option<&CalObjectRow>,
) -> rusqlite::Result<bool> {
    if !matches!(
        revision.method,
        Some(ItipMethod::Request | ItipMethod::Cancel)
    ) {
        return Ok(false);
    }
    if revision.recurrence_id.is_none()
        && event.is_some_and(|event| event.sequence > revision.sequence)
    {
        return Ok(true);
    }
    let mut others = db.prepare(
        "SELECT method = 'CANCEL', sequence, dtstamp FROM invitations
         WHERE uid = ?1 AND recurrence_id IS ?2 AND method IN ('REQUEST', 'CANCEL')",
    )?;
    let others = others.query_map(params![revision.uid, revision.recurrence_id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })?;
    for other in others {
        let (cancels, sequence, dtstamp): (bool, i64, Option<i64>) = other?;
        let newer = compare_revision(sequence, dtstamp, revision.sequence, revision.dtstamp);
        let cancelled = newer == 0 && cancels && revision.method == Some(ItipMethod::Request);
        if newer > 0 || cancelled {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn get_invitation(db: &Connection, id: i64) -> Result<StoredInvitation, SchedulingError> {
    let found = db
        .query_row(
            "SELECT * FROM invitations WHERE id = ?1",
            [id],
            StoredInvitation::from_row,
        )
        .optional()?;
    match found {
        Some(invitation) => Ok(invitation),
        None => refuse("Einladung nicht gefunden", "Invitation not found"),
    }
}

/// The account whose mail brought the invitation.
pub(super) fn receiving_account(db: &Connection, message_id: i64) -> Result<i64, SchedulingError> {
    let found = db
        .query_row(
            "SELECT account_id FROM messages WHERE id = ?1",
            [message_id],
            |row| row.get(0),
        )
        .optional()?;
    match found {
        Some(id) => Ok(id),
        None => refuse("Nachricht nicht gefunden", "Message not found"),
    }
}

pub(super) fn refuse_outdated<T>() -> Result<T, SchedulingError> {
    refuse(
        "Diese Einladung ist nicht mehr aktuell",
        "This invitation is out of date",
    )
}

pub(super) fn refuse_no_organizer<T>() -> Result<T, SchedulingError> {
    refuse(
        "Die Einladung nennt keinen Organisator",
        "The invitation names no organizer",
    )
}

/// What the user chose on the card.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Answer {
    #[serde(skip)]
    pub partstat: RsvpPartstat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Where the event goes when it is not in a calendar yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendar_id: Option<i64>,
    /// Do not tell the organizer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    /// RECURRENCE-ID: answer this one meeting of the series only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_as: Option<String>,
}

impl Answer {
    pub fn new(partstat: RsvpPartstat) -> Self {
        Self {
            partstat,
            ..Self::default()
        }
    }

    fn comment(&self) -> Option<&str> {
        self.comment
            .as_deref()
            .map(str::trim)
            .filter(|comment| !comment.is_empty())
    }
}

/// How an answer reaches the organizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsvpPath {
    Server,
    Mail,
}

pub(super) fn organizes(event: &CalObjectRow, mine: &std::collections::HashSet<String>) -> bool {
    organizer_of(&event.ics).is_some_and(|organizer| mine.contains(&organizer))
}

/// The server answers when it keeps the event with the user as a guest and
/// was not told to stay quiet. Then no mail may go out: the organizer would
/// hear twice.
pub fn rsvp_path(
    db: &Connection,
    invitation: &StoredInvitation,
) -> Result<RsvpPath, SchedulingError> {
    let Some(event) = find_event_by_uid(db, &invitation.uid)? else {
        return Ok(RsvpPath::Mail);
    };
    let mine = my_addresses(db)?;
    let schedules = match repo::get_calendar(db, event.calendar_id)? {
        Some(calendar) => repo::get_cal_account(db, calendar.account_id)?
            .is_some_and(|account| account.auto_schedule),
        None => false,
    };
    let guest = my_partstat_in(&event.ics, &mine, invitation.recurrence_id.as_deref()).1
        || my_partstat_in(&event.ics, &mine, None).1;
    Ok(
        if schedules && guest && !client_schedules(&event.ics) && !organizes(&event, &mine) {
            RsvpPath::Server
        } else {
            RsvpPath::Mail
        },
    )
}

/// What a reply needs to know about the invitation it answers.
pub(super) struct ReplySource<'a> {
    pub uid: &'a str,
    pub ics: &'a str,
    pub summary: Option<&'a str>,
    pub span: Option<Span>,
    pub organizer: &'a str,
    pub attendees: &'a [CalendarAttendee],
    pub my_address: &'a str,
    pub mail_account_id: i64,
    /// The answer is for this one meeting of a series.
    pub recurrence_id: Option<&'a str>,
}

/// The name the user is invited under.
pub(super) fn my_name(
    db: &Connection,
    attendees: &[CalendarAttendee],
    my_address: &str,
    mail_account_id: i64,
) -> rusqlite::Result<Option<String>> {
    let invited = attendees
        .iter()
        .find(|guest| guest.email.eq_ignore_ascii_case(my_address))
        .and_then(|guest| guest.name.clone());
    if invited.is_some() {
        return Ok(invited);
    }
    Ok(db
        .query_row(
            "SELECT display_name FROM accounts WHERE id = ?1",
            [mail_account_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// Sends the answer to the organizer by mail (METHOD:REPLY).
pub(super) fn send_reply(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    source: &ReplySource<'_>,
    partstat: RsvpPartstat,
    comment: Option<&str>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let lang = mail_language(db)?;
    let sender = reply_sender(db, source.my_address, source.mail_account_id)?;
    let name = my_name(
        db,
        source.attendees,
        source.my_address,
        source.mail_account_id,
    )?;
    let partstat = Partstat::from(partstat);
    let ics = build_reply_ics(
        source.ics,
        &ReplyOptions {
            attendee_email: source.my_address.to_owned(),
            attendee_name: name.clone(),
            partstat,
            comment: comment.map(str::to_owned),
            now_ms,
            recurrence_id: source.recurrence_id.map(str::to_owned),
            sent_by: sender.sent_by,
        },
    )
    .map_err(SchedulingError::Event)?;
    let content = render_answer_mail(
        &AnswerMail {
            kind: AnswerMailKind::Reply(partstat),
            event: MailEvent {
                title: source.summary.map(str::to_owned),
                when: source.span.as_ref().map(|span| mail_when(lang, span)),
                ..MailEvent::default()
            },
            speaker: MailPerson {
                name,
                email: source.my_address.to_owned(),
            },
            comment: comment.map(str::to_owned),
        },
        lang,
    );
    let mail = ItipMail {
        mail_account_id: sender.mail_account_id,
        uid: source.uid.to_owned(),
        to: vec![source.organizer.to_owned()],
        method: ItipMethod::Reply,
        ics,
        content,
    };
    send_itip_mail(db, outbox, &mail, now_ms)
}

/// Stores another version of an event and uploads it.
pub(super) fn replace_event(
    db: &Connection,
    event: &CalObjectRow,
    ics: &str,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let (calendar, _) = writable_calendar(db, event.calendar_id)?;
    repo::enqueue_update(db, event, &calendar, ics, now_ms)?;
    repo::materialize_instances(db, event.id, None)?;
    Ok(())
}

/// Where an accepted invitation goes.
pub(super) struct Placement<'a> {
    pub uid: &'a str,
    pub ics: &'a str,
    pub mail_account_id: i64,
    pub my_address: &'a str,
    pub calendar_id: Option<i64>,
}

/// Puts an invitation into the calendar: merged into the event that is there,
/// or as a new one in the chosen calendar, which is then remembered for the
/// receiving account.
pub(super) fn place_in_calendar(
    db: &Connection,
    place: &Placement<'_>,
    partstat: Partstat,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let mut mine = my_addresses(db)?;
    mine.insert(place.my_address.to_owned());
    let stored = build_stored_copy(
        place.ics,
        &StoredCopyOptions {
            my_addresses: mine,
            partstat: Some(partstat),
            schedule_agent_client: true,
        },
        &user_confirmed(),
    )
    .map_err(SchedulingError::Event)?;
    if let Some(event) = find_event_by_uid(db, place.uid)? {
        return replace_event(db, &event, &merge_invitation(&event.ics, &stored)?, now_ms);
    }
    let target = match place.calendar_id {
        Some(id) => Some(id),
        None => suggest_calendar_id(db, place.mail_account_id, Some(place.my_address))?,
    };
    let Some(target) = target else {
        return refuse(
            "Kein Kalender mit Schreibzugriff vorhanden",
            "No calendar you can write to",
        );
    };
    let (calendar, _) = writable_calendar(db, target)?;
    let id = repo::enqueue_create(db, &calendar, place.uid, &stored, now_ms)?;
    repo::materialize_instances(db, id, None)?;
    db.execute(
        "INSERT INTO cal_invite_calendar (mail_account_id, calendar_id, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(mail_account_id) DO UPDATE SET
           calendar_id = excluded.calendar_id, updated_at = excluded.updated_at",
        params![place.mail_account_id, target, now_ms],
    )?;
    Ok(())
}

/// Takes one meeting, or the whole event, out of the calendar without telling
/// anyone: the user is a guest.
pub(super) fn leave_event(
    db: &Connection,
    event_id: i64,
    recurrence_id: Option<&str>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let event = existing_event(db, event_id)?;
    let scope = match recurrence_id {
        Some(_) => EditScope::This,
        None => EditScope::All,
    };
    let left = delete_from_ics(&event.ics, scope, recurrence_id, now_ms, true)
        .map_err(|error| SchedulingError::Event(error.to_string()))?;
    match left {
        DeleteResult::Update(ics) => replace_event(db, &event, &ics, now_ms),
        DeleteResult::Delete => {
            let quiet = SchedulingOptions {
                notify: Some(false),
                message: None,
            };
            delete_event(db, event_id, EditScope::All, None, &quiet, now_ms).map(|_| ())
        }
    }
}

/// Notes the answer on all mails about the same event. `None`: the event is
/// back without an answer.
pub(super) fn mark_answered(
    db: &Connection,
    uid: &str,
    recurrence_id: Option<&str>,
    partstat: Option<RsvpPartstat>,
    silent: bool,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let state = if partstat.is_some() {
        "responded"
    } else {
        "new"
    };
    db.execute(
        "UPDATE invitations SET state = ?1, responded_partstat = ?2, responded_at = ?3
         WHERE uid = ?4 AND recurrence_id IS ?5 AND method = 'REQUEST'",
        params![
            state,
            partstat.map(RsvpPartstat::as_str),
            partstat.map(|_| now_ms),
            uid,
            recurrence_id
        ],
    )?;
    db.execute(
        "INSERT INTO cal_invite_state (invitation_id, silent)
           SELECT id, ?1 FROM invitations
            WHERE uid = ?2 AND recurrence_id IS ?3 AND method = 'REQUEST'
         ON CONFLICT(invitation_id) DO UPDATE SET silent = excluded.silent, error = NULL",
        params![silent, uid, recurrence_id],
    )?;
    Ok(())
}

/// Why the last reply for this event did not reach the organizer.
pub(super) fn reply_failure(db: &Connection, uid: &str) -> rusqlite::Result<Option<ReplyError>> {
    Ok(list_delivery(db, uid)?
        .into_iter()
        .find(|delivery| {
            delivery.method == "REPLY"
                && matches!(
                    delivery.state,
                    DeliveryState::Rejected | DeliveryState::Failed
                )
        })
        .map(|delivery| ReplyError {
            rejected: delivery.state == DeliveryState::Rejected,
            code: delivery.code,
            reason: delivery.detail,
        }))
}

fn was_silent(db: &Connection, invitation_id: i64) -> rusqlite::Result<bool> {
    Ok(db
        .query_row(
            "SELECT silent FROM cal_invite_state WHERE invitation_id = ?1",
            [invitation_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Carries out an answer. Runs in the caller's transaction.
pub fn respond_to_invitation(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    invitation_id: i64,
    answer: &Answer,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let mut invitation = get_invitation(db, invitation_id)?;
    if invitation.method != Some(ItipMethod::Request) {
        return refuse(
            "Auf diese Nachricht kann nicht geantwortet werden",
            "This message cannot be answered",
        );
    }
    let mail_account_id = receiving_account(db, invitation.message_id)?;
    let event = find_event_by_uid(db, &invitation.uid)?;
    if is_outdated(db, &invitation.revision(), event.as_ref())? {
        return refuse_outdated();
    }
    let path = rsvp_path(db, &invitation)?;
    // "Answer as": from now on the user's address in this invitation.
    let mut other_address = false;
    if let Some(wanted) = answer
        .answer_as
        .as_deref()
        .filter(|_| path == RsvpPath::Mail)
    {
        let address = chosen_answer_as(db, &invitation, mail_account_id, wanted)?;
        if invitation.my_address().as_ref() != Some(&address) {
            other_address = true;
            db.execute(
                "UPDATE invitations SET my_address = ?1 WHERE id = ?2",
                params![address, invitation.id],
            )?;
            invitation.my_address = Some(address);
        }
    }
    // A sync during the undo window can bring a copy the server manages. A
    // silent answer must never become an upload that tells the organizer.
    if answer.silent && path == RsvpPath::Server {
        return refuse(
            "Der Kalenderserver würde den Organisator benachrichtigen",
            "The calendar server would notify the organizer",
        );
    }
    let responder = Responder {
        db,
        outbox,
        invitation: &invitation,
        answer,
        path,
        mail_account_id,
        other_address,
        now_ms,
    };
    match answer.occurrence.as_deref() {
        Some(recurrence_id) => responder.answer_meeting(recurrence_id, event),
        None => responder.answer_event(event),
    }
}

struct Responder<'a> {
    db: &'a Connection,
    outbox: &'a dyn ItipOutbox,
    invitation: &'a StoredInvitation,
    answer: &'a Answer,
    path: RsvpPath,
    mail_account_id: i64,
    /// "Answer as" changed the address, so the answer goes out again.
    other_address: bool,
    now_ms: i64,
}

impl Responder<'_> {
    /// The same answer again is only sent with a new comment or address, or
    /// when the last reply did not get through.
    fn is_repeated(&self) -> rusqlite::Result<bool> {
        let invitation = self.invitation;
        Ok(invitation.state == "responded"
            && invitation.responded_partstat.as_deref() == Some(self.answer.partstat.as_str())
            && self.answer.comment().is_none()
            && !self.other_address
            && was_silent(self.db, invitation.id)? == self.answer.silent
            && reply_failure(self.db, &invitation.uid)?.is_none())
    }

    fn by_mail(&self) -> bool {
        self.path == RsvpPath::Mail && !self.answer.silent
    }

    fn answer_event(&self, event: Option<CalObjectRow>) -> Result<(), SchedulingError> {
        if self.is_repeated()? {
            return Ok(());
        }
        let (db, invitation, partstat) = (self.db, self.invitation, self.answer.partstat);
        let recurrence_id = invitation.recurrence_id.as_deref();
        if let (RsvpPath::Server, Some(event)) = (self.path, &event) {
            if partstat == RsvpPartstat::Declined {
                // Removing the event is the decline (RFC 6638 §3.2.2.2).
                self.decline(Some(event))?;
            } else {
                let answered = set_attendee_partstat(
                    &event.ics,
                    &my_addresses(db)?,
                    partstat.as_str(),
                    recurrence_id,
                    &user_confirmed(),
                );
                if answered.changed {
                    replace_event(db, event, &answered.ics, self.now_ms)?;
                }
            }
            mark_answered(
                db,
                &invitation.uid,
                recurrence_id,
                Some(partstat),
                false,
                self.now_ms,
            )?;
            return Ok(());
        }
        let Some(my_address) = invitation.my_address() else {
            return refuse(
                "Deine Adresse wurde in der Einladung nicht gefunden",
                "Your address is not in the invitation",
            );
        };
        let Some(organizer) = invitation.organizer.as_deref() else {
            return refuse_no_organizer();
        };
        if partstat == RsvpPartstat::Declined {
            self.decline(event.as_ref())?;
        } else {
            let place = Placement {
                uid: &invitation.uid,
                ics: &invitation.ics,
                mail_account_id: self.mail_account_id,
                my_address: &my_address,
                calendar_id: self.answer.calendar_id,
            };
            place_in_calendar(db, &place, partstat.into(), self.now_ms)?;
            forget_declined(db, &invitation.uid, recurrence_id)?;
        }
        if self.by_mail() {
            let source = ReplySource {
                uid: &invitation.uid,
                ics: &invitation.ics,
                summary: invitation.summary.as_deref(),
                span: invitation.span(),
                organizer,
                attendees: &invitation.attendees,
                my_address: &my_address,
                mail_account_id: self.mail_account_id,
                recurrence_id: None,
            };
            let comment = self.answer.comment();
            send_reply(db, self.outbox, &source, partstat, comment, self.now_ms)?;
        }
        mark_answered(
            db,
            &invitation.uid,
            recurrence_id,
            Some(partstat),
            self.answer.silent,
            self.now_ms,
        )?;
        Ok(())
    }

    /// The event leaves the calendar, and with it the server, free/busy and
    /// reminders. The invitation is kept in the Declined list.
    fn decline(&self, event: Option<&CalObjectRow>) -> Result<(), SchedulingError> {
        let invitation = self.invitation;
        record_declined(
            self.db,
            &DeclinedInput {
                uid: invitation.uid.clone(),
                recurrence_id: invitation.recurrence_id.clone(),
                ics: invitation.ics.clone(),
                summary: invitation.summary.clone(),
                organizer: invitation.organizer.clone(),
                organizer_name: invitation.organizer_name.clone(),
                start_utc: invitation.start_utc,
                end_utc: invitation.end_utc,
                all_day: invitation.all_day,
                start_day: invitation.start_day.clone(),
                end_day: invitation.end_day.clone(),
                repeats: invitation.rrule.is_some(),
                my_address: invitation.my_address.clone(),
                mail_account_id: Some(self.mail_account_id),
                calendar_id: event.map(|event| event.calendar_id),
            },
            self.now_ms,
        )?;
        match event {
            Some(event) if !organizes(event, &my_addresses(self.db)?) => leave_event(
                self.db,
                event.id,
                invitation.recurrence_id.as_deref(),
                self.now_ms,
            ),
            _ => Ok(()),
        }
    }

    /// "Only this one": the series and its other meetings keep their answer.
    fn answer_meeting(
        &self,
        recurrence_id: &str,
        event: Option<CalObjectRow>,
    ) -> Result<(), SchedulingError> {
        let (db, invitation, partstat) = (self.db, self.invitation, self.answer.partstat);
        let mine = my_addresses(db)?;
        let series = event.filter(|event| {
            invitation.recurrence_id.is_none()
                && invitation.rrule.is_some()
                && my_partstat_in(&event.ics, &mine, None).1
        });
        let Some(series) = series else {
            return refuse(
                "Antworte zuerst auf die Serie. Danach kannst du einzelne Termine anders beantworten.",
                "Answer the series first. After that you can answer single meetings differently.",
            );
        };
        let mail_to = match (invitation.my_address(), invitation.organizer.as_deref()) {
            _ if !self.by_mail() => None,
            (Some(my_address), Some(organizer)) => Some((my_address, organizer)),
            _ => return refuse_no_organizer(),
        };
        let one = answer_one_meeting(&series.ics, &mine, partstat, recurrence_id)?;
        // The organizer already has this answer: nothing to do.
        let current = my_partstat_in(&series.ics, &mine, Some(recurrence_id)).0;
        let known = mail_to.is_none()
            || (last_reply_was(db, &invitation.uid, recurrence_id, partstat)?
                && reply_failure(db, &invitation.uid)?.is_none());
        if known
            && current.as_deref() == Some(partstat.as_str())
            && self.answer.comment().is_none()
            && !self.other_address
        {
            return Ok(());
        }
        let meeting = &one.occurrence;
        if partstat == RsvpPartstat::Declined {
            record_declined(
                db,
                &DeclinedInput {
                    uid: invitation.uid.clone(),
                    recurrence_id: Some(recurrence_id.to_owned()),
                    ics: one.meeting_ics.clone(),
                    summary: invitation.summary.clone(),
                    organizer: invitation.organizer.clone(),
                    organizer_name: invitation.organizer_name.clone(),
                    start_utc: Some(meeting.start_utc),
                    end_utc: Some(meeting.end_utc),
                    all_day: meeting.all_day,
                    start_day: meeting.start_day.clone(),
                    end_day: meeting.end_day.clone(),
                    repeats: false,
                    my_address: invitation.my_address.clone(),
                    mail_account_id: Some(self.mail_account_id),
                    calendar_id: Some(series.calendar_id),
                },
                self.now_ms,
            )?;
            leave_event(db, series.id, Some(recurrence_id), self.now_ms)?;
        } else {
            replace_event(db, &series, &one.series_ics, self.now_ms)?;
            forget_declined(db, &invitation.uid, Some(recurrence_id))?;
        }
        let silent = self.answer.silent;
        if let Some((my_address, organizer)) = mail_to {
            let source = ReplySource {
                uid: &invitation.uid,
                ics: &one.meeting_ics,
                summary: invitation.summary.as_deref(),
                span: Some(Span {
                    start_utc: meeting.start_utc,
                    end_utc: meeting.end_utc,
                    all_day: meeting.all_day,
                    tzid: invitation.tzid.clone(),
                }),
                organizer,
                attendees: &invitation.attendees,
                my_address: &my_address,
                mail_account_id: self.mail_account_id,
                recurrence_id: Some(recurrence_id),
            };
            let comment = self.answer.comment();
            send_reply(db, self.outbox, &source, partstat, comment, self.now_ms)?;
        }
        record_occurrence_reply(
            db,
            &invitation.uid,
            recurrence_id,
            partstat,
            silent,
            self.now_ms,
        )?;
        Ok(())
    }
}
