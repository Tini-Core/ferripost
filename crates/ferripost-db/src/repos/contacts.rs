//! Contact stats repository.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// Normalize an address for storage: extract from `<>`, lowercase, validate.
pub fn normalize_contact_addr(raw: &str) -> Option<String> {
    // Checked bounds: a `>` before the `<` (reversed brackets) must never
    // panic on a reversed slice — fall back to the raw input instead.
    let inner = match (raw.find('<'), raw.find('>')) {
        (Some(start), Some(end)) if end > start => &raw[start + 1..end],
        _ => raw,
    };
    let addr = inner.trim().to_lowercase();
    let valid = {
        let mut parts = addr.split('@');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(local), Some(domain), None) => {
                !local.is_empty()
                    && !local.contains(char::is_whitespace)
                    && domain.contains('.')
                    && !domain.contains(char::is_whitespace)
            }
            _ => false,
        }
    };
    if valid { Some(addr) } else { None }
}

/// A contact suggestion for autocomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSuggestion {
    pub addr: String,
    pub name: Option<String>,
}

/// Escape SQL `LIKE` wildcards (`%`, `_`) and the escape char itself so a
/// user-typed query is matched literally.
fn escape_like(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for c in query.chars() {
        match c {
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// People for the recipient field, found by name or address: first those the
/// user has mailed with, then the address books. The user's own addresses never
/// appear.
pub fn suggest_contacts(
    db: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<ContactSuggestion>> {
    let escaped = escape_like(&query.trim().to_lowercase());
    let suggestion = |row: &rusqlite::Row<'_>| {
        Ok(ContactSuggestion {
            addr: row.get(0)?,
            name: row.get(1)?,
        })
    };
    let mut found = db
        .prepare(
            "SELECT cs.addr,
                    coalesce(max(cs.display_name),
                             (SELECT c.full_name FROM dav_contact_emails e
                              JOIN dav_contacts c ON c.id = e.contact_id
                              WHERE e.email = cs.addr AND c.full_name NOT IN ('', e.email)
                              ORDER BY c.updated_at DESC LIMIT 1))
             FROM contact_stats cs
             JOIN accounts own_account ON own_account.id = cs.account_id
             WHERE cs.addr NOT IN (SELECT email FROM own_addresses WHERE account_id = own_account.id)
               AND (cs.addr LIKE ?1 ESCAPE '\\'
                    OR lower(coalesce(cs.display_name, '')) LIKE ?1 ESCAPE '\\')
             GROUP BY cs.addr
             ORDER BY (sum(cs.sent_count) > 0) DESC,
                      sum(cs.sent_count * 3 + cs.received_count) DESC,
                      max(coalesce(cs.last_interaction, 0)) DESC
             LIMIT ?2",
        )?
        .query_map(params![format!("%{escaped}%"), limit as i64], suggestion)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if escaped.is_empty() || found.len() >= limit {
        return Ok(found);
    }
    let known: Vec<&str> = found.iter().map(|contact| contact.addr.as_str()).collect();
    let from_books = db
        .prepare(
            "SELECT e.email, nullif(nullif(c.full_name, ''), e.email)
             FROM dav_contact_emails e
             JOIN dav_contacts c ON c.id = e.contact_id
             JOIN addressbooks b ON b.id = c.addressbook_id
             WHERE b.enabled = 1
               AND (e.email LIKE ?1 ESCAPE '\\' OR c.search_text LIKE ?1 ESCAPE '\\')
               AND e.email NOT IN (SELECT value FROM json_each(?3))
               AND e.email NOT IN (SELECT email FROM own_addresses)
             GROUP BY e.email
             ORDER BY (e.email LIKE ?2 ESCAPE '\\' OR c.search_text LIKE ?2 ESCAPE '\\'
                       OR c.search_text LIKE '% ' || ?2 ESCAPE '\\') DESC,
                      max(e.pref) DESC, c.full_name COLLATE NOCASE, e.email
             LIMIT ?4",
        )?
        .query_map(
            params![
                format!("%{escaped}%"),
                format!("{escaped}%"),
                serde_json::json!(known).to_string(),
                (limit - found.len()) as i64
            ],
            suggestion,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    found.extend(from_books);
    Ok(found)
}

/// Most recently used sender account for a contact already written to.
pub fn preferred_account_for_contact(db: &Connection, addr: &str) -> Result<Option<i64>> {
    let Some(normalized) = normalize_contact_addr(addr) else {
        return Ok(None);
    };
    let row = db
        .query_row(
            "SELECT cs.account_id FROM contact_stats cs
             JOIN accounts a ON a.id = cs.account_id
             WHERE cs.addr = ?1 AND cs.sent_count > 0
             ORDER BY coalesce(cs.last_interaction, 0) DESC, cs.sent_count DESC, cs.account_id ASC
             LIMIT 1",
            params![normalized],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row)
}
