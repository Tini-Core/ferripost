//! CardDAV contacts & vCard parser (RFC 6350/2426, tolerant of 2.1).
//!
//! Security: `PHOTO`, `LOGO`, `SOUND`, `KEY` are explicitly dropped before
//! storing — images are never decoded and remote URLs never fetched. Raw
//! vCard capped at 64 KiB, 50,000 cards per address book.

use std::collections::HashMap;

use rusqlite::{Connection, params};

pub const MAX_CARD_BYTES: usize = 64 * 1024;
pub const MAX_CARDS_PER_BOOK: usize = 50_000;
pub const MAX_VALUES: usize = 20;
pub const MAX_VALUE_LEN: usize = 500;

/// Properties that are never stored (binary data/keys/external URLs).
pub const DROPPED_PROPS: [&str; 4] = ["PHOTO", "LOGO", "SOUND", "KEY"];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VCardValue {
    pub value: String,
    /// First meaningful TYPE (home, work, cell …), lowercase.
    pub value_type: Option<String>,
    pub pref: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedVCard {
    pub version: Option<String>,
    pub uid: Option<String>,
    pub full_name: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub org: Option<String>,
    pub emails: Vec<VCardValue>,
    pub phones: Vec<VCardValue>,
}

#[derive(Debug)]
struct Line {
    name: String,
    params: HashMap<String, Vec<String>>,
    value: String,
}

/// Unfold lines (CRLF/LF + space/tab) and QP soft breaks (vCard 2.1).
pub fn unfold(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let raw: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let mut line = raw[i].to_owned();
        // QP soft break: line ends with '=' and the head declares QP
        let head = line.split(':').next().unwrap_or("");
        if head.to_ascii_uppercase().contains("QUOTED-PRINTABLE") {
            while line.ends_with('=') && i + 1 < raw.len() {
                i += 1;
                line.pop();
                line.push_str(raw[i]);
            }
        }
        // Standard folding: continuation lines start with space/tab
        while i + 1 < raw.len() && (raw[i + 1].starts_with(' ') || raw[i + 1].starts_with('\t')) {
            i += 1;
            line.push_str(&raw[i][1..]);
        }
        if !line.is_empty() {
            out.push(line);
        }
        i += 1;
    }
    out
}

fn index_outside_quotes(s: &str, ch: char) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ch && !quoted {
            return Some(i);
        }
    }
    None
}

fn split_outside_quotes(s: &str, ch: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == ch && !quoted {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

fn property_name(head: &str) -> String {
    let name = head.split(';').next().unwrap_or(head);
    name.rsplit('.')
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_uppercase()
}

fn parse_line(line: &str) -> Option<Line> {
    let colon = index_outside_quotes(line, ':')?;
    if colon == 0 {
        return None;
    }
    let head = &line[..colon];
    let value = &line[colon + 1..];
    let parts = split_outside_quotes(head, ';');
    let name = property_name(parts[0]);
    if name.is_empty() {
        return None;
    }
    let mut params: HashMap<String, Vec<String>> = HashMap::new();
    for p in parts.iter().skip(1) {
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let values: Vec<String> = split_outside_quotes(v, ',')
                .iter()
                .map(|s| s.trim().trim_matches('"').to_owned())
                .collect();
            // TYPE="voice,work" (vCard 4.0) may carry several values when quoted
            let flat: Vec<String> = if key == "TYPE" {
                values
                    .iter()
                    .flat_map(|v| {
                        v.split(',')
                            .map(|x| x.trim().to_owned())
                            .collect::<Vec<_>>()
                    })
                    .collect()
            } else {
                values
            };
            params.entry(key).or_default().extend(flat);
        } else {
            // vCard 2.1: a bare token (WORK, PREF, QUOTED-PRINTABLE)
            let token = p.trim().to_ascii_uppercase();
            if ["QUOTED-PRINTABLE", "BASE64", "8BIT", "7BIT"].contains(&token.as_str()) {
                params.entry("ENCODING".to_owned()).or_default().push(token);
            } else {
                params.entry("TYPE".to_owned()).or_default().push(token);
            }
        }
    }
    Some(Line {
        name,
        params,
        value: value.to_owned(),
    })
}

fn decode_quoted_printable(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split at unescaped `sep`, then resolve `\\` `\,` `\;` `\n`.
fn split_escaped(value: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => cur.push('\n'),
                Some(other) => cur.push(other),
                None => cur.push('\\'),
            }
        } else if c == sep {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    parts.push(cur);
    parts
}

fn line_value(line: &Line) -> String {
    if line
        .params
        .get("ENCODING")
        .and_then(|v| v.first())
        .is_some_and(|e| e.eq_ignore_ascii_case("QUOTED-PRINTABLE"))
    {
        decode_quoted_printable(&line.value)
    } else {
        line.value.clone()
    }
}

fn type_of(line: &Line) -> (Option<String>, bool) {
    let types: Vec<String> = line
        .params
        .get("TYPE")
        .map(|v| v.iter().map(|t| t.to_ascii_lowercase()).collect())
        .unwrap_or_default();
    let mut pref = types.iter().any(|t| t == "pref");
    if line
        .params
        .get("PREF")
        .and_then(|v| v.first())
        .is_some_and(|p| p == "1")
    {
        pref = true;
    }
    let value_type = types
        .iter()
        .find(|t| !["pref", "internet", "voice", "x-inet"].contains(&t.as_str()))
        .cloned();
    (value_type, pref)
}

fn clip(value: &str) -> String {
    let v = value.trim();
    if v.chars().count() > MAX_VALUE_LEN {
        v.chars().take(MAX_VALUE_LEN).collect()
    } else {
        v.to_owned()
    }
}

/// Canonicalize an email (mailto: prefix, angle brackets, lowercase).
pub fn normalize_email(raw: &str) -> Option<String> {
    let mut v = raw.trim();
    if let Some(rest) = v
        .strip_prefix("mailto:")
        .or_else(|| v.strip_prefix("MAILTO:"))
    {
        v = rest;
    }
    // Angle brackets
    if let Some(start) = v.find('<')
        && let Some(end) = v.find('>')
        && start < end
    {
        v = &v[start + 1..end];
    }
    let v = v.trim().to_ascii_lowercase();
    let valid = v.contains('@')
        && !v.contains([' ', '<', '>'])
        && v.split('@').count() == 2
        && v.rsplit('@').next().is_some_and(|d| d.contains('.'))
        && v.len() <= 320;
    if valid { Some(v) } else { None }
}

fn build_card(lines: &[Line]) -> Option<ParsedVCard> {
    let mut card = ParsedVCard {
        version: None,
        uid: None,
        full_name: String::new(),
        given_name: None,
        family_name: None,
        org: None,
        emails: Vec::new(),
        phones: Vec::new(),
    };
    let mut fn_name = String::new();
    let mut composed = String::new();
    for line in lines {
        if DROPPED_PROPS.contains(&line.name.as_str()) {
            continue; // never stored, never decoded, never fetched
        }
        let value = line_value(line);
        match line.name.as_str() {
            "VERSION" => card.version = Some(value.trim().to_owned()),
            "UID" => {
                let uid = clip(&split_escaped(&value, '\0')[0]);
                let uid = uid
                    .strip_prefix("urn:uuid:")
                    .or_else(|| uid.strip_prefix("URN:UUID:"))
                    .unwrap_or(&uid)
                    .to_owned();
                if !uid.is_empty() {
                    card.uid = Some(uid);
                }
            }
            "FN" => {
                if fn_name.is_empty() {
                    fn_name = clip(&split_escaped(&value, '\0')[0]);
                }
            }
            "N" => {
                let parts = split_escaped(&value, ';');
                let family = parts.first().map(|s| clip(s)).unwrap_or_default();
                let given = parts.get(1).map(|s| clip(s)).unwrap_or_default();
                let additional = parts.get(2).map(|s| clip(s)).unwrap_or_default();
                let prefix = parts.get(3).map(|s| clip(s)).unwrap_or_default();
                if !family.is_empty() {
                    card.family_name = Some(family.clone());
                }
                if !given.is_empty() {
                    card.given_name = Some(given.clone());
                }
                composed = [prefix, given, additional, family]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            "ORG" => {
                if card.org.is_none() {
                    let org = clip(&split_escaped(&value, ';')[0]);
                    if !org.is_empty() {
                        card.org = Some(org);
                    }
                }
            }
            "EMAIL" => {
                if card.emails.len() >= MAX_VALUES {
                    continue;
                }
                let raw = split_escaped(&value, '\0')[0].clone();
                let Some(email) = normalize_email(&raw) else {
                    continue;
                };
                if card.emails.iter().any(|e| e.value == email) {
                    continue;
                }
                let (value_type, pref) = type_of(line);
                card.emails.push(VCardValue {
                    value: email,
                    value_type,
                    pref,
                });
            }
            "TEL" => {
                if card.phones.len() >= MAX_VALUES {
                    continue;
                }
                let raw = split_escaped(&value, '\0')[0].clone();
                let tel = clip(&raw);
                let tel = tel
                    .strip_prefix("tel:")
                    .or_else(|| tel.strip_prefix("TEL:"))
                    .unwrap_or(&tel)
                    .to_owned();
                if tel.is_empty() {
                    continue;
                }
                let (value_type, pref) = type_of(line);
                card.phones.push(VCardValue {
                    value: tel,
                    value_type,
                    pref,
                });
            }
            _ => {}
        }
    }
    card.full_name = if !fn_name.is_empty() {
        fn_name
    } else if !composed.is_empty() {
        composed
    } else {
        card.org.clone().unwrap_or_default()
    };
    if card.full_name.is_empty() && !card.emails.is_empty() {
        card.full_name = card.emails[0].value.clone();
    }
    if card.full_name.is_empty() && card.phones.is_empty() {
        return None;
    }
    Some(card)
}

/// All VCARD objects of a text (CardDAV returns one per resource).
pub fn parse_vcards(text: &str) -> Vec<ParsedVCard> {
    if text.len() > MAX_CARD_BYTES * 4 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current: Option<Vec<Line>> = None;
    for raw_line in unfold(text) {
        let trimmed = raw_line.trim();
        if trimmed.eq_ignore_ascii_case("BEGIN:VCARD") {
            current = Some(Vec::new());
            continue;
        }
        if trimmed.eq_ignore_ascii_case("END:VCARD") {
            if let Some(lines) = current.take()
                && let Some(card) = build_card(&lines)
            {
                out.push(card);
            }
            continue;
        }
        let Some(lines) = current.as_mut() else {
            continue;
        };
        if trimmed.is_empty() {
            continue;
        }
        if let Some(line) = parse_line(&raw_line) {
            lines.push(line);
        }
    }
    out
}

/// First card or `None` (empty/invalid/too large).
pub fn parse_vcard(text: &str) -> Option<ParsedVCard> {
    if text.len() > MAX_CARD_BYTES {
        return None;
    }
    parse_vcards(text).into_iter().next()
}

/// vCard text without photo/key lines (continuation lines are unfolded first).
pub fn strip_binary_properties(text: &str) -> String {
    let mut out = Vec::new();
    for line in unfold(text) {
        if let Some(colon) = index_outside_quotes(&line, ':')
            && colon > 0
        {
            let name = property_name(&line[..colon]);
            if DROPPED_PROPS.contains(&name.as_str()) {
                continue;
            }
        }
        out.push(line);
    }
    out.join("\r\n")
}

// --- SQLite repo ---------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DavContactRow {
    pub id: i64,
    pub addressbook_id: i64,
    pub href: String,
    pub etag: Option<String>,
    pub uid: String,
    pub full_name: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub org: Option<String>,
    pub emails_json: String,
    pub phones_json: String,
    pub search_text: String,
    pub raw_vcard: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum ContactsError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Upsert a parsed contact into `dav_contacts` + `dav_contact_emails`.
///
/// Atomicity (P1 #25): the contact upsert (`RETURNING id`) and the normalized
/// email index delete/rebuild happen in ONE SQLite transaction — a failure
/// midway through the email replacement rolls back the whole write, never
/// leaving stale or missing suggestions.
pub fn upsert_contact(
    db: &Connection,
    addressbook_id: i64,
    href: &str,
    etag: Option<&str>,
    card: &ParsedVCard,
    raw_vcard: Option<&str>,
    now_ms: i64,
) -> Result<i64, ContactsError> {
    let uid = card.uid.clone().unwrap_or_else(|| href.to_owned());
    let emails_json = serde_json::to_string(&card.emails)?;
    let phones_json = serde_json::to_string(&card.phones)?;
    let search_text = format!(
        "{} {} {}",
        card.full_name.to_ascii_lowercase(),
        card.org.as_deref().unwrap_or("").to_ascii_lowercase(),
        card.emails
            .iter()
            .map(|e| e.value.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let stripped = raw_vcard.map(strip_binary_properties);
    let tx = db.unchecked_transaction()?;
    let id: i64 = tx.query_row(
        "INSERT INTO dav_contacts (addressbook_id, href, etag, uid, full_name, given_name, family_name, org, emails, phones, search_text, raw_vcard, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(addressbook_id, href) DO UPDATE SET
           etag = excluded.etag, uid = excluded.uid, full_name = excluded.full_name,
           given_name = excluded.given_name, family_name = excluded.family_name,
           org = excluded.org, emails = excluded.emails, phones = excluded.phones,
           search_text = excluded.search_text, raw_vcard = excluded.raw_vcard,
           updated_at = excluded.updated_at
         RETURNING id",
        params![
            addressbook_id,
            href,
            etag,
            uid,
            card.full_name,
            card.given_name,
            card.family_name,
            card.org,
            emails_json,
            phones_json,
            search_text,
            stripped,
            now_ms,
        ],
        |r| r.get(0),
    )?;
    // Refresh the normalized email index — same transaction.
    tx.execute("DELETE FROM dav_contact_emails WHERE contact_id = ?1", [id])?;
    for email in &card.emails {
        tx.execute(
            "INSERT OR IGNORE INTO dav_contact_emails (contact_id, email, pref) VALUES (?1, ?2, ?3)",
            params![id, email.value, email.pref as i64],
        )?;
    }
    tx.commit()?;
    Ok(id)
}

pub fn delete_contact(db: &Connection, id: i64) -> Result<(), ContactsError> {
    db.execute("DELETE FROM dav_contacts WHERE id = ?1", [id])?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactsAccountRow {
    pub account_id: i64,
    pub enabled: bool,
    pub home_url: Option<String>,
    pub error: Option<String>,
    pub last_sync: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBookRow {
    pub id: i64,
    pub account_id: i64,
    pub url: String,
    pub display_name: String,
    pub enabled: bool,
    pub last_sync: Option<i64>,
    pub contact_count: i64,
}

pub fn get_contacts_account(
    db: &Connection,
    account_id: i64,
) -> Result<Option<ContactsAccountRow>, ContactsError> {
    use rusqlite::OptionalExtension;
    Ok(db
        .query_row(
            "SELECT account_id, enabled, home_url, error, last_sync
             FROM contacts_accounts WHERE account_id = ?1",
            [account_id],
            |r| {
                Ok(ContactsAccountRow {
                    account_id: r.get(0)?,
                    enabled: r.get::<_, i64>(1)? != 0,
                    home_url: r.get(2)?,
                    error: r.get(3)?,
                    last_sync: r.get(4)?,
                })
            },
        )
        .optional()?)
}

pub fn set_contacts_sync(
    db: &Connection,
    account_id: i64,
    enabled: bool,
) -> Result<(), ContactsError> {
    db.execute(
        "INSERT INTO contacts_accounts (account_id, enabled)
         VALUES (?1, ?2)
         ON CONFLICT(account_id) DO UPDATE SET enabled = excluded.enabled, error = NULL",
        params![account_id, enabled as i64],
    )?;
    Ok(())
}

pub fn list_addressbooks(
    db: &Connection,
    account_id: i64,
) -> Result<Vec<AddressBookRow>, ContactsError> {
    let mut stmt = db.prepare(
        "SELECT b.id, b.account_id, b.url, b.display_name, b.enabled, b.last_sync,
                (SELECT COUNT(*) FROM dav_contacts c WHERE c.addressbook_id = b.id) AS cnt
         FROM addressbooks b
         WHERE b.account_id = ?1
         ORDER BY b.display_name, b.id",
    )?;
    let rows = stmt
        .query_map([account_id], |r| {
            Ok(AddressBookRow {
                id: r.get(0)?,
                account_id: r.get(1)?,
                url: r.get(2)?,
                display_name: r.get(3)?,
                enabled: r.get::<_, i64>(4)? != 0,
                last_sync: r.get(5)?,
                contact_count: r.get(6)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn set_addressbook_enabled(
    db: &Connection,
    addressbook_id: i64,
    enabled: bool,
) -> Result<(), ContactsError> {
    db.execute(
        "UPDATE addressbooks SET enabled = ?1 WHERE id = ?2",
        params![enabled as i64, addressbook_id],
    )?;
    Ok(())
}

pub fn count_contacts(db: &Connection, addressbook_id: i64) -> Result<i64, ContactsError> {
    Ok(db.query_row(
        "SELECT COUNT(*) FROM dav_contacts WHERE addressbook_id = ?1",
        [addressbook_id],
        |r| r.get(0),
    )?)
}

/// Escape SQL LIKE wildcards in a user-supplied prefix.
pub fn escape_like(prefix: &str) -> String {
    prefix
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Autocomplete: contacts whose name or email starts with `prefix`.
/// SQL `LIKE` wildcards in the prefix are escaped. Only contacts from
/// address books that are themselves enabled (`addressbooks.enabled = 1`,
/// migration 030) and whose account is enabled contribute suggestions.
pub fn suggest_contacts(
    db: &Connection,
    account_id: i64,
    prefix: &str,
    limit: usize,
) -> Result<Vec<String>, ContactsError> {
    let escaped = escape_like(&prefix.to_ascii_lowercase());
    let pattern = format!("{escaped}%");
    let mut stmt = db.prepare(
        "SELECT DISTINCT e.email FROM dav_contact_emails e
         JOIN dav_contacts c ON c.id = e.contact_id
         JOIN addressbooks b ON b.id = c.addressbook_id
         JOIN contacts_accounts ca ON ca.account_id = b.account_id
         WHERE b.account_id = ?1 AND ca.enabled = 1 AND b.enabled = 1
           AND (c.search_text LIKE ?2 ESCAPE '\\' OR e.email LIKE ?2 ESCAPE '\\')
         ORDER BY e.pref DESC, e.email
         LIMIT ?3",
    )?;
    let rows: Vec<String> = stmt
        .query_map(params![account_id, pattern, limit as i64], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vcard_4() {
        let text = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:turn-1\r\nFN:Bob Mensch\r\nN:Mensch;Bob;;;\r\nEMAIL;TYPE=work:bob@example.com\r\nEMAIL;PREF=1:bob@private.example.com\r\nTEL;TYPE=cell:+12025550143\r\nEND:VCARD\r\n";
        let card = parse_vcard(text).expect("parse");
        assert_eq!(card.full_name, "Bob Mensch");
        assert_eq!(card.family_name.as_deref(), Some("Mensch"));
        assert_eq!(card.given_name.as_deref(), Some("Bob"));
        assert_eq!(card.emails.len(), 2);
        assert!(card.emails[1].pref);
        assert_eq!(card.phones.len(), 1);
    }

    #[test]
    fn drops_photo_logo_sound_key() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Bob\r\nPHOTO;ENCODING=BASE64;TYPE=JPEG:/9j/4AAQ\r\nLOGO;ENCODING=BASE64;TYPE=JPEG:AAAA\r\nSOUND;TYPE=BASIC:AAAA\r\nKEY;ENCODING=BASE64:AAAA\r\nEMAIL:bob@example.com\r\nEND:VCARD\r\n";
        let stripped = strip_binary_properties(text);
        assert!(!stripped.contains("PHOTO"));
        assert!(!stripped.contains("LOGO"));
        assert!(!stripped.contains("SOUND"));
        assert!(!stripped.contains("KEY"));
        assert!(stripped.contains("EMAIL"));
        assert!(stripped.contains("FN:Bob"));
        // Parsing also ignores them
        let card = parse_vcard(text).expect("parse");
        assert_eq!(card.full_name, "Bob");
    }

    #[test]
    fn quoted_printable_decoding() {
        let text = "BEGIN:VCARD\r\nVERSION:2.1\r\nFN;ENCODING=QUOTED-PRINTABLE;CHARSET=UTF-8:Andr=C3=A9\r\nEMAIL;QUOTED-PRINTABLE:andre@example.com\r\nEND:VCARD\r\n";
        let card = parse_vcard(text).expect("parse");
        assert_eq!(card.full_name, "André");
    }

    #[test]
    fn folded_lines() {
        let text = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Very Long Name That Should Be Folded Across\r\n  Multiple Lines\r\nEMAIL:bob@example.com\r\nEND:VCARD\r\n";
        let card = parse_vcard(text).expect("parse");
        assert!(card.full_name.contains("Multiple Lines"));
    }

    #[test]
    fn normalize_email_cases() {
        assert_eq!(
            normalize_email("mailto:Bob@Example.COM"),
            Some("bob@example.com".into())
        );
        assert_eq!(
            normalize_email("Bob <bob@example.com>"),
            Some("bob@example.com".into())
        );
        assert_eq!(normalize_email("not-an-email"), None);
        assert_eq!(normalize_email("a@b"), None);
    }

    #[test]
    fn oversized_card_rejected() {
        let big = format!(
            "BEGIN:VCARD\r\nFN:{}\r\nEND:VCARD\r\n",
            "x".repeat(MAX_CARD_BYTES)
        );
        assert!(parse_vcard(&big).is_none());
    }

    #[test]
    fn like_escaping() {
        assert_eq!(escape_like("100%"), "100\\%");
        assert_eq!(escape_like("a_b"), "a\\_b");
        assert_eq!(escape_like("a\\b"), "a\\\\b");
    }
}
