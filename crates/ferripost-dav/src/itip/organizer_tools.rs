//! Organizer tools backend: scheduling info aggregation, incoming answer/proposal
//! lookup, and safe CANCEL invitation removal.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::calendar::edit::{DeleteResult, EditScope, delete_from_ics};
use crate::calendar::ics::{mailto_address, parse_calendar};
use crate::calendar::repo::{self, CalAccountRow, RepoError};
use crate::itip::delivery::{GuestDelivery, list_delivery};
use crate::itip::{client_schedules, organizer_of};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestAnswer {
    pub email: String,
    pub partstat: String,
    pub comment: Option<String>,
    pub received_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestProposal {
    pub email: String,
    pub thread_key: Option<String>,
    pub message_id: i64,
    pub received_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInvitationLink {
    pub invitation_id: i64,
    pub partstat: Option<String>,
    pub organizer: Option<String>,
}

/// Complete scheduling context for opening an event in `EventEditor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSchedulingInfo {
    pub account_id: i64,
    pub auto_schedule: bool,
    pub server_sends: bool,
    pub server_host: Option<String>,
    pub own_address: Option<String>,
    pub my_addresses: Vec<String>,
    pub organizer_is_me: bool,
    pub send_waiting: bool,
    pub delivery: Vec<GuestDelivery>,
    pub answers: Vec<GuestAnswer>,
    pub proposals: Vec<GuestProposal>,
    pub invitation: Option<EventInvitationLink>,
}

/// Whether the CalDAV server sends scheduling messages for `account`.
pub fn server_sends_invitations(account: &CalAccountRow) -> bool {
    if !account.auto_schedule {
        return false;
    }
    account.itip_sender.as_deref() != Some("ferripost")
}

/// Extracts all known user email addresses from a `CalAccountRow` + mail accounts.
pub fn collect_my_addresses(
    account: &CalAccountRow,
    mail_addresses: &[String],
) -> (Option<String>, Vec<String>) {
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&account.user_addresses) {
        for addr in parsed {
            let clean = addr
                .trim()
                .trim_start_matches("mailto:")
                .to_ascii_lowercase();
            if clean.contains('@') && seen.insert(clean.clone()) {
                list.push(clean);
            }
        }
    }
    if account.username.contains('@') {
        let lower = account.username.trim().to_ascii_lowercase();
        if seen.insert(lower.clone()) {
            list.push(lower);
        }
    }
    for addr in mail_addresses {
        let lower = addr.trim().to_ascii_lowercase();
        if lower.contains('@') && seen.insert(lower.clone()) {
            list.push(lower);
        }
    }
    let own = list.first().cloned();
    (own, list)
}

/// Loads scheduling context for a calendar and optional existing object.
pub fn load_scheduling_info(
    db: &Connection,
    calendar_id: i64,
    object_id: Option<i64>,
    mail_addresses: &[String],
) -> Result<Option<EventSchedulingInfo>, RepoError> {
    let Some(cal) = repo::get_calendar(db, calendar_id)? else {
        return Ok(None);
    };
    let Some(account) = repo::get_cal_account(db, cal.account_id)? else {
        return Ok(None);
    };
    let (own_address, my_addresses) = collect_my_addresses(&account, mail_addresses);
    let my_set: HashSet<String> = my_addresses.iter().cloned().collect();
    let server_host = url::Url::parse(&account.server_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned));

    let obj = match object_id {
        Some(id) => repo::get_object(db, id)?,
        None => None,
    };

    let (organizer_is_me, server_sends, send_waiting, delivery, answers, proposals, invitation) =
        if let Some(obj) = obj {
            let org = organizer_of(&obj.ics);
            let org_is_me = match &org {
                None => true,
                Some(email) => my_set.contains(email),
            };
            let s_sends = server_sends_invitations(&account) && !client_schedules(&obj.ics);
            let waiting: i64 = db.query_row(
                "SELECT count(*) FROM cal_itip_queue WHERE account_id = ?1 AND uid = ?2",
                params![account.id, obj.uid],
                |r| r.get(0),
            )?;
            let delivery = list_delivery(db, &obj.uid)?;
            let answers = list_guest_answers(db, &obj.uid)?;
            let proposals = list_guest_proposals(db, &obj.uid)?;
            let invitation = if !org_is_me {
                find_invitation_link(db, &obj.uid, obj.id)?
            } else {
                None
            };
            (
                org_is_me,
                s_sends,
                waiting > 0,
                delivery,
                answers,
                proposals,
                invitation,
            )
        } else {
            (
                true,
                server_sends_invitations(&account),
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                None,
            )
        };

    Ok(Some(EventSchedulingInfo {
        account_id: account.id,
        auto_schedule: account.auto_schedule,
        server_sends,
        server_host,
        own_address,
        my_addresses,
        organizer_is_me,
        send_waiting,
        delivery,
        answers,
        proposals,
        invitation,
    }))
}

fn list_guest_answers(db: &Connection, uid: &str) -> rusqlite::Result<Vec<GuestAnswer>> {
    let mut stmt = db.prepare(
        "SELECT i.ics, coalesce(m.date, i.created_at) AS received_at
         FROM invitations i
         LEFT JOIN messages m ON m.id = i.message_id
         WHERE i.uid = ?1 AND i.method = 'REPLY'
         ORDER BY received_at DESC",
    )?;
    let rows = stmt
        .query_map([uid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (ics, received_at) in rows {
        let Ok(root) = parse_calendar(&ics) else {
            continue;
        };
        for ev in root.children_named("VEVENT") {
            let comment = ev
                .prop_value("COMMENT")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            for prop in ev.props_named("ATTENDEE") {
                let Some(email) = mailto_address(&prop.value) else {
                    continue;
                };
                if !seen.insert(email.clone()) {
                    continue;
                }
                let partstat = prop
                    .param("PARTSTAT")
                    .unwrap_or("NEEDS-ACTION")
                    .to_ascii_uppercase();
                out.push(GuestAnswer {
                    email,
                    partstat,
                    comment: comment.clone(),
                    received_at,
                });
            }
        }
    }
    Ok(out)
}

fn list_guest_proposals(db: &Connection, uid: &str) -> rusqlite::Result<Vec<GuestProposal>> {
    let mut stmt = db.prepare(
        "SELECT i.message_id, i.ics, m.thread_key, coalesce(m.date, i.created_at) AS received_at
         FROM invitations i
         LEFT JOIN messages m ON m.id = i.message_id
         WHERE i.uid = ?1 AND i.method = 'COUNTER'
         ORDER BY received_at DESC",
    )?;
    let rows = stmt
        .query_map([uid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (message_id, ics, thread_key, received_at) in rows {
        let Ok(root) = parse_calendar(&ics) else {
            continue;
        };
        for ev in root.children_named("VEVENT") {
            for prop in ev.props_named("ATTENDEE") {
                let Some(email) = mailto_address(&prop.value) else {
                    continue;
                };
                if seen.insert(email.clone()) {
                    out.push(GuestProposal {
                        email,
                        thread_key: thread_key.clone(),
                        message_id,
                        received_at,
                    });
                }
            }
        }
    }
    Ok(out)
}

fn find_invitation_link(
    db: &Connection,
    uid: &str,
    object_id: i64,
) -> rusqlite::Result<Option<EventInvitationLink>> {
    let row = db
        .query_row(
            "SELECT id, coalesce(responded_partstat, my_partstat), organizer
             FROM invitations
             WHERE (cal_object_id = ?1 OR uid = ?2) AND method = 'REQUEST'
             ORDER BY sequence DESC, coalesce(dtstamp, 0) DESC, id DESC
             LIMIT 1",
            params![object_id, uid],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(
        row.map(|(invitation_id, partstat, organizer)| EventInvitationLink {
            invitation_id,
            partstat: partstat.map(|s| s.to_ascii_uppercase()),
            organizer,
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveCancelledOutcome {
    Removed,
    AlreadyGone,
    OrganizerMismatch,
    InvalidMethod,
}

/// Safely removes the local calendar event referenced by a `CANCEL` invitation.
///
/// Security invariant: verifies that the cancellation's organizer matches the
/// stored event's `ORGANIZER` before deleting or modifying the local copy.
pub fn remove_cancelled_event(
    db: &Connection,
    invitation_id: i64,
    now_ms: i64,
) -> Result<RemoveCancelledOutcome, RepoError> {
    let row = db
        .query_row(
            "SELECT uid, method, organizer, recurrence_id FROM invitations WHERE id = ?1",
            [invitation_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((uid, method, cancel_org, recurrence_id)) = row else {
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    if !method.eq_ignore_ascii_case("CANCEL") {
        return Ok(RemoveCancelledOutcome::InvalidMethod);
    }
    let Some(obj) = repo::find_object_by_uid_any_calendar(db, &uid)? else {
        db.execute(
            "UPDATE invitations SET state = 'removed' WHERE uid = ?1 AND method = 'CANCEL'",
            [&uid],
        )?;
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    let stored_org = organizer_of(&obj.ics);
    let cancel_norm = cancel_org.as_deref().map(|s| s.trim().to_ascii_lowercase());
    if stored_org.is_some() && stored_org != cancel_norm {
        return Ok(RemoveCancelledOutcome::OrganizerMismatch);
    }
    let Some(cal) = repo::get_calendar(db, obj.calendar_id)? else {
        return Ok(RemoveCancelledOutcome::AlreadyGone);
    };
    let scope = if recurrence_id.is_some() && obj.has_rrule {
        EditScope::This
    } else {
        EditScope::All
    };
    let deleted = delete_from_ics(&obj.ics, scope, recurrence_id.as_deref(), now_ms, true)
        .map_err(|_| RepoError::ObjectNotFound)?;
    match deleted {
        DeleteResult::Delete => {
            repo::enqueue_delete(db, &obj, &cal, now_ms)?;
        }
        DeleteResult::Update(updated_ics) => {
            repo::enqueue_update(db, &obj, &cal, &updated_ics, now_ms)?;
        }
    }
    db.execute(
        "UPDATE invitations SET state = 'removed' WHERE uid = ?1 AND method = 'CANCEL'",
        [&uid],
    )?;
    Ok(RemoveCancelledOutcome::Removed)
}
