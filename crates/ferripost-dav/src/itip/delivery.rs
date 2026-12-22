//! Per-recipient iTIP delivery tracking (`cal_itip_delivery`).
//!
//! Tracks both Ferripost's own iMIP mail outcomes (`channel = 'mail'`) and
//! CalDAV server-side `SCHEDULE-STATUS` reports (`channel = 'server'`), plus
//! organizer reminder timestamps (`reminded_at`).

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
/// Clears any previous `reminded_at` when `is_reminder` is false.
pub fn record_queued_mail(
    db: &Connection,
    uid: &str,
    recipients: &[String],
    method: &str,
    outbox_id: Option<i64>,
    is_reminder: bool,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let reminded_at = is_reminder.then_some(now_ms);
    for raw in recipients {
        let recipient = raw.trim().to_ascii_lowercase();
        if recipient.is_empty() {
            continue;
        }
        db.execute(
            "INSERT INTO cal_itip_delivery
               (uid, recipient, method, channel, state, code, detail, outbox_id, updated_at, reminded_at)
             VALUES (?1, ?2, ?3, 'mail', 'queued', NULL, NULL, ?4, ?5, ?6)
             ON CONFLICT(uid, recipient) DO UPDATE SET
               method = excluded.method,
               channel = 'mail',
               state = 'queued',
               code = NULL,
               detail = NULL,
               outbox_id = excluded.outbox_id,
               updated_at = excluded.updated_at,
               reminded_at = excluded.reminded_at",
            params![uid, recipient, method, outbox_id, now_ms, reminded_at],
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

/// Extracts `SCHEDULE-STATUS` parameters from a server-saved ICS and upserts
/// `channel = 'server'` rows in `cal_itip_delivery`.
pub fn record_schedule_status(
    db: &Connection,
    uid: &str,
    ics: &str,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    let Ok(root) = parse_calendar(ics) else {
        return Ok(0);
    };
    let mut updated = 0usize;
    for ev in root.children_named("VEVENT") {
        for prop in ev.props_named("ATTENDEE") {
            let Some(recipient) = mailto_address(&prop.value) else {
                continue;
            };
            let Some(raw_status) = prop.param("SCHEDULE-STATUS") else {
                continue;
            };
            let code = raw_status.split(';').next().unwrap_or("").trim();
            if code.is_empty() {
                continue;
            }
            let state = classify_schedule_status(code);
            let detail = raw_status
                .split_once(';')
                .map(|(_, d)| ferripost_core::truncate_utf8(d.trim(), 300).to_owned());
            db.execute(
                "INSERT INTO cal_itip_delivery
                   (uid, recipient, method, channel, state, code, detail, outbox_id, updated_at, reminded_at)
                 VALUES (?1, ?2, 'REQUEST', 'server', ?3, ?4, ?5, NULL, ?6, NULL)
                 ON CONFLICT(uid, recipient) DO UPDATE SET
                   channel = 'server',
                   state = excluded.state,
                   code = excluded.code,
                   detail = excluded.detail,
                   updated_at = excluded.updated_at",
                params![uid, recipient, state.as_str(), code, detail, now_ms],
            )?;
            updated += 1;
        }
    }
    Ok(updated)
}

fn classify_schedule_status(code: &str) -> DeliveryState {
    if code.starts_with("1.0") {
        DeliveryState::Queued
    } else if code.starts_with("1.1") {
        DeliveryState::Sent
    } else if code.starts_with("1.2") || code.starts_with("2.") {
        DeliveryState::Delivered
    } else if code.starts_with("3.") || code.starts_with("5.") {
        DeliveryState::Failed
    } else {
        DeliveryState::Unknown
    }
}
