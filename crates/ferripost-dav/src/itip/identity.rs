//! "Me" in terms of invitations: the addresses of the mail accounts plus user
//! names and calendar addresses of the calendar accounts. All lowercase.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};

use super::invite_mail::MailPerson;
use crate::calendar::repo::{self, CalAccountRow, RepoError};

fn normalized(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let value = value.strip_prefix("mailto:").unwrap_or(&value);
    value.contains('@').then(|| value.to_owned())
}

/// The user name (when it is an address) and the addresses the calendar
/// server knows for this account.
pub fn calendar_account_addresses(account: &CalAccountRow) -> Vec<String> {
    let listed: Vec<String> = serde_json::from_str(&account.user_addresses).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for value in std::iter::once(&account.username).chain(&listed) {
        if let Some(address) = normalized(value)
            && !out.contains(&address)
        {
            out.push(address);
        }
    }
    out
}

/// Every address that means "me". A shared mailbox is not one person.
pub fn my_addresses(db: &Connection) -> Result<HashSet<String>, RepoError> {
    let mut stmt = db.prepare("SELECT email FROM accounts WHERE login_account_id IS NULL")?;
    let mail: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut mine: HashSet<String> = mail.iter().filter_map(|email| normalized(email)).collect();
    for account in repo::list_cal_accounts(db)? {
        mine.extend(calendar_account_addresses(&account));
    }
    Ok(mine)
}

/// A mail account that can send for an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendingAccount {
    pub id: i64,
    pub email: String,
    pub display_name: Option<String>,
}

fn sending_account(
    db: &Connection,
    filter: &str,
    value: &dyn rusqlite::ToSql,
) -> rusqlite::Result<Option<SendingAccount>> {
    // `filter` is one of the two fixed conditions below; the value is bound.
    db.query_row(
        &format!("SELECT id, email, display_name FROM accounts WHERE {filter} LIMIT 1"),
        [value],
        |row| {
            Ok(SendingAccount {
                id: row.get(0)?,
                email: row.get(1)?,
                display_name: row.get(2)?,
            })
        },
    )
    .optional()
}

fn linked_mail_account(
    db: &Connection,
    account: &CalAccountRow,
) -> rusqlite::Result<Option<SendingAccount>> {
    match account.mail_account_id {
        Some(id) => sending_account(db, "id = ?1", &id),
        None => Ok(None),
    }
}

/// The mail account that owns the address.
pub(super) fn mail_account_with_address(
    db: &Connection,
    address: &str,
) -> rusqlite::Result<Option<SendingAccount>> {
    sending_account(db, "lower(email) = ?1", &address.to_ascii_lowercase())
}

/// The mail account that owns the address, or the one linked to the calendar
/// account.
pub fn mail_account_for_address(
    db: &Connection,
    address: &str,
    fallback: &CalAccountRow,
) -> rusqlite::Result<Option<SendingAccount>> {
    match mail_account_with_address(db, address)? {
        Some(found) => Ok(Some(found)),
        None => linked_mail_account(db, fallback),
    }
}

/// The user's own address in a calendar account (organizer of new events).
pub fn own_address_of(
    db: &Connection,
    account: &CalAccountRow,
) -> rusqlite::Result<Option<String>> {
    let linked = linked_mail_account(db, account)?.and_then(|mail| normalized(&mail.email));
    Ok(linked.or_else(|| calendar_account_addresses(account).into_iter().next()))
}

/// The organizer as the mail names them: display name of the mail account
/// that sends.
pub fn organizer_person(
    db: &Connection,
    account: &CalAccountRow,
    organizer: &str,
) -> rusqlite::Result<MailPerson> {
    let mail = mail_account_for_address(db, organizer, account)?;
    Ok(MailPerson {
        name: mail
            .and_then(|mail| mail.display_name)
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty()),
        email: organizer.to_owned(),
    })
}
