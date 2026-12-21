//! Contact stats repository.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;

/// A row of `contact_stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactStatRecord {
    pub account_id: i64,
    pub addr: String,
    pub sent_count: i64,
    pub received_count: i64,
    pub last_interaction: Option<i64>,
    pub display_name: Option<String>,
}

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

/// Record a sent interaction with a contact (upsert, increments sent_count).
pub fn record_contact_interaction(
    db: &Connection,
    account_id: i64,
    addr: &str,
    sent: bool,
    at: i64,
) -> Result<()> {
    let Some(normalized) = normalize_contact_addr(addr) else {
        return Ok(());
    };
    if sent {
        db.execute(
            "INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction)
             VALUES (?1, ?2, 1, 0, ?3)
             ON CONFLICT(account_id, addr) DO UPDATE SET
               sent_count = contact_stats.sent_count + 1,
               last_interaction = max(coalesce(contact_stats.last_interaction, 0), excluded.last_interaction)",
            params![account_id, normalized, at],
        )?;
    } else {
        db.execute(
            "INSERT INTO contact_stats (account_id, addr, sent_count, received_count, last_interaction)
             VALUES (?1, ?2, 0, 1, ?3)
             ON CONFLICT(account_id, addr) DO UPDATE SET
               received_count = contact_stats.received_count + 1,
               last_interaction = max(coalesce(contact_stats.last_interaction, 0), excluded.last_interaction)",
            params![account_id, normalized, at],
        )?;
    }
    Ok(())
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

/// Suggest contacts for the recipient field. Matches address or display
/// name with SQL `LIKE` wildcards escaped. Own account addresses never
/// appear. Ranked by sent-first, then weight, then recency.
pub fn suggest_contacts(
    db: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<ContactSuggestion>> {
    let escaped = escape_like(&query.to_lowercase());
    let like = format!("%{escaped}%");
    let mut stmt = db.prepare(
        "SELECT cs.addr AS addr, max(cs.display_name) AS name,
                sum(cs.sent_count * 3 + cs.received_count) AS weight,
                max(coalesce(cs.last_interaction, 0)) AS latest
         FROM contact_stats cs
         JOIN accounts own_account ON own_account.id = cs.account_id
         WHERE cs.addr <> lower(own_account.email)
           AND (cs.addr LIKE ?1 ESCAPE '\\' OR lower(coalesce(cs.display_name, '')) LIKE ?1 ESCAPE '\\')
         GROUP BY cs.addr
         ORDER BY (sum(cs.sent_count) > 0) DESC, weight DESC, latest DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![like, limit as i64], |r| {
            Ok(ContactSuggestion {
                addr: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// True when the address is a known contact (has any interaction).
pub fn is_known_contact(db: &Connection, account_id: i64, addr: &str) -> Result<bool> {
    let Some(normalized) = normalize_contact_addr(addr) else {
        return Ok(false);
    };
    let found: Option<i64> = db
        .query_row(
            "SELECT 1 FROM contact_stats WHERE account_id = ?1 AND addr = ?2 LIMIT 1",
            params![account_id, normalized],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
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
