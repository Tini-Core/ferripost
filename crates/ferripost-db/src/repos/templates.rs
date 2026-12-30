//! Text templates, and the name of the person one is addressed to.

use ferripost_core::{PersonName, person_name};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Result;

#[derive(Clone, Default, Eq, PartialEq)]
pub struct MailTemplate {
    pub id: i64,
    pub name: String,
    pub subject: String,
    pub body_text: String,
    pub body_html: String,
}

impl MailTemplate {
    /// Nothing the user would miss.
    pub fn is_blank(&self) -> bool {
        [&self.name, &self.subject, &self.body_text]
            .iter()
            .all(|text| text.trim().is_empty())
    }

    /// The name, or the first words of the text for one without a name.
    pub fn title(&self) -> &str {
        [&self.name, &self.subject]
            .into_iter()
            .map(|text| text.trim())
            .chain(self.body_text.lines().map(str::trim))
            .find(|text| !text.is_empty())
            .unwrap_or_default()
    }
}

/// Templates are the user's texts and must never appear in diagnostics.
impl std::fmt::Debug for MailTemplate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MailTemplate({})", self.id)
    }
}

fn template(row: &Row<'_>) -> rusqlite::Result<MailTemplate> {
    Ok(MailTemplate {
        id: row.get(0)?,
        name: row.get(1)?,
        subject: row.get(2)?,
        body_text: row.get(3)?,
        body_html: row.get(4)?,
    })
}

/// All templates by name.
pub fn list_templates(db: &Connection) -> Result<Vec<MailTemplate>> {
    let mut list = db
        .prepare_cached("SELECT id, name, subject, body_text, body_html FROM mail_templates")?
        .query_map([], template)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    list.sort_by_cached_key(|template| (template.title().to_lowercase(), template.id));
    Ok(list)
}

/// The templates used last, the newest first.
pub fn recent_templates(db: &Connection, limit: usize) -> Result<Vec<i64>> {
    let mut found = db.prepare_cached(
        "SELECT id FROM mail_templates WHERE used_at IS NOT NULL
         ORDER BY used_at DESC, id DESC LIMIT ?1",
    )?;
    let ids = found.query_map([limit as i64], |row| row.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// Stores a template: a new one for id 0, else the changed one. One that was
/// deleted meanwhile is stored again. Returns the id.
pub fn save_template(db: &Connection, template: &MailTemplate, now: i64) -> Result<i64> {
    let id = (template.id != 0).then_some(template.id);
    Ok(db.query_row(
        "INSERT INTO mail_templates(id, name, subject, body_text, body_html, created_at, updated_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, subject = excluded.subject,
           body_text = excluded.body_text, body_html = excluded.body_html,
           updated_at = excluded.updated_at
         RETURNING id",
        params![id, template.name, template.subject, template.body_text, template.body_html, now],
        |row| row.get(0),
    )?)
}

pub fn delete_template(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM mail_templates WHERE id = ?1", [id])?;
    Ok(())
}

pub fn mark_template_used(db: &Connection, id: i64, now: i64) -> Result<()> {
    db.execute(
        "UPDATE mail_templates SET used_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

/// How the person with this address is called: first by the address books,
/// where the user keeps it, else by the name in the mails.
pub fn name_of_person(db: &Connection, address: &str) -> Result<Option<PersonName>> {
    let address = address.trim().to_lowercase();
    let part = |text: Option<String>| text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    let kept = db
        .prepare_cached(
            "SELECT c.given_name, c.family_name, c.full_name FROM dav_contact_emails e
             JOIN dav_contacts c ON c.id = e.contact_id
             WHERE e.email = ?1
             ORDER BY c.given_name IS NULL OR c.given_name = '', c.updated_at DESC LIMIT 1",
        )?
        .query_row([&address], |row| {
            Ok((part(row.get(0)?), part(row.get(1)?), part(row.get(2)?)))
        })
        .optional()?;
    if let Some((first, last, full)) = kept {
        if first.is_some() || last.is_some() {
            let both: Vec<&str> = [&first, &last]
                .into_iter()
                .flatten()
                .map(|t| &**t)
                .collect();
            let full = Some(both.join(" "));
            return Ok(Some(PersonName { first, last, full }));
        }
        if let Some(name) = full.and_then(|full| person_name(&full, &address)) {
            return Ok(Some(name));
        }
    }
    let mut names = db.prepare_cached(
        "SELECT * FROM (SELECT display_name FROM contact_stats
                        WHERE addr = ?1 AND display_name <> ''
                        ORDER BY last_interaction DESC LIMIT 3)
         UNION ALL
         SELECT * FROM (SELECT from_name FROM messages
                        WHERE lower(from_addr) = ?1 AND from_name <> ''
                        ORDER BY id DESC LIMIT 3)",
    )?;
    let names = names.query_map([&address], |row| row.get::<_, String>(0))?;
    for name in names {
        if let Some(name) = person_name(&name?, &address) {
            return Ok(Some(name));
        }
    }
    Ok(None)
}
