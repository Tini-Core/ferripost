//! Compares the recipients of a mail with the mails of the user, when Send is
//! pressed. The rules are in `ferripost-core`; here everybody is dropped who is
//! no surprise, so that the warning stays rare.

use std::rc::Rc;
use std::sync::Arc;

use ferripost_core::{MailPeople, UnusualRecipient, company_of, looks_like};
use ferripost_db::{Result, repos};
use rusqlite::Connection;

use super::services::LiveAppServices;
use crate::composer::Envelope;
use crate::composer::mail_core::RecipientCheck;

/// The check for one composer. `answers_as` is the account of an answered
/// thread; a new mail names its account itself.
pub(crate) fn recipient_check(
    services: &Arc<LiveAppServices>,
    answers_as: Option<i64>,
) -> RecipientCheck {
    let services = services.clone();
    Rc::new(move |envelope, conversation| {
        let account = envelope.account_id.or(answers_as);
        let found = services
            .db()
            .read(|conn| find(conn, account, envelope, conversation));
        // The mail can still go out, it is only not compared.
        found.unwrap_or_else(|error| {
            services.report("comparing recipients", &error);
            Vec::new()
        })
    })
}

fn find(
    conn: &Connection,
    account: Option<i64>,
    envelope: &Envelope,
    conversation: Vec<String>,
) -> Result<Vec<UnusualRecipient>> {
    let lower = |addresses: &[String]| -> Vec<String> {
        addresses.iter().map(|a| a.trim().to_lowercase()).collect()
    };
    let accounts = repos::list_accounts(conn)?;
    let sender = if envelope.from_addr.is_empty() {
        let account = accounts.iter().find(|a| Some(a.id) == account);
        account.map(|a| a.email.to_lowercase()).unwrap_or_default()
    } else {
        envelope.from_addr.to_lowercase()
    };
    let more = repos::list_sender_addresses(conn)?;
    let own = accounts
        .iter()
        .map(|a| a.email.to_lowercase())
        .chain(more.into_iter().map(|sender| sender.email))
        .collect();
    let people = MailPeople {
        sender,
        own,
        recipients: lower(&[&envelope.to[..], &envelope.cc, &envelope.bcc].concat()),
        conversation: lower(&conversation),
    };
    let mut found = lookalikes(conn, &people)?;
    if let Some(finding) = people.out_of_place() {
        let asked: Vec<String> = found.iter().flat_map(|f| f.addresses().to_vec()).collect();
        found.extend(drop_known(conn, &people, finding, &asked)?);
    }
    Ok(found)
}

fn lookalikes(conn: &Connection, people: &MailPeople) -> Result<Vec<UnusualRecipient>> {
    let written = repos::written_addresses(conn)?;
    let mut found: Vec<UnusualRecipient> = Vec::new();
    for address in &people.recipients {
        let asked = found.iter().any(|f| f.addresses().contains(address));
        if asked || written.contains(address) || people.own.contains(address) {
            continue;
        }
        let seen = people.conversation.contains(address) || repos::has_mail_with(conn, address)?;
        if let Some(known) = looks_like(address, &written, &people.own, seen) {
            found.push(UnusualRecipient::LooksLike {
                address: address.clone(),
                known,
            });
        }
    }
    Ok(found)
}

/// Leaves out who was on a mail with these people before, others of the same
/// company, and who is asked about already.
fn drop_known(
    conn: &Connection,
    people: &MailPeople,
    finding: UnusualRecipient,
    asked: &[String],
) -> Result<Option<UnusualRecipient>> {
    let (UnusualRecipient::NewTogether { addresses, company }
    | UnusualRecipient::LeavesCompany { addresses, company }) = &finding
    else {
        return Ok(Some(finding));
    };
    let mut new = Vec::new();
    let mut known_companies = Vec::new();
    for address in addresses {
        if repos::was_on_mail_with(conn, address, company, &people.own)? {
            known_companies.extend(company_of(address));
        } else if !asked.contains(address) {
            new.push(address.clone());
        }
    }
    new.retain(|address| company_of(address).is_none_or(|c| !known_companies.contains(&c)));
    if new.is_empty() {
        return Ok(None);
    }
    let company = company.clone();
    Ok(Some(match finding {
        UnusualRecipient::LeavesCompany { .. } => UnusualRecipient::LeavesCompany {
            addresses: new,
            company,
        },
        _ => UnusualRecipient::NewTogether {
            addresses: new,
            company,
        },
    }))
}
