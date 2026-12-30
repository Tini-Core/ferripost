//! Which of the user's addresses answers an invitation ("Answer as").
//!
//! An answer names one ATTENDEE (RFC 5546 §3.2.3). The choices are the user's
//! own addresses only: those the invitation lists, then the addresses of the
//! mail accounts. An address the invitation went to that is not the user's (a
//! list, a shared mailbox) is never offered: answering as it would speak for
//! everyone behind it.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};

use super::mailer::{SchedulingError, refuse};
use super::{AnswerAs, StoredInvitation, mail_account_with_address, my_addresses};

/// The addresses a mail was sent to (To and Cc).
fn recipients_of(db: &Connection, message_id: i64) -> rusqlite::Result<HashSet<String>> {
    #[derive(serde::Deserialize)]
    struct Recipient {
        #[serde(default)]
        address: Option<String>,
    }
    let lists: Option<[Option<String>; 2]> = db
        .query_row(
            "SELECT to_json, cc_json FROM messages WHERE id = ?1",
            [message_id],
            |row| Ok([row.get(0)?, row.get(1)?]),
        )
        .optional()?;
    Ok(lists
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|json| serde_json::from_str::<Vec<Recipient>>(&json).ok())
        .flatten()
        .filter_map(|recipient| Some(recipient.address?.to_ascii_lowercase()))
        .collect())
}

pub(super) fn answer_as_of(
    db: &Connection,
    invitation: &StoredInvitation,
    mail_account_id: i64,
) -> Result<AnswerAs, SchedulingError> {
    let mine = my_addresses(db)?;
    let guests: Vec<String> = invitation
        .attendees
        .iter()
        .map(|guest| guest.email.to_ascii_lowercase())
        .collect();
    let accounts: Vec<String> = db
        .prepare(
            "SELECT lower(email) FROM accounts WHERE login_account_id IS NULL OR id = ?1
             ORDER BY id = ?1 DESC, id",
        )?
        .query_map([mail_account_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let listed = guests.iter().filter(|email| mine.contains(*email));
    let not_listed = listed.clone().next().is_none();
    let address = invitation.my_address();
    let mut choices: Vec<String> = Vec::new();
    for choice in listed.chain(&accounts) {
        if choice.contains('@') && !choices.contains(choice) {
            choices.push(choice.clone());
        }
    }
    if let Some(address) = &address
        && !choices.contains(address)
    {
        choices.insert(0, address.clone());
    }
    let mut through = None;
    if not_listed {
        let sent_to = recipients_of(db, invitation.message_id)?;
        let mut hits = guests.iter().filter(|email| sent_to.contains(*email));
        if let (Some(only), None) = (hits.next(), hits.next()) {
            through = Some(only.clone());
        }
    }
    Ok(AnswerAs {
        invited: address.as_ref().is_some_and(|a| guests.contains(a)),
        address,
        through,
        choices,
    })
}

/// The address chosen under "Answer as", checked against what may answer.
pub(super) fn chosen_answer_as(
    db: &Connection,
    invitation: &StoredInvitation,
    mail_account_id: i64,
    wanted: &str,
) -> Result<String, SchedulingError> {
    let address = wanted.trim().to_ascii_lowercase();
    if answer_as_of(db, invitation, mail_account_id)?
        .choices
        .contains(&address)
    {
        return Ok(address);
    }
    refuse(
        "Mit dieser Adresse kannst du hier nicht antworten",
        "You cannot answer with this address here",
    )
}

/// The account an answer goes out from, and the sender to name when that is
/// not the answering address (SENT-BY, RFC 5545 §3.2.18).
pub(super) struct ReplySender {
    pub mail_account_id: i64,
    pub sent_by: Option<String>,
}

/// The account that owns the answering address, otherwise the one that
/// received the invitation.
pub(super) fn reply_sender(
    db: &Connection,
    my_address: &str,
    receiving_account_id: i64,
) -> rusqlite::Result<ReplySender> {
    if let Some(own) = mail_account_with_address(db, my_address)? {
        return Ok(ReplySender {
            mail_account_id: own.id,
            sent_by: None,
        });
    }
    let receiving: Option<String> = db
        .query_row(
            "SELECT lower(email) FROM accounts WHERE id = ?1",
            [receiving_account_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(ReplySender {
        mail_account_id: receiving_account_id,
        sent_by: receiving.filter(|email| !email.eq_ignore_ascii_case(my_address)),
    })
}
