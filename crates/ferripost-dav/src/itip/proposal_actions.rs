//! Acting on proposals for another time. As a guest: propose a time to the
//! organizer (COUNTER). As the organizer: accept a guest's proposal (the
//! event moves and every guest gets the update) or keep the time
//! (DECLINECOUNTER to that guest only).

use rusqlite::{Connection, params};

use super::answer_as::{chosen_answer_as, reply_sender};
use super::events::{update_event, writable_calendar};
use super::mailer::{SchedulingError, mail_language, refuse};
use super::proposals::{can_propose, event_time_of, record_sent_proposal};
use super::respond::{my_name, organizes, receiving_account, refuse_no_organizer, refuse_outdated};
use super::{
    Answer, AnswerMail, AnswerMailKind, CounterOptions, ItipMail, ItipMethod, ItipOutbox,
    MailEvent, MailPerson, MailSender, MyProposal, RsvpPath, SchedulingOptions, Span,
    StoredInvitation, build_counter_ics, build_declinecounter_ics, counter_fits, counter_scope_ok,
    find_event_by_uid, get_invitation, is_outdated, mail_account_for_address, mail_when,
    my_addresses, organizer_of, organizer_person, pick_component, render_answer_mail,
    respond_to_invitation, revision_of, rsvp_path, send_itip_mail,
};
use crate::calendar::edit::{EditScope, EventPatch, EventTimePatch, UpdateArgs};
use crate::calendar::ics::{parse_calendar, read_time};
use crate::calendar::repo::CalObjectRow;
use crate::calendar::tz::{DAY_MS, Zone, is_valid_iana};

const MAX_PROPOSAL_MS: i64 = 31 * DAY_MS;

/// Another time for an event, from a guest.
#[derive(Debug, Clone)]
pub struct TimeProposal {
    pub start_utc: i64,
    pub end_utc: i64,
    /// The answer for the time as it stands, with what was chosen on the
    /// card. Its comment goes with the proposal.
    pub answer: Answer,
}

/// Proposes another time to the organizer. The answer for the time as it
/// stands goes out first (when it is new), then the proposal. The event stays
/// where it is until the organizer moves it.
pub fn propose_time(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    invitation_id: i64,
    proposal: &TimeProposal,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let invitation = get_invitation(db, invitation_id)?;
    let event = find_event_by_uid(db, &invitation.uid)?;
    let outdated = is_outdated(db, &invitation.revision(), event.as_ref())?;
    if outdated {
        return refuse_outdated();
    }
    let mine = my_addresses(db)?;
    let organizer_is_me = event.as_ref().is_some_and(|event| organizes(event, &mine));
    let by_server = rsvp_path(db, &invitation)? == RsvpPath::Server;
    if !can_propose(&invitation, outdated, by_server, organizer_is_me) {
        return refuse(
            "Für diese Einladung lässt sich keine neue Zeit vorschlagen",
            "A new time cannot be proposed for this invitation",
        );
    }
    let (start_utc, end_utc) = (proposal.start_utc, proposal.end_utc);
    if end_utc <= start_utc || end_utc - start_utc > MAX_PROPOSAL_MS {
        return refuse(
            "Das Ende liegt nicht nach dem Beginn",
            "The end is not after the start",
        );
    }
    let mail_account_id = receiving_account(db, invitation.message_id)?;
    let answer = &proposal.answer;
    let answer_as = match &answer.answer_as {
        Some(wanted) => Some(chosen_answer_as(db, &invitation, mail_account_id, wanted)?),
        None => None,
    };
    if let Some(calendar) = answer.calendar_id.filter(|_| event.is_none()) {
        writable_calendar(db, calendar)?;
    }
    let new_address = answer_as.is_some() && answer_as != invitation.my_address();
    let (Some(my_address), Some(organizer)) = (
        answer_as.or_else(|| invitation.my_address()),
        invitation.organizer.as_deref(),
    ) else {
        return refuse_no_organizer();
    };
    let comment = answer
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|comment| !comment.is_empty());
    if invitation.state != "responded"
        || invitation.responded_partstat.as_deref() != Some(answer.partstat.as_str())
        || new_address
    {
        let for_now = Answer {
            comment: None,
            ..answer.clone()
        };
        respond_to_invitation(db, outbox, invitation_id, &for_now, now_ms)?;
    }
    let sender = reply_sender(db, &my_address, mail_account_id)?;
    let name = my_name(db, &invitation.attendees, &my_address, mail_account_id)?;
    let ics = build_counter_ics(
        &invitation.ics,
        &CounterOptions {
            attendee_email: &my_address,
            attendee_name: name.as_deref(),
            sent_by: sender.sent_by.as_deref(),
            start_utc,
            end_utc,
            recurrence_id: invitation.recurrence_id.as_deref(),
            comment,
            now_ms,
        },
    )
    .map_err(SchedulingError::Event)?;
    let lang = mail_language(db)?;
    let proposed = mail_when(
        lang,
        &Span {
            start_utc,
            end_utc,
            all_day: false,
            tzid: invitation.tzid.clone(),
        },
    );
    let content = render_answer_mail(
        &AnswerMail {
            kind: AnswerMailKind::Proposal(proposed),
            event: MailEvent {
                title: invitation.summary.clone(),
                when: invitation.span().map(|span| mail_when(lang, &span)),
                location: invitation.location.clone(),
                ..MailEvent::default()
            },
            speaker: MailPerson {
                name,
                email: my_address,
            },
            comment: comment.map(str::to_owned),
        },
        lang,
    );
    let mail = ItipMail {
        mail_account_id: sender.mail_account_id,
        uid: invitation.uid.clone(),
        to: vec![organizer.to_owned()],
        method: ItipMethod::Counter,
        ics,
        content,
    };
    send_itip_mail(db, outbox, &mail, now_ms)?;
    record_sent_proposal(
        db,
        invitation.id,
        &MyProposal {
            start_utc,
            end_utc,
            at: now_ms,
            comment: comment.map(str::to_owned),
        },
    )?;
    Ok(())
}

/// A proposal that can still be decided on.
pub(super) struct OpenCounter {
    proposal: StoredInvitation,
    event: CalObjectRow,
    start_utc: i64,
    end_utc: i64,
}

pub(super) fn open_counter(
    db: &Connection,
    invitation_id: i64,
) -> Result<OpenCounter, SchedulingError> {
    let proposal = get_invitation(db, invitation_id)?;
    if proposal.method != Some(ItipMethod::Counter) {
        return refuse("Das ist kein Vorschlag", "This is not a proposal");
    }
    let sender = MailSender::of(db, proposal.message_id)?;
    let mine = my_addresses(db)?;
    let event = find_event_by_uid(db, &proposal.uid)?.filter(|event| {
        proposal
            .attendees
            .first()
            .is_some_and(|proposer| counter_fits(&proposer.email, event, &sender, &mine))
    });
    let Some(event) = event else {
        return refuse(
            "Diesem Vorschlag lässt sich nicht vertrauen",
            "This proposal cannot be trusted",
        );
    };
    if !sender.verified {
        return refuse(
            "Der Absender dieses Vorschlags ließ sich nicht bestätigen",
            "The sender of this proposal could not be verified",
        );
    }
    if matches!(proposal.state.as_str(), "counter-accepted" | "counter-kept") {
        return refuse(
            "Über diesen Vorschlag ist entschieden",
            "This proposal is decided",
        );
    }
    let rid = proposal.recurrence_id.as_deref();
    let times = proposal
        .start_utc
        .zip(proposal.end_utc)
        .filter(|_| revision_of(&event, rid) == proposal.sequence);
    let Some((start_utc, end_utc)) = times else {
        return refuse(
            "Der Vorschlag gilt für eine ältere Fassung des Termins",
            "The proposal is for an older version of the event",
        );
    };
    if !counter_scope_ok(&event, rid) {
        return refuse(
            "Der Vorschlag nennt keinen einzelnen Termin der Serie",
            "The proposal names no single meeting of the series",
        );
    }
    Ok(OpenCounter {
        proposal,
        event,
        start_utc,
        end_utc,
    })
}

/// The zone the event's start is written in, when the editor can write it.
fn zone_of(event: &CalObjectRow, recurrence_id: Option<&str>) -> Zone {
    parse_calendar(&event.ics)
        .ok()
        .and_then(|root| {
            let start = read_time(pick_component(&root, recurrence_id)?.prop("DTSTART"), None)?;
            Zone::iana(start.tzid.as_deref().filter(|tzid| is_valid_iana(tzid))?)
        })
        .unwrap_or_else(Zone::utc)
}

fn mark_decided(
    db: &Connection,
    proposal: &StoredInvitation,
    state: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE invitations SET state = ?1, responded_at = ?2 WHERE id = ?3",
        params![state, now_ms, proposal.id],
    )?;
    Ok(())
}

/// Accepts the proposed time: the event (or the one meeting) moves and every
/// guest gets the update, which asks them to answer again.
pub(super) fn accept_counter(
    db: &Connection,
    invitation_id: i64,
    comment: Option<&str>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let counter = open_counter(db, invitation_id)?;
    let rid = counter.proposal.recurrence_id.clone();
    let zone = zone_of(&counter.event, rid.as_deref());
    let wall = |ms: i64| zone.utc_to_wall(ms).to_iso_string();
    let args = UpdateArgs {
        scope: if rid.is_some() {
            EditScope::This
        } else {
            EditScope::All
        },
        recurrence_id: rid,
        patch: EventPatch {
            time: Some(EventTimePatch {
                all_day: false,
                start: wall(counter.start_utc),
                end: wall(counter.end_utc),
                tzid: Some(zone.id.clone()),
            }),
            ..EventPatch::default()
        },
    };
    let options = SchedulingOptions {
        notify: Some(true),
        message: comment.map(str::to_owned),
    };
    // One event or one meeting: nothing is split, so no second UID is used.
    update_event(db, counter.event.id, args, "", &options, now_ms)?;
    mark_decided(db, &counter.proposal, "counter-accepted", now_ms)?;
    Ok(())
}

/// Keeps the time: the proposing guest alone is told.
pub(super) fn keep_time(
    db: &Connection,
    outbox: &dyn ItipOutbox,
    invitation_id: i64,
    comment: Option<&str>,
    now_ms: i64,
) -> Result<(), SchedulingError> {
    let counter = open_counter(db, invitation_id)?;
    let (proposal, event) = (&counter.proposal, &counter.event);
    let (_, account) = writable_calendar(db, event.calendar_id)?;
    let organizer = organizer_of(&event.ics).unwrap_or_default();
    let (Some(sender), Some(proposer)) = (
        mail_account_for_address(db, &organizer, &account)?,
        proposal.attendees.first(),
    ) else {
        return refuse(
            "Für die Adresse des Organisators ist kein Mailkonto eingerichtet",
            "No mail account is set up for the organizer address",
        );
    };
    let lang = mail_language(db)?;
    let rid = proposal.recurrence_id.as_deref();
    let when = event_time_of(event, rid).map(|time| {
        mail_when(
            lang,
            &Span {
                start_utc: time.start_utc,
                end_utc: time.end_utc,
                all_day: time.all_day,
                tzid: Some(zone_of(event, rid).id),
            },
        )
    });
    let content = render_answer_mail(
        &AnswerMail {
            kind: AnswerMailKind::Keep,
            event: MailEvent {
                title: proposal.summary.clone().or_else(|| event.summary.clone()),
                when,
                location: proposal.location.clone(),
                ..MailEvent::default()
            },
            speaker: organizer_person(db, &account, &organizer)?,
            comment: comment.map(str::to_owned),
        },
        lang,
    );
    let mail = ItipMail {
        mail_account_id: sender.id,
        uid: proposal.uid.clone(),
        to: vec![proposer.email.to_ascii_lowercase()],
        method: ItipMethod::DeclineCounter,
        ics: build_declinecounter_ics(&proposal.ics, now_ms, comment)
            .map_err(SchedulingError::Event)?,
        content,
    };
    send_itip_mail(db, outbox, &mail, now_ms)?;
    mark_decided(db, proposal, "counter-kept", now_ms)?;
    Ok(())
}
