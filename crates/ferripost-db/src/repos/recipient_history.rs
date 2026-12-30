//! Who the user wrote to and who was on a mail together, for the warning about
//! unusual recipients.

use ferripost_core::{company_of, is_same_company};
use rusqlite::{Connection, params};

use crate::Result;

/// So many mails of one person are looked at, the newest first.
const MAX_MAILS: i64 = 2_000;
/// The copy of a mail takes a while to arrive in Sent. Until then the mail is
/// only in the outbox, among the last ones.
const RECENT_OUTBOX: i64 = 50;

/// Lowercase addresses the user wrote to or keeps in an address book.
pub fn written_addresses(db: &Connection) -> Result<Vec<String>> {
    let mut found = db.prepare_cached(
        "SELECT addr FROM contact_stats WHERE sent_count > 0
         UNION SELECT lower(email) FROM dav_contact_emails",
    )?;
    let found = found.query_map([], |row| row.get(0))?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

/// Calls `visit` with everybody on each mail that `address` wrote or got, until
/// it returns `true`. Returns whether it did.
fn any_mail_with(
    db: &Connection,
    address: &str,
    visit: impl Fn(&[String]) -> bool,
) -> Result<bool> {
    // The index splits an address into words, so other addresses match too.
    let words = format!("recipients : \"{}\"", address.replace('"', "\"\""));
    let mut mails = db.prepare_cached(
        "SELECT json_array(m.from_addr), m.to_json, m.cc_json FROM messages m
         WHERE m.id IN (SELECT id FROM messages WHERE lower(from_addr) = ?1
                        ORDER BY id DESC LIMIT ?3)
            OR m.id IN (SELECT rowid FROM message_words WHERE message_words MATCH ?2
                        ORDER BY rowid DESC LIMIT ?3)
         UNION ALL
         SELECT json_extract(o.payload_json, '$.to'), json_extract(o.payload_json, '$.cc'),
                json_extract(o.payload_json, '$.bcc')
         FROM outbox o
         WHERE o.id > (SELECT max(id) FROM outbox) - ?4
           AND o.state IN ('pending', 'sending', 'sent') AND json_valid(o.payload_json)",
    )?;
    let mut rows = mails.query(params![address, words, MAX_MAILS, RECENT_OUTBOX])?;
    while let Some(row) = rows.next()? {
        let mut people = Vec::new();
        for column in 0..3 {
            let json: Option<String> = row.get(column)?;
            let list =
                json.and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(&json).ok());
            people.extend(list.into_iter().flatten().filter_map(|entry| {
                let address = entry.as_str().or_else(|| entry.get("address")?.as_str())?;
                Some(address.trim().to_lowercase())
            }));
        }
        if people.iter().any(|person| person == address) && visit(&people) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether there is any mail to or from this address.
pub fn has_mail_with(db: &Connection, address: &str) -> Result<bool> {
    any_mail_with(db, address, |_| true)
}

/// Whether this person was on a mail with somebody of `company`. The user's
/// `own` addresses do not count.
pub fn was_on_mail_with(
    db: &Connection,
    address: &str,
    company: &str,
    own: &[String],
) -> Result<bool> {
    any_mail_with(db, address, |people| {
        people.iter().any(|person| {
            person != address
                && !own.contains(person)
                && company_of(person).is_some_and(|theirs| is_same_company(&theirs, company))
        })
    })
}
