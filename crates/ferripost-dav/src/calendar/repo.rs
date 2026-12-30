//! Calendar DB access: accounts, calendars, objects, occurrence cache
//! (`cal_instances`), local queue (`cal_pending_ops`), reminders fired.
//!
//! Typed SQLite operations on the schema from migrations 028/047/048.

use ferripost_core::now_ms;
use rusqlite::{Connection, OptionalExtension, params};

use super::ics::{ObjectFields, extract_object_fields, parse_calendar};
use super::recurrence::{ExpandOptions, expand_resource};

pub const WINDOW_BACK_MS: i64 = 183 * super::tz::DAY_MS; // ~6 months
pub const WINDOW_FORWARD_MS: i64 = 548 * super::tz::DAY_MS; // ~18 months
pub const MAX_CAL_OP_ATTEMPTS: i64 = 10;
pub const DEAD_OP_RETENTION_MS: i64 = 30 * super::tz::DAY_MS;

/// Who runs the calendars of an account, and so how they are reached.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CalProvider {
    #[default]
    CalDav,
    Google,
    Microsoft,
}

impl CalProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CalDav => "caldav",
            Self::Google => "google",
            Self::Microsoft => "microsoft",
        }
    }

    /// The table takes no other names.
    fn from_name(name: &str) -> Self {
        match name {
            "google" => Self::Google,
            "microsoft" => Self::Microsoft,
            _ => Self::CalDav,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CalAccountRow {
    pub id: i64,
    pub provider: CalProvider,
    pub name: String,
    pub server_url: String,
    pub principal_url: Option<String>,
    pub home_url: String,
    pub username: String,
    pub schedule_inbox_url: Option<String>,
    pub schedule_outbox_url: Option<String>,
    pub user_addresses: String,
    pub auto_schedule: bool,
    pub itip_sender: Option<String>,
    /// The mail account that sends and receives invitations for this one.
    pub mail_account_id: Option<i64>,
    pub state: String,
    pub last_error: Option<String>,
    pub last_sync: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct CalendarRow {
    pub id: i64,
    pub account_id: i64,
    pub url: String,
    pub display_name: String,
    pub color: Option<String>,
    pub components: String,
    pub read_only: bool,
    pub supports_sync: bool,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
    pub visible: bool,
    pub sort_order: i64,
}

#[derive(Debug, Clone)]
pub struct CalObjectRow {
    pub id: i64,
    pub calendar_id: i64,
    pub href: String,
    pub etag: Option<String>,
    pub uid: String,
    pub component: String,
    pub ics: String,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub dtstart_utc: Option<i64>,
    pub dtend_utc: Option<i64>,
    pub tzid: Option<String>,
    pub all_day: bool,
    pub has_rrule: bool,
    pub has_alarm: bool,
    pub status: Option<String>,
    pub organizer: Option<String>,
    pub sequence: i64,
    pub last_modified: Option<i64>,
    pub pending_op: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PendingOpRow {
    pub id: i64,
    pub account_id: i64,
    pub calendar_id: i64,
    pub object_id: Option<i64>,
    pub kind: String,
    pub href: String,
    pub uid: String,
    pub base_etag: Option<String>,
    pub ics: Option<String>,
    pub summary: Option<String>,
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Database(#[from] ferripost_db::DbError),
    #[error("calendar not found")]
    CalendarNotFound,
    #[error("account not found")]
    AccountNotFound,
    #[error("object not found")]
    ObjectNotFound,
}

impl From<RepoError> for ferripost_db::DbError {
    fn from(error: RepoError) -> Self {
        match error {
            RepoError::Sql(error) => Self::Sql(error),
            RepoError::Database(error) => error,
            RepoError::CalendarNotFound => Self::NotFound("calendar"),
            RepoError::AccountNotFound => Self::NotFound("calendar account"),
            RepoError::ObjectNotFound => Self::NotFound("event"),
        }
    }
}

fn row_to_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<CalAccountRow> {
    Ok(CalAccountRow {
        id: row.get("id")?,
        provider: CalProvider::from_name(&row.get::<_, String>("provider")?),
        name: row.get("name")?,
        server_url: row.get("server_url")?,
        principal_url: row.get("principal_url")?,
        home_url: row.get("home_url")?,
        username: row.get("username")?,
        schedule_inbox_url: row.get("schedule_inbox_url")?,
        schedule_outbox_url: row.get("schedule_outbox_url")?,
        user_addresses: row.get("user_addresses")?,
        auto_schedule: row.get::<_, i64>("auto_schedule")? != 0,
        itip_sender: row.get("itip_sender")?,
        mail_account_id: row.get("mail_account_id")?,
        state: row.get("state")?,
        last_error: row.get("last_error")?,
        last_sync: row.get("last_sync")?,
    })
}

fn row_to_calendar(row: &rusqlite::Row<'_>) -> rusqlite::Result<CalendarRow> {
    Ok(CalendarRow {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        url: row.get("url")?,
        display_name: row.get("display_name")?,
        color: row.get("color")?,
        components: row.get("components")?,
        read_only: row.get::<_, i64>("read_only")? != 0,
        supports_sync: row.get::<_, i64>("supports_sync")? != 0,
        ctag: row.get("ctag")?,
        sync_token: row.get("sync_token")?,
        visible: row.get::<_, i64>("visible")? != 0,
        sort_order: row.get("sort_order")?,
    })
}

fn row_to_object(row: &rusqlite::Row<'_>) -> rusqlite::Result<CalObjectRow> {
    Ok(CalObjectRow {
        id: row.get("id")?,
        calendar_id: row.get("calendar_id")?,
        href: row.get("href")?,
        etag: row.get("etag")?,
        uid: row.get("uid")?,
        component: row.get("component")?,
        ics: row.get("ics")?,
        summary: row.get("summary")?,
        location: row.get("location")?,
        dtstart_utc: row.get("dtstart_utc")?,
        dtend_utc: row.get("dtend_utc")?,
        tzid: row.get("tzid")?,
        all_day: row.get::<_, i64>("all_day")? != 0,
        has_rrule: row.get::<_, i64>("has_rrule")? != 0,
        has_alarm: row.get::<_, i64>("has_alarm")? != 0,
        status: row.get("status")?,
        organizer: row.get("organizer")?,
        sequence: row.get("sequence")?,
        last_modified: row.get("last_modified")?,
        pending_op: row.get("pending_op")?,
    })
}

fn row_to_pending_op(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingOpRow> {
    Ok(PendingOpRow {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        calendar_id: row.get("calendar_id")?,
        object_id: row.get("object_id")?,
        kind: row.get("kind")?,
        href: row.get("href")?,
        uid: row.get("uid")?,
        base_etag: row.get("base_etag")?,
        ics: row.get("ics")?,
        summary: row.get("summary")?,
        status: row.get("status")?,
        attempts: row.get("attempts")?,
        last_error: row.get("last_error")?,
        created_at: row.get("created_at")?,
    })
}

const ACCOUNT_COLS: &str = "id, provider, name, server_url, principal_url, home_url, username, \
    schedule_inbox_url, schedule_outbox_url, user_addresses, auto_schedule, itip_sender, mail_account_id, state, \
    last_error, last_sync";
const CALENDAR_COLS: &str = "id, account_id, url, display_name, color, components, \
    read_only, supports_sync, ctag, sync_token, visible, sort_order";
const OBJECT_COLS: &str = "id, calendar_id, href, etag, uid, component, ics, summary, \
    location, dtstart_utc, dtend_utc, tzid, all_day, has_rrule, has_alarm, status, \
    organizer, sequence, last_modified, pending_op";
const OP_COLS: &str = "id, account_id, calendar_id, object_id, kind, href, uid, \
    base_etag, ics, summary, status, attempts, last_error, created_at";

pub fn get_cal_account(db: &Connection, id: i64) -> Result<Option<CalAccountRow>, RepoError> {
    Ok(db
        .query_row(
            &format!("SELECT {ACCOUNT_COLS} FROM cal_accounts WHERE id = ?1"),
            [id],
            row_to_account,
        )
        .optional()?)
}

pub fn list_cal_accounts(db: &Connection) -> Result<Vec<CalAccountRow>, RepoError> {
    let mut stmt = db.prepare(&format!(
        "SELECT {ACCOUNT_COLS} FROM cal_accounts ORDER BY id"
    ))?;
    let rows = stmt
        .query_map([], row_to_account)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn delete_cal_account(db: &Connection, id: i64) -> Result<(), RepoError> {
    db.execute("DELETE FROM cal_accounts WHERE id = ?1", [id])?;
    Ok(())
}

pub fn set_calendar_visible(
    db: &Connection,
    calendar_id: i64,
    visible: bool,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE calendars SET visible = ?1 WHERE id = ?2",
        params![visible as i64, calendar_id],
    )?;
    Ok(())
}

pub fn set_invitation_sender(
    db: &Connection,
    account_id: i64,
    sender: Option<&str>,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE cal_accounts SET itip_sender = ?1 WHERE id = ?2",
        params![sender, account_id],
    )?;
    Ok(())
}

/// Returns `(pending_ops, dead_ops)` counts for one CalDAV account.
pub fn count_account_ops(db: &Connection, account_id: i64) -> Result<(usize, usize), RepoError> {
    let pending: i64 = db.query_row(
        "SELECT count(*) FROM cal_pending_ops WHERE account_id = ?1 AND status = 'pending'",
        [account_id],
        |r| r.get(0),
    )?;
    let dead: i64 = db.query_row(
        "SELECT count(*) FROM cal_pending_ops WHERE account_id = ?1 AND status = 'dead'",
        [account_id],
        |r| r.get(0),
    )?;
    Ok((pending.max(0) as usize, dead.max(0) as usize))
}

/// Lists calendars supporting `VTODO` along with their parent account name.
pub fn list_vtodo_calendars(db: &Connection) -> Result<Vec<(i64, String, String)>, RepoError> {
    let mut stmt = db.prepare(
        "SELECT c.id, a.name, c.display_name
         FROM calendars c
         JOIN cal_accounts a ON a.id = c.account_id
         WHERE c.components LIKE '%VTODO%' AND c.read_only = 0
         ORDER BY a.id, c.sort_order, c.id",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_calendar(db: &Connection, id: i64) -> Result<Option<CalendarRow>, RepoError> {
    Ok(db
        .query_row(
            &format!("SELECT {CALENDAR_COLS} FROM calendars WHERE id = ?1"),
            [id],
            row_to_calendar,
        )
        .optional()?)
}

pub fn list_calendars(db: &Connection, account_id: i64) -> Result<Vec<CalendarRow>, RepoError> {
    let mut stmt = db.prepare(&format!(
        "SELECT {CALENDAR_COLS} FROM calendars WHERE account_id = ?1 ORDER BY sort_order, id"
    ))?;
    let rows = stmt
        .query_map([account_id], row_to_calendar)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn get_object(db: &Connection, id: i64) -> Result<Option<CalObjectRow>, RepoError> {
    Ok(db
        .query_row(
            &format!("SELECT {OBJECT_COLS} FROM cal_objects WHERE id = ?1"),
            [id],
            row_to_object,
        )
        .optional()?)
}

pub fn get_object_by_uid(
    db: &Connection,
    calendar_id: i64,
    uid: &str,
) -> Result<Option<CalObjectRow>, RepoError> {
    Ok(db
        .query_row(
            &format!(
                "SELECT {OBJECT_COLS} FROM cal_objects WHERE calendar_id = ?1 AND uid = ?2 ORDER BY id LIMIT 1"
            ),
            params![calendar_id, uid],
            row_to_object,
        )
        .optional()?)
}

/// Derive columns from the ICS; unparseable resources are kept as INVALID.
pub fn fields_from_ics(ics: &str, href: &str) -> ObjectFields {
    parse_calendar(ics)
        .and_then(|root| extract_object_fields(&root))
        .unwrap_or(ObjectFields {
            uid: format!("invalid:{href}"),
            component: "INVALID".to_owned(),
            summary: None,
            location: None,
            dtstart_utc: None,
            dtend_utc: None,
            tzid: None,
            all_day: false,
            has_rrule: false,
            status: None,
            organizer: None,
            sequence: 0,
            last_modified: None,
        })
}

pub struct UpsertObjectInput<'a> {
    pub calendar_id: i64,
    pub href: &'a str,
    pub etag: Option<&'a str>,
    pub ics: &'a str,
    pub pending_op: Option<&'a str>,
}

/// Create or update an object (id stays stable) and materialize occurrences.
pub fn upsert_object(db: &Connection, input: &UpsertObjectInput<'_>) -> Result<i64, RepoError> {
    let f = fields_from_ics(input.ics, input.href);
    let has_alarm = input.ics.contains("BEGIN:VALARM");
    db.execute(
        "INSERT INTO cal_objects (calendar_id, href, etag, uid, component, ics, summary, location,
           dtstart_utc, dtend_utc, tzid, all_day, has_rrule, has_alarm, status, organizer, sequence, last_modified, pending_op)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
         ON CONFLICT(calendar_id, href) DO UPDATE SET
           etag = excluded.etag, uid = excluded.uid, component = excluded.component, ics = excluded.ics,
           summary = excluded.summary, location = excluded.location, dtstart_utc = excluded.dtstart_utc,
           dtend_utc = excluded.dtend_utc, tzid = excluded.tzid, all_day = excluded.all_day,
           has_rrule = excluded.has_rrule, has_alarm = excluded.has_alarm, status = excluded.status,
           organizer = excluded.organizer, sequence = excluded.sequence, last_modified = excluded.last_modified,
           pending_op = excluded.pending_op",
        params![
            input.calendar_id,
            input.href,
            input.etag,
            f.uid,
            f.component,
            input.ics,
            f.summary,
            f.location,
            f.dtstart_utc,
            f.dtend_utc,
            f.tzid,
            f.all_day as i64,
            f.has_rrule as i64,
            has_alarm as i64,
            f.status,
            f.organizer,
            f.sequence,
            f.last_modified,
            input.pending_op,
        ],
    )?;
    let id: i64 = db.query_row(
        "SELECT id FROM cal_objects WHERE calendar_id = ?1 AND href = ?2",
        params![input.calendar_id, input.href],
        |r| r.get(0),
    )?;
    materialize_instances(db, id, None)?;
    Ok(id)
}

pub fn delete_object(db: &Connection, id: i64) -> Result<(), RepoError> {
    db.execute("DELETE FROM cal_objects WHERE id = ?1", [id])?;
    Ok(())
}

/// Recompute an object's occurrences. Non-recurring ones fully, recurring
/// ones for the rolling window (-6/+18 months).
pub fn materialize_instances(
    db: &Connection,
    object_id: i64,
    window: Option<(i64, i64)>,
) -> Result<(), RepoError> {
    let Some(obj) = get_object(db, object_id)? else {
        return Ok(());
    };
    db.execute(
        "DELETE FROM cal_instances WHERE object_id = ?1",
        [object_id],
    )?;
    if obj.component != "VEVENT" {
        return Ok(());
    }
    let Ok(root) = parse_calendar(&obj.ics) else {
        return Ok(());
    };
    let (win_start, win_end, all) = if obj.has_rrule {
        let (from, to) = window.unwrap_or_else(|| {
            let now = now_ms();
            (now - WINDOW_BACK_MS, now + WINDOW_FORWARD_MS)
        });
        (from, to, false)
    } else {
        (0, 0, true)
    };
    let occurrences = expand_resource(
        &root,
        &ExpandOptions {
            window_start: win_start,
            window_end: win_end,
            all,
            ..Default::default()
        },
    );
    let all_events: Vec<_> = root.children_named("VEVENT").collect();
    for occ in &occurrences {
        let comp = all_events.get(occ.comp_index);
        let summary = comp.and_then(|c| c.prop_text("SUMMARY"));
        let location = comp.and_then(|c| c.prop_text("LOCATION"));
        let status = comp
            .and_then(|c| c.prop_text("STATUS"))
            .map(|s| s.to_ascii_uppercase());
        db.execute(
            "INSERT INTO cal_instances (object_id, calendar_id, recurrence_id, start_utc, end_utc,
               all_day, start_day, end_day, is_override, summary, location, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                object_id,
                obj.calendar_id,
                occ.recurrence_id,
                occ.start_utc,
                occ.end_utc,
                occ.all_day as i64,
                occ.start_day,
                occ.end_day,
                occ.is_override as i64,
                summary,
                location,
                status,
            ],
        )?;
    }
    Ok(())
}

/// Raise this when series are expanded differently than before.
const SERIES_VERSION: i64 = 1;
const SERIES_BUILT: &str = "calendar.seriesBuilt";

/// Computes the dates of all series again when their window has moved on by a
/// month or this version of Ferripost expands them differently. An event that
/// nobody changes would otherwise keep its old dates and run out of them.
/// Returns whether it did.
pub fn refresh_series(db: &Connection, now_ms: i64) -> Result<bool, RepoError> {
    let state = format!("{SERIES_VERSION}:{}", now_ms / (30 * super::tz::DAY_MS));
    let built: Option<String> = db
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [SERIES_BUILT],
            |row| row.get(0),
        )
        .optional()?;
    if built.as_deref() == Some(state.as_str()) {
        return Ok(false);
    }
    let series: Vec<i64> = db
        .prepare("SELECT id FROM cal_objects WHERE has_rrule = 1")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let window = (now_ms - WINDOW_BACK_MS, now_ms + WINDOW_FORWARD_MS);
    for id in &series {
        materialize_instances(db, *id, Some(window))?;
    }
    db.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SERIES_BUILT, state.as_str()],
    )?;
    Ok(!series.is_empty())
}

/// Revision hash of an ICS payload (SHA-256, hex). Two payloads with the same
/// hash are the same local edit revision — used to detect whether a newer
/// edit coalesced while a PUT was in flight.
pub fn ics_revision_hash(ics: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(ics.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Local creation: write optimistically, queue an op. The recoverable local
/// ICS payload is ALWAYS stored inside `cal_pending_ops.ics` so an exhausted
/// or conflicted op never loses the only copy of a local create.
pub fn enqueue_create(
    db: &Connection,
    calendar: &CalendarRow,
    uid: &str,
    ics: &str,
    now_ms: i64,
) -> Result<i64, RepoError> {
    let href = new_object_href(&calendar.url, uid);
    let object_id = upsert_object(
        db,
        &UpsertObjectInput {
            calendar_id: calendar.id,
            href: &href,
            etag: None,
            ics,
            pending_op: Some("create"),
        },
    )?;
    let summary = fields_from_ics(ics, &href).summary;
    db.execute(
        "INSERT INTO cal_pending_ops (account_id, calendar_id, object_id, kind, href, uid, base_etag, ics, summary, created_at)
         VALUES (?1, ?2, ?3, 'create', ?4, ?5, NULL, ?6, ?7, ?8)",
        params![
            calendar.account_id,
            calendar.id,
            object_id,
            href,
            uid,
            ics,
            summary,
            now_ms,
        ],
    )?;
    Ok(object_id)
}

pub fn new_object_href(calendar_url: &str, uid: &str) -> String {
    let slug: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._@-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    let slug = if slug.is_empty() { "event" } else { &slug };
    let base = url::Url::parse(calendar_url)
        .map(|u| {
            let p = u.path().trim_end_matches('/');
            format!("{p}/")
        })
        .unwrap_or_else(|_| "/".to_owned());
    format!("{base}{slug}.ics")
}

/// Local change: update the object; an existing op is merged
/// (create+update=create). The op's stored ICS payload is updated to the new
/// revision so the op always represents the latest local edit.
pub fn enqueue_update(
    db: &Connection,
    obj: &CalObjectRow,
    calendar: &CalendarRow,
    ics: &str,
    now_ms: i64,
) -> Result<(), RepoError> {
    let pending_kind = if obj.pending_op.as_deref() == Some("create") {
        "create"
    } else {
        "update"
    };
    upsert_object(
        db,
        &UpsertObjectInput {
            calendar_id: obj.calendar_id,
            href: &obj.href,
            etag: obj.etag.as_deref(),
            ics,
            pending_op: Some(pending_kind),
        },
    )?;
    let existing: Option<i64> = db
        .query_row(
            "SELECT id FROM cal_pending_ops WHERE object_id = ?1 AND status = 'pending'",
            [obj.id],
            |r| r.get(0),
        )
        .optional()?;
    let summary = fields_from_ics(ics, &obj.href).summary;
    if let Some(op_id) = existing {
        // Merge: the op now represents the NEWER revision (payload + summary).
        db.execute(
            "UPDATE cal_pending_ops SET summary = ?1, ics = ?2 WHERE id = ?3",
            params![summary, ics, op_id],
        )?;
        return Ok(());
    }
    db.execute(
        "INSERT INTO cal_pending_ops (account_id, calendar_id, object_id, kind, href, uid, base_etag, ics, summary, created_at)
         VALUES (?1, ?2, ?3, 'update', ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            calendar.account_id,
            calendar.id,
            obj.id,
            obj.href,
            obj.uid,
            obj.etag,
            ics,
            summary,
            now_ms,
        ],
    )?;
    Ok(())
}

/// Local deletion. Creations that were never uploaded disappear without a
/// trace (create+delete=vanish).
pub fn enqueue_delete(
    db: &Connection,
    obj: &CalObjectRow,
    calendar: &CalendarRow,
    now_ms: i64,
) -> Result<(), RepoError> {
    if obj.pending_op.as_deref() == Some("create") {
        db.execute("DELETE FROM cal_pending_ops WHERE object_id = ?1", [obj.id])?;
        delete_object(db, obj.id)?;
        return Ok(());
    }
    db.execute(
        "DELETE FROM cal_pending_ops WHERE object_id = ?1 AND status = 'pending'",
        [obj.id],
    )?;
    db.execute(
        "UPDATE cal_objects SET pending_op = 'delete' WHERE id = ?1",
        [obj.id],
    )?;
    db.execute("DELETE FROM cal_instances WHERE object_id = ?1", [obj.id])?;
    db.execute(
        "INSERT INTO cal_pending_ops (account_id, calendar_id, object_id, kind, href, uid, base_etag, ics, summary, created_at)
         VALUES (?1, ?2, ?3, 'delete', ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            calendar.account_id,
            calendar.id,
            obj.id,
            obj.href,
            obj.uid,
            obj.etag,
            obj.ics,
            obj.summary,
            now_ms,
        ],
    )?;
    Ok(())
}

pub fn list_pending_ops(
    db: &Connection,
    account_id: i64,
    now_ms: i64,
) -> Result<Vec<PendingOpRow>, RepoError> {
    db.execute(
        "DELETE FROM cal_pending_ops WHERE status = 'dead' AND created_at < ?1",
        [now_ms - DEAD_OP_RETENTION_MS],
    )?;
    let mut stmt = db.prepare(&format!(
        "SELECT {OP_COLS} FROM cal_pending_ops WHERE account_id = ?1 AND status = 'pending' ORDER BY id"
    ))?;
    let rows = stmt
        .query_map([account_id], row_to_pending_op)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn mark_op_dead(
    db: &Connection,
    op_id: i64,
    reason: &str,
    detail: &str,
    ics: Option<&str>,
) -> Result<(), RepoError> {
    let msg = format!("{reason}: {detail}");
    let msg = ferripost_core::truncate_utf8(&msg, 500);
    db.execute(
        "UPDATE cal_pending_ops SET status = 'dead', last_error = ?1, ics = COALESCE(?2, ics) WHERE id = ?3",
        params![msg, ics, op_id],
    )?;
    Ok(())
}

pub fn delete_pending_op(db: &Connection, op_id: i64) -> Result<(), RepoError> {
    db.execute("DELETE FROM cal_pending_ops WHERE id = ?1", [op_id])?;
    Ok(())
}

pub fn increment_op_attempts(
    db: &Connection,
    op_id: i64,
    attempts: i64,
    error: &str,
) -> Result<(), RepoError> {
    let msg = ferripost_core::truncate_utf8(error, 500);
    db.execute(
        "UPDATE cal_pending_ops SET attempts = ?1, last_error = ?2 WHERE id = ?3",
        params![attempts, msg, op_id],
    )?;
    Ok(())
}

/// Record a fired reminder (7-day retention handled by the scheduler).
pub fn record_reminder_fired(
    db: &Connection,
    object_id: i64,
    recurrence_id: &str,
    alarm_key: &str,
    fire_at: i64,
    fired_at: i64,
) -> Result<bool, RepoError> {
    let changed = db.execute(
        "INSERT OR IGNORE INTO cal_reminders_fired (object_id, recurrence_id, alarm_key, fire_at, fired_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![object_id, recurrence_id, alarm_key, fire_at, fired_at],
    )?;
    Ok(changed > 0)
}

pub fn purge_old_reminders(db: &Connection, now_ms: i64) -> Result<(), RepoError> {
    db.execute(
        "DELETE FROM cal_reminders_fired WHERE fire_at < ?1",
        [now_ms - 7 * super::tz::DAY_MS],
    )?;
    Ok(())
}

/// Update calendar sync state (ctag + sync_token) after a sync.
pub fn update_calendar_state(
    db: &Connection,
    calendar_id: i64,
    ctag: Option<&str>,
    sync_token: Option<&str>,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE calendars SET ctag = ?1, sync_token = ?2 WHERE id = ?3",
        params![ctag, sync_token, calendar_id],
    )?;
    Ok(())
}

pub fn set_calendar_supports_sync(
    db: &Connection,
    calendar_id: i64,
    supports: bool,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE calendars SET supports_sync = ?1 WHERE id = ?2",
        params![supports as i64, calendar_id],
    )?;
    Ok(())
}

pub fn set_account_state(
    db: &Connection,
    account_id: i64,
    state: &str,
    detail: Option<&str>,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE cal_accounts SET state = ?1, last_error = ?2 WHERE id = ?3",
        params![state, detail, account_id],
    )?;
    Ok(())
}

pub fn set_account_last_sync(
    db: &Connection,
    account_id: i64,
    now_ms: i64,
) -> Result<(), RepoError> {
    db.execute(
        "UPDATE cal_accounts SET last_sync = ?1 WHERE id = ?2",
        params![now_ms, account_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ferripost_test_harness::TestDb;

    use super::*;
    use crate::calendar::tz::DAY_MS;

    #[test]
    fn dates_of_a_series_move_on_although_nobody_changes_it() {
        let db = TestDb::open_in_memory().expect("db");
        db.conn
            .execute_batch(
                "INSERT INTO cal_accounts(id, name, server_url, home_url, username, created_at)
                 VALUES (1, 'a', 'https://dav.example.org/', 'https://dav.example.org/h/', 'a', 0);
                 INSERT INTO calendars(id, account_id, url, display_name, components)
                 VALUES (2, 1, 'https://dav.example.org/h/c/', 'c', 'VEVENT');",
            )
            .expect("calendar");
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:s\r\n\
                   DTSTART:20270104T100000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\n\
                   END:VEVENT\r\nEND:VCALENDAR\r\n";
        let input = UpsertObjectInput {
            calendar_id: 2,
            href: "/h/c/s.ics",
            etag: None,
            ics,
            pending_op: None,
        };
        upsert_object(&db.conn, &input).expect("series");
        let last = || -> i64 {
            db.conn
                .query_row("SELECT max(start_utc) FROM cal_instances", [], |row| {
                    row.get(0)
                })
                .expect("last date")
        };
        // Dates an older version computed.
        db.conn
            .execute("UPDATE cal_instances SET start_utc = 1", [])
            .expect("wrong dates");
        let now = now_ms();
        assert!(refresh_series(&db.conn, now).expect("first look"));
        assert!(last() > now + WINDOW_FORWARD_MS - 8 * DAY_MS);
        assert!(!refresh_series(&db.conn, now).expect("nothing to do"));
        let later = now + 90 * DAY_MS;
        assert!(refresh_series(&db.conn, later).expect("later"));
        assert!(last() > later + WINDOW_FORWARD_MS - 8 * DAY_MS);
    }
}
