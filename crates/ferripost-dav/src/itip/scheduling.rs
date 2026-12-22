//! Organizer side (RFC 5546/6638): invitations, changes and cancellations.
//!
//! - Account with `calendar-auto-schedule`: only the normal PUT/DELETE. The
//!   server sends the invitations itself, so nothing is sent in addition.
//! - Otherwise mails go out once the local change has reached the server
//!   (table `cal_itip_queue`): as soon as no pending `cal_pending_ops` row
//!   exists for the UID. If the change fails for good, nothing is sent.

use std::collections::{HashMap, HashSet};

use ferripost_core::Language;
use rusqlite::{Connection, OptionalExtension, params};

use super::identity::{mail_account_for_address, my_addresses, organizer_person, own_address_of};
use super::invite_mail::{EventMail, EventMailKind, RenderedMail, render_event_mail};
use super::invite_mail_model::{EventForMail, event_for_mail, mail_changes, mail_when};
use super::mailer::{
    ItipMail, ItipOutbox, SchedulingError, mail_language, send_itip_mail, setting,
};
use super::{
    ItipMethod, OccurrenceCancelRange, attendee_addresses, build_cancel_ics,
    build_occurrence_cancel_ics, build_request_ics, invite_recipients, normalize_sequence,
    organizer_of, server_sends_invitations,
};
use crate::calendar::edit::{EditScope, EventPatch, PatchOrganizer};
use crate::calendar::ics::{
    mailto_address, parse_calendar, recurrence_id_to_utc_ms, serialize_calendar,
};
use crate::calendar::repo::{self, CalAccountRow};

/// A dead operation this much older than the mail still belongs to the same
/// change (both are written in one transaction).
const SAME_CHANGE_MS: i64 = 5_000;

/// What the user said about telling the guests.
#[derive(Debug, Clone, Default)]
pub struct SchedulingOptions {
    /// `Some(false)`: never. `Some(true)`: always. `None`: a new date or time
    /// is always sent; a change to title, notes, place or link only when the
    /// setting `calendar.guestUpdates` is 'auto' (with 'ask' the editor asks
    /// and passes the answer).
    pub notify: Option<bool>,
    /// Personal message for this one mail: shown above the details and sent
    /// as COMMENT.
    pub message: Option<String>,
}

impl SchedulingOptions {
    fn message(&self) -> Option<String> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    }
}

fn event_error(error: impl std::fmt::Display) -> SchedulingError {
    SchedulingError::Event(error.to_string())
}

/// If guests are added to an event without an organizer, the user becomes
/// its organizer. Otherwise it would not be a meeting.
pub fn with_default_organizer(
    db: &Connection,
    account: &CalAccountRow,
    old_ics: Option<&str>,
    mut patch: EventPatch,
) -> Result<EventPatch, SchedulingError> {
    let has_guests = patch.attendees.as_ref().is_some_and(|a| !a.is_empty());
    if !has_guests || patch.organizer.is_some() || old_ics.and_then(organizer_of).is_some() {
        return Ok(patch);
    }
    if let Some(email) = own_address_of(db, account)? {
        patch.organizer = Some(Some(PatchOrganizer {
            email,
            name: None,
            client_schedules: false,
        }));
    }
    Ok(patch)
}

/// Organizer mails of one calendar account within one transaction.
pub struct Scheduler<'a> {
    db: &'a Connection,
    account: &'a CalAccountRow,
    mine: HashSet<String>,
    lang: Language,
    now_ms: i64,
}

/// What a guest with a waiting update last heard, and what that update says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaitingUpdate {
    base_ics: String,
    recurrence_id: Option<String>,
    message: Option<String>,
    needs_answer: bool,
}

/// A mail for the queue.
struct Queued<'a> {
    uid: &'a str,
    kind: &'static str,
    ics: String,
    recipients: Vec<String>,
    organizer: &'a str,
    mail: EventMail,
    /// The recipients have not had an invitation to this event before.
    first: bool,
    /// An update: the event as the recipients last knew it, and the
    /// occurrence it is about.
    base: Option<(String, Option<String>)>,
}

struct QueueRow {
    id: i64,
    first_invite: bool,
    recipients: Vec<String>,
    message: Option<String>,
    base_ics: Option<String>,
    scope_rid: Option<String>,
    needs_answer: bool,
    from_address: String,
}

/// The part of a series that was deleted.
#[derive(Debug, Clone, Copy)]
pub struct DeletedPart<'a> {
    pub recurrence_id: &'a str,
    pub range: OccurrenceCancelRange,
}

impl DeletedPart<'_> {
    fn covers(&self, rid: &str) -> bool {
        let (Some(cut), Some(at)) = (
            recurrence_id_to_utc_ms(self.recurrence_id),
            recurrence_id_to_utc_ms(rid),
        ) else {
            return rid == self.recurrence_id;
        };
        match self.range {
            OccurrenceCancelRange::This => at == cut,
            OccurrenceCancelRange::ThisAndFuture => at >= cut,
        }
    }
}

fn event_mail(
    kind: EventMailKind,
    shown: &EventForMail,
    organizer: super::MailPerson,
    message: Option<String>,
) -> EventMail {
    EventMail {
        kind,
        event: shown.event.clone(),
        organizer,
        guests: shown.guests.clone(),
        notes: shown.notes.clone(),
        message,
    }
}

impl<'a> Scheduler<'a> {
    pub fn new(
        db: &'a Connection,
        account: &'a CalAccountRow,
        now_ms: i64,
    ) -> Result<Self, SchedulingError> {
        Ok(Self {
            db,
            account,
            mine: my_addresses(db)?,
            lang: mail_language(db)?,
            now_ms,
        })
    }

    fn server_sends(&self) -> bool {
        server_sends_invitations(self.account)
    }

    /// The organizer, when that is the user.
    fn my_organizer(&self, ics: &str) -> Option<String> {
        organizer_of(ics).filter(|organizer| self.mine.contains(organizer))
    }

    fn enqueue(&self, queued: Queued<'_>) -> Result<(), SchedulingError> {
        if queued.recipients.is_empty() {
            return Ok(());
        }
        if mail_account_for_address(self.db, queued.organizer, self.account)?.is_none() {
            eprintln!("ferripost calendar: no mail account for the organizer, invitation not sent");
            return Ok(());
        }
        let rendered = render_event_mail(&queued.mail, self.lang);
        let needs_answer = matches!(
            queued.mail.kind,
            EventMailKind::Update {
                needs_answer: true,
                ..
            }
        );
        let message = queued
            .mail
            .message
            .as_ref()
            .filter(|_| queued.kind == "request");
        let (base_ics, scope_rid) = queued.base.unzip();
        self.db.execute(
            "INSERT INTO cal_itip_queue (account_id, uid, kind, ics, recipients_json, subject,
               body, html, from_address, created_at, first_invite, message, base_ics, scope_rid,
               needs_answer)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                self.account.id,
                queued.uid,
                queued.kind,
                queued.ics,
                addresses_json(&queued.recipients)?,
                rendered.subject,
                rendered.text,
                rendered.html,
                queued.organizer,
                self.now_ms,
                queued.first,
                message,
                base_ics,
                scope_rid.flatten(),
                needs_answer,
            ],
        )?;
        Ok(())
    }

    fn waiting_requests(&self, uid: &str) -> Result<Vec<QueueRow>, SchedulingError> {
        let mut stmt = self.db.prepare(
            "SELECT id, first_invite, recipients_json, message, base_ics, scope_rid,
                    needs_answer, from_address
             FROM cal_itip_queue
             WHERE account_id = ?1 AND uid = ?2 AND kind = 'request' ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![self.account.id, uid], |row| {
                Ok(QueueRow {
                    id: row.get(0)?,
                    first_invite: row.get(1)?,
                    recipients: addresses(&row.get::<_, String>(2)?),
                    message: row.get(3)?,
                    base_ics: row.get(4)?,
                    scope_rid: row.get(5)?,
                    needs_answer: row.get(6)?,
                    from_address: row.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Discards everything that waits for a UID, e.g. when the event is
    /// deleted before it was ever uploaded.
    pub fn drop_queued(&self, uid: &str) -> Result<(), SchedulingError> {
        self.db.execute(
            "DELETE FROM cal_itip_queue WHERE account_id = ?1 AND uid = ?2",
            params![self.account.id, uid],
        )?;
        Ok(())
    }

    fn drop_queued_requests(&self, uid: &str) -> Result<(), SchedulingError> {
        self.db.execute(
            "DELETE FROM cal_itip_queue WHERE account_id = ?1 AND uid = ?2 AND kind = 'request'",
            params![self.account.id, uid],
        )?;
        Ok(())
    }

    /// A partial update only supersedes waiting mail to the same guests. The
    /// original message and details stay for everyone else.
    fn supersede(
        &self,
        waiting: &[QueueRow],
        recipients: &HashSet<&str>,
    ) -> Result<(), SchedulingError> {
        for row in waiting {
            let keep: Vec<&String> = row
                .recipients
                .iter()
                .filter(|address| !recipients.contains(address.as_str()))
                .collect();
            if keep.len() == row.recipients.len() {
                continue;
            }
            if keep.is_empty() {
                self.db
                    .execute("DELETE FROM cal_itip_queue WHERE id = ?1", [row.id])?;
            } else {
                self.db.execute(
                    "UPDATE cal_itip_queue SET recipients_json = ?1 WHERE id = ?2",
                    params![addresses_json(&keep)?, row.id],
                )?;
            }
        }
        Ok(())
    }

    /// Keeps the stored ATTENDEE instructions in step with who sends
    /// (RFC 6638 §7.1). An explicit NONE always suppresses scheduling.
    fn stored(&self, ics: &str, organizer: &str) -> Result<String, SchedulingError> {
        if !self.account.auto_schedule {
            return Ok(ics.to_owned());
        }
        let server = self.server_sends();
        let mut root = parse_calendar(ics)?;
        for event in root.children_named_mut("VEVENT") {
            for guest in event.props_named_mut("ATTENDEE") {
                if mailto_address(&guest.value).as_deref() == Some(organizer) {
                    continue;
                }
                let agent = guest
                    .param("SCHEDULE-AGENT")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                if agent == "NONE" {
                    continue;
                }
                if !server {
                    guest.set_param("SCHEDULE-AGENT", "CLIENT");
                } else if agent == "CLIENT" {
                    guest.remove_param("SCHEDULE-AGENT");
                }
            }
        }
        Ok(serialize_calendar(&root))
    }

    /// New event: queues an invitation to all guests, when Ferripost sends.
    /// Returns the ICS to store.
    pub fn plan_create(
        &self,
        uid: &str,
        ics: &str,
        options: &SchedulingOptions,
    ) -> Result<String, SchedulingError> {
        let Some(organizer) = self.my_organizer(ics) else {
            return Ok(ics.to_owned());
        };
        let stored = self.stored(ics, &organizer)?;
        if options.notify == Some(false) || self.server_sends() {
            return Ok(stored);
        }
        let root = parse_calendar(ics)?;
        let recipients = invite_recipients(ics, Some(&organizer));
        let Some(event) = event_for_mail(&root, self.lang, None) else {
            return Ok(stored);
        };
        let message = options.message();
        self.enqueue(Queued {
            uid,
            kind: "request",
            ics: build_request_ics(ics, self.now_ms, message.as_deref()).map_err(event_error)?,
            recipients,
            organizer: &organizer,
            mail: event_mail(
                EventMailKind::Invite,
                &event,
                organizer_person(self.db, self.account, &organizer)?,
                message,
            ),
            first: true,
            base: None,
        })?;
        Ok(stored)
    }

    /// Change: keeps SEQUENCE correct (a scheduling server expects that too)
    /// and queues the mails when Ferripost sends:
    ///
    /// - new date, time or recurrence: update to every guest, answers reset;
    /// - any other change guests can see (title, notes, place, link, status):
    ///   update to every guest with their answers kept, if the options or the
    ///   setting say so;
    /// - added guests get an invitation, removed guests a cancellation,
    ///   whatever else changed.
    ///
    /// Returns the ICS to store.
    pub fn plan_update(
        &self,
        uid: &str,
        old_ics: &str,
        new_ics: &str,
        recurrence_id: Option<&str>,
        options: &SchedulingOptions,
    ) -> Result<String, SchedulingError> {
        let before = attendee_addresses(old_ics);
        let after = attendee_addresses(new_ics);
        let organizer = match self.my_organizer(new_ics) {
            Some(organizer) if !(before.is_empty() && after.is_empty()) => organizer,
            _ => return Ok(new_ics.to_owned()),
        };
        let normalized =
            normalize_sequence(old_ics, new_ics, Some(&organizer)).map_err(event_error)?;
        let stored = self.stored(&normalized.ics, &organizer)?;
        if self.server_sends() {
            // The next PUT covers any unsent invitations as well.
            self.drop_queued_requests(uid)?;
            return Ok(stored);
        }
        let notify = options.notify != Some(false);
        let queue = self.waiting_requests(uid)?;
        let waiting = waiting_invitees(&queue);
        let unsent = waiting_updates(&queue);
        if !notify && waiting.is_empty() && unsent.is_empty() {
            return Ok(stored);
        }

        let old_root = parse_calendar(old_ics)?;
        let sent_root = parse_calendar(&normalized.ics)?;
        // A guest's first invitation describes the whole event, also after an
        // edit of one occurrence.
        let (Some(was), Some(now), Some(whole)) = (
            event_for_mail(&old_root, self.lang, recurrence_id),
            event_for_mail(&sent_root, self.lang, recurrence_id),
            event_for_mail(&sent_root, self.lang, None),
        ) else {
            return Ok(stored);
        };
        let changes = mail_changes(&was, &now);
        let details_changed = normalized.significant || !changes.is_empty();
        let tell_everyone = notify
            && (normalized.rescheduled
                || (details_changed
                    && match options.notify {
                        Some(notify) => notify,
                        None => {
                            setting(self.db, "calendar.guestUpdates")?.as_deref() == Some("auto")
                        }
                    }));

        let all = invite_recipients(&normalized.ics, Some(&organizer));
        let added: Vec<&String> = all
            .iter()
            .filter(|a| notify && !before.contains(*a) && !waiting.contains_key(a.as_str()))
            .collect();
        // An update that has not gone out yet is renewed whatever this save
        // says: it must carry the event as it is now.
        let updated: Vec<&String> = all
            .iter()
            .filter(|a| before.contains(*a) && !waiting.contains_key(a.as_str()))
            .filter(|a| tell_everyone || unsent.contains_key(a.as_str()))
            .collect();
        let mut gone: Vec<&String> = before
            .iter()
            .filter(|a| !after.contains(*a) && **a != organizer)
            .collect();
        gone.sort();
        let person = organizer_person(self.db, self.account, &organizer)?;
        let message = options.message();
        let request = |text: Option<&str>| {
            build_request_ics(&normalized.ics, self.now_ms, text).map_err(event_error)
        };

        let superseded: HashSet<&str> = waiting
            .keys()
            .copied()
            .chain(added.iter().map(|a| a.as_str()))
            .chain(updated.iter().map(|a| a.as_str()))
            .chain(gone.iter().map(|a| a.as_str()))
            .collect();
        self.supersede(&queue, &superseded)?;

        // One invitation per personal message: a new message replaces the one
        // that was waiting. Who still waits for the first invitation gets the
        // event as it is now.
        let mut invitations: Vec<(Option<String>, Vec<String>, bool)> = Vec::new();
        let still_waiting = all.iter().filter_map(|a| {
            let text = waiting.get(a.as_str())?;
            Some((a, message.clone().or_else(|| text.map(str::to_owned)), true))
        });
        for (address, text, whole_event) in
            still_waiting.chain(added.iter().map(|a| (*a, message.clone(), false)))
        {
            match invitations.iter_mut().find(|(known, ..)| *known == text) {
                Some((_, recipients, whole)) => {
                    recipients.push(address.clone());
                    *whole |= whole_event;
                }
                None => invitations.push((text, vec![address.clone()], whole_event)),
            }
        }
        for (text, recipients, whole_event) in invitations {
            self.enqueue(Queued {
                uid,
                kind: "request",
                ics: request(text.as_deref())?,
                recipients,
                organizer: &organizer,
                mail: event_mail(
                    EventMailKind::Invite,
                    if whole_event { &whole } else { &now },
                    person.clone(),
                    text,
                ),
                first: true,
                base: None,
            })?;
        }

        // One update per "what these guests last knew": the mail names every
        // change since then.
        let mut updates: Vec<(WaitingUpdate, Vec<String>)> = Vec::new();
        for address in updated {
            let known = match unsent.get(address.as_str()) {
                Some(earlier) => WaitingUpdate {
                    base_ics: earlier.base_ics.clone(),
                    recurrence_id: earlier
                        .recurrence_id
                        .clone()
                        .filter(|rid| Some(rid.as_str()) == recurrence_id),
                    message: message.clone().or_else(|| earlier.message.clone()),
                    needs_answer: normalized.rescheduled || earlier.needs_answer,
                },
                None => WaitingUpdate {
                    base_ics: old_ics.to_owned(),
                    recurrence_id: recurrence_id.map(str::to_owned),
                    message: message.clone(),
                    needs_answer: normalized.rescheduled,
                },
            };
            match updates.iter_mut().find(|(other, _)| *other == known) {
                Some((_, recipients)) => recipients.push(address.clone()),
                None => updates.push((known, vec![address.clone()])),
            }
        }
        for (known, recipients) in updates {
            let rid = known.recurrence_id.as_deref();
            let base = parse_calendar(&known.base_ics)
                .ok()
                .and_then(|root| event_for_mail(&root, self.lang, rid));
            let shown = event_for_mail(&sent_root, self.lang, rid);
            let (base, shown) = (
                base.as_ref().unwrap_or(&was),
                shown.as_ref().unwrap_or(&now),
            );
            self.enqueue(Queued {
                uid,
                kind: "request",
                ics: request(known.message.as_deref())?,
                recipients,
                organizer: &organizer,
                mail: event_mail(
                    EventMailKind::Update {
                        changes: mail_changes(base, shown),
                        needs_answer: known.needs_answer,
                    },
                    shown,
                    person.clone(),
                    known.message,
                ),
                first: false,
                base: Some((known.base_ics, known.recurrence_id)),
            })?;
        }

        // Who never got the invitation needs no cancellation.
        let removed: Vec<String> = gone
            .into_iter()
            .filter(|a| notify && !waiting.contains_key(a.as_str()))
            .cloned()
            .collect();
        let only: HashSet<String> = removed.iter().cloned().collect();
        self.enqueue(Queued {
            uid,
            kind: "cancel-removed",
            ics: build_cancel_ics(old_ics, self.now_ms, Some(&only), None).map_err(event_error)?,
            recipients: removed,
            organizer: &organizer,
            mail: EventMail {
                kind: EventMailKind::Cancel,
                event: was.event,
                organizer: person,
                guests: Vec::new(),
                notes: None,
                message: None,
            },
            first: false,
            base: None,
        })?;
        Ok(stored)
    }

    /// Meetings were deleted from a series. Mail that still waits must not
    /// bring them back, whether or not guests are told of the deletion: every
    /// waiting invitation and update is rebuilt from the series as it is now.
    /// An update about one of the deleted meetings is dropped: the
    /// cancellation tells those guests.
    pub fn renew_queued(
        &self,
        uid: &str,
        new_ics: &str,
        deleted: DeletedPart<'_>,
    ) -> Result<(), SchedulingError> {
        let rows = self.waiting_requests(uid)?;
        if rows.is_empty() {
            return Ok(());
        }
        let root = parse_calendar(new_ics)?;
        let whole = event_for_mail(&root, self.lang, None);
        for row in rows {
            if row
                .scope_rid
                .as_deref()
                .is_some_and(|rid| deleted.covers(rid))
            {
                self.db
                    .execute("DELETE FROM cal_itip_queue WHERE id = ?1", [row.id])?;
                continue;
            }
            let Some(whole) = &whole else { continue };
            let person = organizer_person(self.db, self.account, &row.from_address)?;
            let mail = match row.base_ics.as_deref().filter(|_| !row.first_invite) {
                None => event_mail(EventMailKind::Invite, whole, person, row.message.clone()),
                Some(base) => {
                    let rid = row.scope_rid.as_deref();
                    let shown = event_for_mail(&root, self.lang, rid);
                    let shown = shown.as_ref().unwrap_or(whole);
                    let changes = parse_calendar(base)
                        .ok()
                        .and_then(|base| event_for_mail(&base, self.lang, rid))
                        .map(|known| mail_changes(&known, shown))
                        .unwrap_or_default();
                    let kind = EventMailKind::Update {
                        changes,
                        needs_answer: row.needs_answer,
                    };
                    event_mail(kind, shown, person, row.message.clone())
                }
            };
            let rendered = render_event_mail(&mail, self.lang);
            self.db.execute(
                "UPDATE cal_itip_queue SET ics = ?1, subject = ?2, body = ?3, html = ?4
                 WHERE id = ?5",
                params![
                    build_request_ics(new_ics, self.now_ms, row.message.as_deref())
                        .map_err(event_error)?,
                    rendered.subject,
                    rendered.text,
                    rendered.html,
                    row.id
                ],
            )?;
        }
        Ok(())
    }

    /// Delete: CANCEL to all guests, for the whole event or for `part` of a
    /// series.
    pub fn plan_delete(
        &self,
        uid: &str,
        old_ics: &str,
        part: Option<DeletedPart<'_>>,
        options: &SchedulingOptions,
    ) -> Result<(), SchedulingError> {
        // Who never got the invitation needs no cancellation: an invitation to
        // a deleted event must not go out at all, and one to a series goes out
        // without the deleted meetings (`renew_queued`).
        let queue = self.waiting_requests(uid)?;
        let waiting = waiting_invitees(&queue);
        if part.is_none() {
            self.drop_queued_requests(uid)?;
        }
        if options.notify == Some(false) || self.server_sends() {
            return Ok(());
        }
        let Some(organizer) = self.my_organizer(old_ics) else {
            return Ok(());
        };
        let recipients: Vec<String> = invite_recipients(old_ics, Some(&organizer))
            .into_iter()
            .filter(|a| !waiting.contains_key(a.as_str()))
            .collect();
        let root = parse_calendar(old_ics)?;
        let Some(shown) = event_for_mail(&root, self.lang, None) else {
            return Ok(());
        };
        let message = options.message();
        let mut event = shown.event.clone();
        let ics = match part {
            None => {
                let only = (!waiting.is_empty()).then(|| recipients.iter().cloned().collect());
                build_cancel_ics(old_ics, self.now_ms, only.as_ref(), message.as_deref())
            }
            Some(part) => {
                // The mail names the cancelled occurrence, not the start of
                // the series.
                if let Some(start) = recurrence_id_to_utc_ms(part.recurrence_id)
                    && let Some(span) = &shown.span
                {
                    event.when = Some(mail_when(self.lang, &span.starting_at(start)));
                    if part.range == OccurrenceCancelRange::This {
                        event.repeats = None;
                    }
                }
                build_occurrence_cancel_ics(
                    old_ics,
                    part.recurrence_id,
                    part.range,
                    self.now_ms,
                    message.as_deref(),
                )
            }
        }
        .map_err(event_error)?;
        self.enqueue(Queued {
            uid,
            kind: "cancel",
            ics,
            recipients,
            organizer: &organizer,
            mail: EventMail {
                kind: EventMailKind::Cancel,
                event,
                organizer: organizer_person(self.db, self.account, &organizer)?,
                guests: shown.guests,
                notes: None,
                message,
            },
            first: false,
            base: None,
        })
    }
}

fn addresses(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

fn addresses_json<S: serde::Serialize>(list: &[S]) -> Result<String, SchedulingError> {
    serde_json::to_string(list).map_err(event_error)
}

/// Guests whose first invitation still waits, with the personal message it
/// carries. They have heard nothing yet.
fn waiting_invitees(queue: &[QueueRow]) -> HashMap<&str, Option<&str>> {
    queue
        .iter()
        .filter(|row| row.first_invite)
        .flat_map(|row| {
            row.recipients
                .iter()
                .map(|address| (address.as_str(), row.message.as_deref()))
        })
        .collect()
}

/// Guests with an update that still waits, and what they knew before it. The
/// oldest waiting update of a guest holds what they last heard.
fn waiting_updates(queue: &[QueueRow]) -> HashMap<&str, WaitingUpdate> {
    let mut out: HashMap<&str, WaitingUpdate> = HashMap::new();
    for row in queue.iter().filter(|row| !row.first_invite) {
        let Some(base_ics) = &row.base_ics else {
            continue;
        };
        for address in &row.recipients {
            out.entry(address)
                .and_modify(|earlier| {
                    if earlier.recurrence_id != row.scope_rid {
                        earlier.recurrence_id = None;
                    }
                    if row.message.is_some() {
                        earlier.message.clone_from(&row.message);
                    }
                    earlier.needs_answer |= row.needs_answer;
                })
                .or_insert_with(|| WaitingUpdate {
                    base_ics: base_ics.clone(),
                    recurrence_id: row.scope_rid.clone(),
                    message: row.message.clone(),
                    needs_answer: row.needs_answer,
                });
        }
    }
    out
}

/// Hands every waiting mail whose change has reached the server to the
/// outbox. Called after each upload to the calendar server. Returns how many
/// mails were handed over.
pub fn flush_itip_queue(
    db: &Connection,
    account_id: i64,
    outbox: &dyn ItipOutbox,
    now_ms: i64,
) -> Result<usize, SchedulingError> {
    let Some(account) = repo::get_cal_account(db, account_id)? else {
        return Ok(0);
    };
    struct Row {
        id: i64,
        from_address: String,
        mail: ItipMail,
        dead: bool,
    }
    let mut stmt = db.prepare(
        "SELECT q.id, q.uid, q.kind, q.ics, q.recipients_json, q.subject, q.body, q.html,
                q.from_address,
                EXISTS (SELECT 1 FROM cal_pending_ops p
                         WHERE p.account_id = q.account_id AND p.uid = q.uid
                           AND p.status = 'dead' AND p.created_at >= q.created_at - ?2)
         FROM cal_itip_queue q
         WHERE q.account_id = ?1
           AND NOT EXISTS (SELECT 1 FROM cal_pending_ops p
                            WHERE p.account_id = q.account_id AND p.uid = q.uid
                              AND p.status = 'pending')
         ORDER BY q.id",
    )?;
    let rows: Vec<Row> = stmt
        .query_map(params![account_id, SAME_CHANGE_MS], |row| {
            let request = row.get::<_, String>(2)? == "request";
            Ok(Row {
                id: row.get(0)?,
                from_address: row.get(8)?,
                mail: ItipMail {
                    mail_account_id: 0,
                    uid: row.get(1)?,
                    to: addresses(&row.get::<_, String>(4)?),
                    method: if request {
                        ItipMethod::Request
                    } else {
                        ItipMethod::Cancel
                    },
                    ics: row.get(3)?,
                    content: RenderedMail {
                        subject: row.get(5)?,
                        text: row.get(6)?,
                        html: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    },
                },
                dead: row.get(9)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut sent = 0;
    for mut row in rows {
        let sender = mail_account_for_address(db, &row.from_address, &account)?;
        // A change that was discarded is not announced.
        if let Some(sender) = sender.filter(|_| !row.dead && !row.mail.to.is_empty()) {
            row.mail.mail_account_id = sender.id;
            send_itip_mail(db, outbox, &row.mail, now_ms)?;
            sent += 1;
        }
        db.execute("DELETE FROM cal_itip_queue WHERE id = ?1", [row.id])?;
    }
    Ok(sent)
}

/// Whether a mail about this event still waits.
pub(super) fn has_waiting_mail(
    db: &Connection,
    account_id: i64,
    uid: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM cal_itip_queue WHERE account_id = ?1 AND uid = ?2 LIMIT 1",
        params![account_id, uid],
        |_| Ok(()),
    )
    .optional()
    .map(|found| found.is_some())
}

/// The part of a series an edit scope means; `None` for the whole event.
pub fn deleted_part(scope: EditScope, recurrence_id: Option<&str>) -> Option<DeletedPart<'_>> {
    let range = match scope {
        EditScope::All => return None,
        EditScope::This => OccurrenceCancelRange::This,
        EditScope::Following => OccurrenceCancelRange::ThisAndFuture,
    };
    recurrence_id.map(|recurrence_id| DeletedPart {
        recurrence_id,
        range,
    })
}

#[cfg(test)]
#[path = "scheduling_tests.rs"]
mod tests;
