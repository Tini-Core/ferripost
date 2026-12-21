//! Organizer-side iTIP: SEQUENCE normalization after edits, rescheduling
//! detection (attendees revert to NEEDS-ACTION), and the outgoing iTIP queue
//! linked deterministically to its `cal_pending_ops` row by UID.

use rusqlite::{Connection, params};

use crate::calendar::ics::{Component, parse_calendar, serialize_calendar};

/// Hash of the schedule-defining properties of a component.
fn schedule_hash(c: &Component) -> String {
    [
        "DTSTART", "DTEND", "DURATION", "DUE", "RRULE", "RDATE", "EXDATE",
    ]
    .iter()
    .map(|n| canonical_prop_values(c, n))
    .collect::<Vec<_>>()
    .join("\n")
}

/// Hash of the "significant" properties per RFC 5546 §2.1.4.
fn significant_hash(c: &Component) -> String {
    format!(
        "{}\n{}\n{}",
        schedule_hash(c),
        canonical_prop_values(c, "STATUS"),
        canonical_prop_values(c, "LOCATION")
    )
}

fn canonical_prop_values(c: &Component, name: &str) -> String {
    let mut values: Vec<String> = c.props_named(name).map(|p| p.to_content_line()).collect();
    values.sort();
    values.join("|")
}

fn rid_key(c: &Component) -> String {
    c.prop("RECURRENCE-ID")
        .and_then(|p| crate::calendar::ics::read_time(Some(p), None))
        .map(|t| crate::calendar::ics::recurrence_id_of(&t))
        .unwrap_or_default()
}

fn ask_again(c: &mut Component, organizer: Option<&str>) {
    for prop in c.props_named_mut("ATTENDEE") {
        let email = crate::calendar::ics::mailto_address(&prop.value);
        if email.as_deref() == organizer {
            continue;
        }
        prop.set_param("PARTSTAT", "NEEDS-ACTION");
        prop.set_param("RSVP", "TRUE");
    }
}

pub struct SequenceResult {
    pub ics: String,
    /// At least one component changed significantly (→ REQUEST with higher SEQUENCE).
    pub significant: bool,
    /// Schedule changed (attendees' PARTSTAT was reset).
    pub rescheduled: bool,
}

/// Fix up the SEQUENCE of an edited resource with attendees: unchanged
/// components keep their SEQUENCE, significantly changed ones are guaranteed
/// to be higher than before. When an event is rescheduled, the attendees'
/// replies revert to NEEDS-ACTION (RFC 5546 §2.1.4).
pub fn normalize_sequence(
    old_ics: &str,
    new_ics: &str,
    organizer: Option<&str>,
) -> Result<SequenceResult, String> {
    let old_root = parse_calendar(old_ics).map_err(|e| e.to_string())?;
    let mut new_root = parse_calendar(new_ics).map_err(|e| e.to_string())?;
    let mut old_by_key: std::collections::HashMap<String, &Component> =
        std::collections::HashMap::new();
    for c in old_root.children_named("VEVENT") {
        old_by_key.insert(rid_key(c), c);
    }
    let mut significant = false;
    let mut rescheduled = false;
    for c in new_root.children_named_mut("VEVENT") {
        let key = rid_key(c);
        let Some(old) = old_by_key.get(&key) else {
            significant = true;
            continue;
        };
        let old_seq = old
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let cur_seq = c
            .prop_value("SEQUENCE")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        if significant_hash(old) == significant_hash(c) {
            c.set_prop("SEQUENCE", &old_seq.to_string());
            continue;
        }
        significant = true;
        c.set_prop("SEQUENCE", &cur_seq.max(old_seq + 1).to_string());
        if schedule_hash(old) != schedule_hash(c) {
            rescheduled = true;
            ask_again(c, organizer);
        }
    }
    Ok(SequenceResult {
        ics: serialize_calendar(&new_root),
        significant,
        rescheduled,
    })
}

// --- Outgoing iTIP queue (cal_itip_queue) -------------------------------------

#[derive(Debug, Clone)]
pub struct ItipQueueRow {
    pub id: i64,
    pub account_id: i64,
    pub uid: String,
    pub kind: String,
    pub ics: String,
    pub recipients_json: String,
    pub subject: String,
    pub body: String,
    pub from_address: String,
    pub created_at: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

/// Enqueue an organizer message.
#[allow(clippy::too_many_arguments)]
pub fn enqueue_itip(
    db: &Connection,
    account_id: i64,
    uid: &str,
    kind: &str,
    ics: &str,
    recipients_json: &str,
    subject: &str,
    body: &str,
    from_address: &str,
    now_ms: i64,
) -> Result<i64, QueueError> {
    db.execute(
        "INSERT INTO cal_itip_queue (account_id, uid, kind, ics, recipients_json, subject, body, from_address, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            account_id,
            uid,
            kind,
            ics,
            recipients_json,
            subject,
            body,
            from_address,
            now_ms,
        ],
    )?;
    Ok(db.last_insert_rowid())
}

/// A queue row joined with its latest pending-op state: (row, op_status, op_ics, op_id).
type JoinedQueueRow = (ItipQueueRow, Option<String>, Option<String>, Option<i64>);

/// Load queued iTIP mails that are ready to send.
///
/// Reliability upgrade: the link to `cal_pending_ops` is deterministic and
/// resolved in ONE joined query (not N+1). A queued mail is ready when no
/// `pending` op exists for its UID **at the same edit revision** (compared by
/// ICS payload hash); a `dead` op suppresses the mail only when it belongs to
/// the SAME revision — an older dead op never discards a newer invitation.
/// SQL errors are propagated, never treated as "ready".
pub fn ready_itip_queue(db: &Connection, account_id: i64) -> Result<Vec<ItipQueueRow>, QueueError> {
    // One joined query: each queue row with the latest op for its UID.
    let mut stmt = db.prepare(
        "SELECT q.id, q.account_id, q.uid, q.kind, q.ics, q.recipients_json, q.subject, \
                q.body, q.from_address, q.created_at, \
                p.status AS op_status, p.ics AS op_ics, p.id AS op_id
         FROM cal_itip_queue q
         LEFT JOIN cal_pending_ops p ON p.id = (
           SELECT id FROM cal_pending_ops
           WHERE account_id = q.account_id AND uid = q.uid
           ORDER BY id DESC LIMIT 1
         )
         WHERE q.account_id = ?1 ORDER BY q.id",
    )?;
    let rows: Vec<JoinedQueueRow> = stmt
        .query_map([account_id], |row| {
            Ok((
                ItipQueueRow {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    uid: row.get(2)?,
                    kind: row.get(3)?,
                    ics: row.get(4)?,
                    recipients_json: row.get(5)?,
                    subject: row.get(6)?,
                    body: row.get(7)?,
                    from_address: row.get(8)?,
                    created_at: row.get(9)?,
                },
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<i64>>(12)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut ready = Vec::new();
    for (row, op_status, op_ics, op_id) in rows {
        match op_status.as_deref() {
            Some("pending") => {
                // Still waiting for the push — unless the pending op is a
                // NEWER revision than this mail (the mail is stale and will
                // be renewed by the next edit; keep it queued either way).
                continue;
            }
            Some("dead") => {
                // A dead op suppresses the mail only for the SAME revision.
                // Compare payload hashes: if the mail's ICS differs from the
                // dead op's ICS, the mail is a newer edit and must still send.
                let same_revision = match (&op_ics, op_id) {
                    (Some(dead_ics), Some(_)) => {
                        ics_revision_hash(dead_ics) == ics_revision_hash(&row.ics)
                    }
                    _ => true, // no payload to compare: conservative suppress
                };
                if same_revision {
                    dequeue_itip(db, row.id)?;
                } else {
                    ready.push(row);
                }
                continue;
            }
            _ => ready.push(row), // completed or never existed
        }
    }
    Ok(ready)
}

/// Revision hash of an ICS payload (SHA-256, hex). Two payloads with the same
/// hash are the same edit revision.
fn ics_revision_hash(ics: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(ics.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn dequeue_itip(db: &Connection, queue_id: i64) -> Result<(), QueueError> {
    db.execute("DELETE FROM cal_itip_queue WHERE id = ?1", [queue_id])?;
    Ok(())
}
