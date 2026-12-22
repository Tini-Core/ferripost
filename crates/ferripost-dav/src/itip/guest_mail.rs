//! What the organizer can send for an event that is out: the invitation again
//! to one guest, a reminder to those who have not answered, and the event to
//! people who are not guests.
//!
//! A reminder and a resend are the current REQUEST again (same SEQUENCE, new
//! DTSTAMP): no answer is reset. Both are Ferripost's own mails, so they exist
//! only where Ferripost sends the invitations.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::events::existing_event;
use super::identity::{
    SendingAccount, mail_account_for_address, my_addresses, organizer_person, own_address_of,
};
use super::invitations::{MAX_COMMENT, build_publish_ics, build_request_ics};
use super::invite_mail::{EventMail, EventMailKind, render_event_mail};
use super::invite_mail_model::event_for_mail;
use super::mailer::{ItipMail, ItipOutbox, SchedulingError, mail_language, refuse, send_itip_mail};
use super::scheduling::has_waiting_mail;
use super::{ItipMethod, organizer_of, pick_component, server_sends_invitations};
use crate::calendar::ics::{Property, parse_calendar, read_attendees, serialize_calendar};
use crate::calendar::repo::{self, CalAccountRow, CalObjectRow, RepoError};

pub const MAX_INFO_RECIPIENTS: usize = 50;

struct Owned {
    event: CalObjectRow,
    account: CalAccountRow,
    organizer: String,
}

fn account_of(db: &Connection, event: &CalObjectRow) -> Result<CalAccountRow, SchedulingError> {
    let calendar = repo::get_calendar(db, event.calendar_id)?.ok_or(RepoError::CalendarNotFound)?;
    Ok(repo::get_cal_account(db, calendar.account_id)?.ok_or(RepoError::AccountNotFound)?)
}

/// The event, when the user is its organizer and Ferripost can send a mail
/// about it right now.
fn sendable_event(db: &Connection, object_id: i64) -> Result<Owned, SchedulingError> {
    let event = existing_event(db, object_id)?;
    let account = account_of(db, &event)?;
    let mine = my_addresses(db)?;
    let Some(organizer) = organizer_of(&event.ics).filter(|address| mine.contains(address)) else {
        return refuse(
            "Das geht nur bei Terminen, die du organisierst",
            "This is only possible for events you organize",
        );
    };
    if server_sends_invitations(&account) {
        return refuse(
            "In diesem Konto versendet der Kalenderserver die Einladungen",
            "In this account the calendar server sends the invitations",
        );
    }
    let uploading = db
        .query_row(
            "SELECT 1 FROM cal_pending_ops
             WHERE account_id = ?1 AND uid = ?2 AND status = 'pending' LIMIT 1",
            params![account.id, event.uid],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if uploading || has_waiting_mail(db, account.id, &event.uid)? {
        return refuse(
            "Die letzte Änderung ist noch nicht versendet. Bitte kurz warten.",
            "The last change has not been sent yet. Please wait a moment.",
        );
    }
    Ok(Owned {
        event,
        account,
        organizer,
    })
}

fn clean_message(message: Option<&str>) -> Option<String> {
    let text: String = message?.trim().chars().take(MAX_COMMENT).collect();
    (!text.is_empty()).then_some(text)
}

struct Envelope<'a> {
    account: &'a CalAccountRow,
    sender: SendingAccount,
    organizer: &'a str,
    to: Vec<String>,
    message: Option<String>,
}

fn send_event(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    ics: &str,
    kind: EventMailKind,
    envelope: Envelope<'_>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let lang = mail_language(db)?;
    let root = parse_calendar(ics)?;
    let Some(shown) = event_for_mail(&root, lang, None) else {
        return refuse("Der Termin ist nicht lesbar", "The event cannot be read");
    };
    let message = envelope.message.as_deref();
    let info = matches!(kind, EventMailKind::Info);
    let (method, ics) = if info {
        (ItipMethod::Publish, build_publish_ics(ics, now_ms, message))
    } else {
        (ItipMethod::Request, build_request_ics(ics, now_ms, message))
    };
    let uid = root
        .children_named("VEVENT")
        .find_map(|event| event.prop_text("UID"))
        .unwrap_or_default();
    let mail = EventMail {
        kind,
        event: shown.event,
        organizer: organizer_person(db, envelope.account, envelope.organizer)?,
        // The guest list does not travel with a published event.
        guests: if info { Vec::new() } else { shown.guests },
        notes: shown.notes,
        message: envelope.message.clone(),
    };
    send_itip_mail(
        db,
        outbox,
        &ItipMail {
            mail_account_id: envelope.sender.id,
            uid,
            to: envelope.to,
            method,
            ics: ics.map_err(SchedulingError::Event)?,
            content: render_event_mail(&mail, lang),
        },
        now_ms,
    )
}

/// The current invitation to `to`, as a first mail or as a reminder.
fn send_request(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    owned: &Owned,
    kind: EventMailKind,
    to: Vec<String>,
    message: Option<String>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let Some(sender) = mail_account_for_address(db, &owned.organizer, &owned.account)? else {
        return refuse(
            "Für die Adresse des Organisators ist kein Mailkonto eingerichtet",
            "No mail account is set up for the organizer address",
        );
    };
    let envelope = Envelope {
        account: &owned.account,
        sender,
        organizer: &owned.organizer,
        to,
        message,
    };
    send_event(db, outbox, &owned.event.ics, kind, envelope, now_ms)
}

/// Guests with their answers; the organizer is left out.
fn guests(owned: &Owned) -> Vec<(String, String)> {
    let Ok(root) = parse_calendar(&owned.event.ics) else {
        return Vec::new();
    };
    pick_component(&root, None)
        .map(read_attendees)
        .unwrap_or_default()
        .into_iter()
        .filter(|guest| guest.email != owned.organizer)
        .map(|guest| (guest.email, guest.partstat))
        .collect()
}

/// Sends the invitation again to those of `emails` who have not answered,
/// marked as a reminder. Returns who was reminded.
pub fn remind_guests(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    object_id: i64,
    emails: &[String],
    message: Option<&str>,
    now_ms: i64,
) -> Result<Vec<String>, SchedulingError> {
    let owned = sendable_event(db, object_id)?;
    let open: Vec<String> = guests(&owned)
        .into_iter()
        .filter(|(email, partstat)| {
            partstat == "NEEDS-ACTION"
                && emails.iter().any(|e| e.trim().eq_ignore_ascii_case(email))
        })
        .map(|(email, _)| email)
        .collect();
    if open.is_empty() {
        return refuse(
            "Alle diese Gäste haben schon geantwortet",
            "All of these guests have answered already",
        );
    }
    let kind = EventMailKind::Reminder;
    let message = clean_message(message);
    send_request(db, outbox, &owned, kind, open.clone(), message, now_ms)?;
    for email in &open {
        db.execute(
            "UPDATE cal_itip_delivery SET reminded_at = ?1 WHERE uid = ?2 AND recipient = ?3",
            params![now_ms, owned.event.uid, email],
        )?;
    }
    Ok(open)
}

/// Sends the invitation as it stands to one guest again (the mail did not
/// arrive, or was lost).
pub fn resend_invitation(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    object_id: i64,
    email: &str,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let owned = sendable_event(db, object_id)?;
    let email = email.trim().to_ascii_lowercase();
    if !guests(&owned).iter().any(|(guest, _)| *guest == email) {
        return refuse(
            "Diese Adresse ist kein Gast des Termins",
            "This address is not a guest of the event",
        );
    }
    let kind = EventMailKind::Invite;
    send_request(db, outbox, &owned, kind, vec![email], None, now_ms)
}

/// Whether the text can be the address of one recipient.
pub fn is_mail_address(value: &str) -> bool {
    let Some((name, domain)) = value.split_once('@') else {
        return false;
    };
    let clean = |part: &str| {
        !part.is_empty()
            && !part
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "@<>\"',;".contains(c))
    };
    clean(name)
        && clean(domain)
        && domain
            .split_once('.')
            .is_some_and(|(host, rest)| !host.is_empty() && !rest.is_empty())
}

/// Sends the event as information (METHOD:PUBLISH) to people who are not
/// guests: they can add it to their calendar, are not asked to answer and get
/// no updates. Possible for an event the user organizes, and for one of their
/// own without guests (the user is then named as its organizer in the copy
/// that is sent; the stored event stays as it is).
pub fn send_as_information(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    object_id: i64,
    to: &[String],
    message: Option<&str>,
    now_ms: i64,
) -> Result<Vec<String>, SchedulingError> {
    let event = existing_event(db, object_id)?;
    let account = account_of(db, &event)?;
    let stored = organizer_of(&event.ics);
    if let Some(organizer) = &stored
        && !my_addresses(db)?.contains(organizer)
    {
        return refuse(
            "Nur eigene Termine lassen sich als Information senden",
            "Only your own events can be sent as information",
        );
    }
    let organizer = match &stored {
        Some(organizer) => Some(organizer.clone()),
        None => own_address_of(db, &account)?,
    };
    let sender = match &organizer {
        Some(organizer) => mail_account_for_address(db, organizer, &account)?,
        None => None,
    };
    let (Some(organizer), Some(sender)) = (organizer, sender) else {
        return refuse(
            "Für diesen Kalender ist kein Mailkonto eingerichtet",
            "No mail account is set up for this calendar",
        );
    };
    let to: BTreeSet<String> = to
        .iter()
        .map(|address| address.trim().to_ascii_lowercase())
        .filter(|address| !address.is_empty())
        .collect();
    if let Some(bad) = to.iter().find(|address| !is_mail_address(address)) {
        return refuse(
            &format!("Keine gültige Adresse: {bad}"),
            &format!("Not a valid address: {bad}"),
        );
    }
    if to.is_empty() {
        return refuse(
            "Bitte mindestens eine Adresse angeben",
            "Please give at least one address",
        );
    }
    if to.len() > MAX_INFO_RECIPIENTS {
        return refuse(
            &format!("Höchstens {MAX_INFO_RECIPIENTS} Adressen auf einmal"),
            &format!("At most {MAX_INFO_RECIPIENTS} addresses at once"),
        );
    }
    // PUBLISH needs an ORGANIZER (RFC 5546 §3.2.1): an event without one gets
    // the sender.
    let mut source = event.ics;
    if stored.is_none() {
        let mut root = parse_calendar(&source)?;
        for event in root.children_named_mut("VEVENT") {
            event.add_prop(Property::new("ORGANIZER", &format!("mailto:{organizer}")));
        }
        source = serialize_calendar(&root);
    }
    let to: Vec<String> = to.into_iter().collect();
    let envelope = Envelope {
        account: &account,
        sender,
        organizer: &organizer,
        to: to.clone(),
        message: clean_message(message),
    };
    send_event(db, outbox, &source, EventMailKind::Info, envelope, now_ms)?;
    Ok(to)
}
