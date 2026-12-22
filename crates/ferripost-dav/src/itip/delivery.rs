//! Per-recipient iTIP delivery tracking (`cal_itip_delivery`).
//!
//! Tracks both Ferripost's own iMIP mail outcomes (`channel = 'mail'`) and
//! CalDAV server-side `SCHEDULE-STATUS` reports (`channel = 'server'`), plus
//! organizer reminder timestamps (`reminded_at`).

use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use crate::calendar::ics::{mailto_address, parse_calendar};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryChannel {
    Mail,
    Server,
}

impl DeliveryChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Server => "server",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "server" => Self::Server,
            _ => Self::Mail,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Queued,
    Sent,
    Delivered,
    Rejected,
    Failed,
    Unknown,
}

impl DeliveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sent => "sent",
            Self::Delivered => "delivered",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "sent" => Self::Sent,
            "delivered" => Self::Delivered,
            "rejected" => Self::Rejected,
            "failed" => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestDelivery {
    pub uid: String,
    pub recipient: String,
    pub method: String,
    pub channel: DeliveryChannel,
    pub state: DeliveryState,
    pub code: Option<String>,
    pub detail: Option<String>,
    pub outbox_id: Option<i64>,
    pub updated_at: i64,
    pub reminded_at: Option<i64>,
}

/// Lists all delivery records for an event UID, ordered by recipient.
pub fn list_delivery(db: &Connection, uid: &str) -> rusqlite::Result<Vec<GuestDelivery>> {
    let mut stmt = db.prepare(
        "SELECT uid, recipient, method, channel, state, code, detail, outbox_id, updated_at, reminded_at
         FROM cal_itip_delivery
         WHERE uid = ?1
         ORDER BY recipient",
    )?;
    let rows = stmt
        .query_map([uid], |r| {
            Ok(GuestDelivery {
                uid: r.get(0)?,
                recipient: r.get(1)?,
                method: r.get(2)?,
                channel: DeliveryChannel::parse(&r.get::<_, String>(3)?),
                state: DeliveryState::parse(&r.get::<_, String>(4)?),
                code: r.get(5)?,
                detail: r.get(6)?,
                outbox_id: r.get(7)?,
                updated_at: r.get(8)?,
                reminded_at: r.get(9)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Records that an outgoing iMIP mail was queued for each recipient.
/// A new mail to a guest replaces what is known about the previous one.
pub fn record_queued_mail(
    db: &Connection,
    uid: &str,
    recipients: &[String],
    method: &str,
    outbox_id: i64,
    now_ms: i64,
) -> rusqlite::Result<()> {
    for raw in recipients {
        let recipient = raw.trim().to_ascii_lowercase();
        if recipient.is_empty() {
            continue;
        }
        db.execute(
            "INSERT INTO cal_itip_delivery
               (uid, recipient, method, channel, state, code, detail, outbox_id, updated_at, reminded_at)
             VALUES (?1, ?2, ?3, 'mail', 'queued', NULL, NULL, ?4, ?5, NULL)
             ON CONFLICT(uid, recipient) DO UPDATE SET
               method = excluded.method,
               channel = 'mail',
               state = 'queued',
               code = NULL,
               detail = NULL,
               outbox_id = excluded.outbox_id,
               updated_at = excluded.updated_at,
               reminded_at = excluded.reminded_at",
            params![uid, recipient, method, outbox_id, now_ms],
        )?;
    }
    Ok(())
}

/// Records the SMTP outcome for all delivery rows tied to `outbox_id`.
pub fn record_mail_outcome(
    db: &Connection,
    outbox_id: i64,
    state: DeliveryState,
    code: Option<&str>,
    detail: Option<&str>,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    let detail = detail.map(|d| ferripost_core::truncate_utf8(d, 300));
    db.execute(
        "UPDATE cal_itip_delivery
         SET state = ?1, code = ?2, detail = ?3, updated_at = ?4
         WHERE outbox_id = ?5 AND channel = 'mail'",
        params![state.as_str(), code, detail, now_ms, outbox_id],
    )
}

/// Records that the mail server refused one recipient of a mail that went out
/// to the others.
pub fn record_refusal(
    db: &Connection,
    outbox_id: i64,
    recipient: &str,
    code: Option<u16>,
    response: &str,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE cal_itip_delivery
         SET state = 'rejected', code = ?1, detail = ?2, updated_at = ?3
         WHERE outbox_id = ?4 AND channel = 'mail' AND recipient = ?5",
        params![
            code.map(|code| code.to_string()),
            ferripost_core::truncate_utf8(response, 300),
            now_ms,
            outbox_id,
            recipient.trim().to_ascii_lowercase()
        ],
    )
}

/// State for a SCHEDULE-STATUS value (RFC 6638 §3.2.9, codes from RFC 5546
/// §3.6). The value may list several codes; the most severe one decides.
fn schedule_status(value: &str) -> Option<(DeliveryState, &str)> {
    let severity = |code: &str| match code {
        "1.1" => (2, DeliveryState::Sent),
        "1.0" => (1, DeliveryState::Queued),
        _ if code.starts_with("1.") || code.starts_with("2.") => (0, DeliveryState::Delivered),
        _ => (3, DeliveryState::Rejected),
    };
    let mut worst: Option<(i32, DeliveryState, &str)> = None;
    for part in value.split(',') {
        let part = part.trim_start();
        let end = part
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(part.len());
        let code = part[..end].trim_end_matches('.');
        if code.len() < 3 || code.as_bytes()[1] != b'.' {
            continue;
        }
        let (rank, state) = severity(code);
        if worst.is_none_or(|(known, ..)| rank > known) {
            worst = Some((rank, state, code));
        }
    }
    worst.map(|(_, state, code)| (state, code))
}

/// Takes over what a scheduling server reports on an event it stores: on each
/// ATTENDEE of an event we organize (the invitation), or on the ORGANIZER of
/// an event we were invited to (our reply). Called with the server's version
/// of the event after sync; a broken event reports nothing.
pub fn record_schedule_status(db: &Connection, ics: &str, now_ms: i64) -> rusqlite::Result<()> {
    if !ics.to_ascii_uppercase().contains("SCHEDULE-STATUS") {
        return Ok(());
    }
    let Ok(root) = parse_calendar(ics) else {
        return Ok(());
    };
    let mut found: BTreeMap<(String, String), (&str, DeliveryState, String)> = BTreeMap::new();
    for ev in root.children_named("VEVENT") {
        let Some(uid) = ev.prop_text("UID") else {
            continue;
        };
        let cancelled = ev
            .prop_value("STATUS")
            .is_some_and(|status| status.eq_ignore_ascii_case("CANCELLED"));
        let invited = if cancelled { "CANCEL" } else { "REQUEST" };
        for (name, method) in [("ATTENDEE", invited), ("ORGANIZER", "REPLY")] {
            for prop in ev.props_named(name) {
                let Some(recipient) = mailto_address(&prop.value) else {
                    continue;
                };
                let Some((state, code)) = prop.param("SCHEDULE-STATUS").and_then(schedule_status)
                else {
                    continue;
                };
                // Series with exceptions: one row per guest, the least
                // successful status wins.
                let key = (uid.clone(), recipient);
                let keep = found.get(&key).is_some_and(|(_, before, _)| {
                    *before != DeliveryState::Delivered && state == DeliveryState::Delivered
                });
                if !keep {
                    found.insert(key, (method, state, code.to_owned()));
                }
            }
        }
    }
    for ((uid, recipient), (method, state, code)) in found {
        db.execute(
            "INSERT INTO cal_itip_delivery
               (uid, recipient, method, channel, state, code, detail, outbox_id, updated_at, reminded_at)
             VALUES (?1, ?2, ?3, 'server', ?4, ?5, NULL, NULL, ?6, NULL)
             ON CONFLICT(uid, recipient) DO UPDATE SET
               method = excluded.method, channel = 'server', state = excluded.state,
               code = excluded.code, detail = NULL, outbox_id = NULL,
               updated_at = excluded.updated_at, reminded_at = NULL",
            params![uid, recipient, method, state.as_str(), code, now_ms],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_severe_code_decides() {
        for (value, state) in [
            ("2.0;Success", DeliveryState::Delivered),
            ("1.2", DeliveryState::Delivered),
            ("1.0", DeliveryState::Queued),
            ("1.1,2.0", DeliveryState::Sent),
            ("2.0,3.7;Invalid user", DeliveryState::Rejected),
            ("5.1", DeliveryState::Rejected),
        ] {
            assert_eq!(schedule_status(value).map(|found| found.0), Some(state));
        }
        assert_eq!(schedule_status("ok"), None);
    }
}
