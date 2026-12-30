//! Calendar sync engine: push pending ops, reconcile calendar list, sync
//! each calendar via sync-collection (RFC 6578) or ETag fallback.

use std::collections::{HashMap, HashSet};

use futures_util::stream::{self, StreamExt};
use rusqlite::Connection;

use crate::dav::client::{DavError, DavHttpClient};
use crate::dav::discovery::{
    EtagEntry, MultigetOutcome, XML_HEAD, extract_etag_entries, last_url_segment,
    multiget_resources, prop_etag, same_collection,
};
use crate::dav::sync_collection::{
    CollectOptions, SyncBatch, SyncError, collect_collection_changes, is_collection_unchanged,
};
use crate::dav::xml::{escape_xml, ns};
use crate::itip::record_schedule_status;

use super::ics::parse_calendar;
use super::push;
use super::repo::{self, CalAccountRow, CalendarRow, RepoError};

pub const ICS_CONTENT_TYPE: &str = "text/calendar; charset=utf-8";
pub const CALDAV_MULTIGET_BATCH: usize = 40;
/// Maximum calendars fetched concurrently per account sync run.
const MAX_CONCURRENT_CALENDAR_SYNCS: usize = 4;

const ALL_NS: &str = "xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" \
    xmlns:cs=\"http://calendarserver.org/ns/\" xmlns:a=\"http://apple.com/ns/ical/\"";

pub const PROPFIND_CALENDARS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    "<d:propfind xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" ",
    "xmlns:cs=\"http://calendarserver.org/ns/\" xmlns:a=\"http://apple.com/ns/ical/\">",
    "<d:prop><d:resourcetype/><d:displayname/><a:calendar-color/><a:calendar-order/>",
    "<c:calendar-description/><c:supported-calendar-component-set/><cs:getctag/>",
    "<d:sync-token/><d:current-user-privilege-set/><d:supported-report-set/>",
    "</d:prop></d:propfind>"
);

pub const QUERY_ETAGS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    "<c:calendar-query xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\">",
    "<d:prop><d:getetag/></d:prop>",
    "<c:filter><c:comp-filter name=\"VCALENDAR\"/></c:filter>",
    "</c:calendar-query>"
);

pub fn multiget_body(hrefs: &[String]) -> String {
    let list: String = hrefs
        .iter()
        .map(|h| format!("<d:href>{}</d:href>", escape_xml(h)))
        .collect();
    format!(
        "{XML_HEAD}<c:calendar-multiget {ALL_NS}><d:prop><d:getetag/><c:calendar-data/></d:prop>{list}</c:calendar-multiget>"
    )
}

#[derive(Debug, Clone)]
pub struct DavCalendarInfo {
    pub url: String,
    pub display_name: Option<String>,
    pub color: Option<String>,
    pub components: Vec<String>,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
    pub read_only: bool,
    pub supports_sync_collection: bool,
    pub description: Option<String>,
    pub order: Option<i64>,
}

#[derive(Debug)]
pub struct FetchedObject {
    pub href: String,
    pub etag: Option<String>,
    pub ics: String,
}

/// Completeness-tracked result of listing calendars in a home collection.
///
/// Local calendars may be deleted ONLY when [`Self::is_complete`] returns
/// `true` (every member response succeeded cleanly and at least one calendar
/// was discovered).
#[derive(Debug, Clone)]
pub struct CalendarListOutcome {
    pub(crate) home_url: String,
    pub(crate) calendars: Vec<DavCalendarInfo>,
    pub(crate) failed_or_skipped: usize,
}

impl CalendarListOutcome {
    pub fn calendars(&self) -> &[DavCalendarInfo] {
        &self.calendars
    }
    pub fn failed_or_skipped(&self) -> usize {
        self.failed_or_skipped
    }

    pub fn is_complete(&self) -> bool {
        self.failed_or_skipped == 0 && !self.calendars.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncFailure {
    #[error(transparent)]
    Dav(#[from] DavError),
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    SyncCollection(#[from] SyncError),
    #[error(transparent)]
    Db(#[from] ferripost_db::DbError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

/// What a server made of an uploaded event.
pub struct Written {
    pub etag: Option<String>,
    /// Its own version, when that is not what was sent.
    pub ics: Option<String>,
    /// Where it put a new event, when that is not where it was asked to.
    pub href: Option<String>,
}

/// What changed in a calendar.
pub struct CalendarChanges {
    pub batch: SyncBatch,
    /// The server turned out not to know `sync-collection`.
    pub sync_unsupported: bool,
}

/// Where the calendars of an account live. Events travel as iCalendar text
/// with their ETag, whatever the server speaks.
pub trait CalendarServer: Sync {
    fn calendars(
        &self,
        home_url: &str,
    ) -> impl Future<Output = Result<CalendarListOutcome, DavError>> + Send;

    /// The events that changed since `sync_token`, or all of them.
    fn changes(
        &self,
        calendar_url: &str,
        supports_sync: bool,
        sync_token: Option<&str>,
    ) -> impl Future<Output = Result<CalendarChanges, SyncError>>;

    fn objects(
        &self,
        calendar_url: &str,
        hrefs: &[String],
    ) -> impl Future<Output = Result<MultigetOutcome<FetchedObject>, DavError>>;

    fn read(
        &self,
        url: &str,
    ) -> impl Future<Output = Result<(String, Option<String>), DavError>> + Send;

    /// Stores an event. Answers 412 when it is not the version `base_etag`
    /// any more, or when a new event (`create`) already exists.
    fn write(
        &self,
        url: &str,
        ics: &str,
        base_etag: Option<&str>,
        create: bool,
    ) -> impl Future<Output = Result<Written, DavError>> + Send;

    fn remove(
        &self,
        url: &str,
        base_etag: Option<&str>,
    ) -> impl Future<Output = Result<(), DavError>> + Send;
}

impl CalendarServer for DavHttpClient {
    async fn calendars(&self, home_url: &str) -> Result<CalendarListOutcome, DavError> {
        list_calendars(self, home_url).await
    }

    async fn changes(
        &self,
        calendar_url: &str,
        supports_sync: bool,
        sync_token: Option<&str>,
    ) -> Result<CalendarChanges, SyncError> {
        let mut sync_unsupported = false;
        let mut on_unsupported = || sync_unsupported = true;
        let mut fallback =
            || -> crate::dav::EtagFallbackFuture<'_> { Box::pin(query_etags(self, calendar_url)) };
        let options = CollectOptions {
            client: self,
            collection_url: calendar_url,
            supports_sync,
            sync_token,
            max_pages: 50,
        };
        let batch =
            collect_collection_changes(&options, &mut on_unsupported, &mut fallback).await?;
        Ok(CalendarChanges {
            batch,
            sync_unsupported,
        })
    }

    async fn objects(
        &self,
        calendar_url: &str,
        hrefs: &[String],
    ) -> Result<MultigetOutcome<FetchedObject>, DavError> {
        multiget(self, calendar_url, hrefs).await
    }

    async fn read(&self, url: &str) -> Result<(String, Option<String>), DavError> {
        self.get(url).await.map(|(text, etag, _)| (text, etag))
    }

    async fn write(
        &self,
        url: &str,
        ics: &str,
        base_etag: Option<&str>,
        create: bool,
    ) -> Result<Written, DavError> {
        let (_, etag) = self
            .put(url, ics, ICS_CONTENT_TYPE, base_etag, create)
            .await?;
        let mut written = Written {
            etag,
            ics: None,
            href: None,
        };
        // Without an ETag the server changed what it stored, for example to
        // report how it delivered the invitations.
        if written.etag.is_none() {
            if let Ok((text, etag, _)) = self.get(url).await {
                written.etag = etag;
                written.ics = parse_calendar(&text).is_ok().then_some(text);
            } else {
                written.etag = fetch_etag(self, url).await;
            }
        }
        Ok(written)
    }

    async fn remove(&self, url: &str, base_etag: Option<&str>) -> Result<(), DavError> {
        self.delete(url, base_etag).await.map(|_| ())
    }
}

enum CalendarParse {
    Calendar(DavCalendarInfo),
    NonCalendar,
    UnsupportedComponents,
    Malformed,
}

/// List the calendars of a home collection with explicit completeness tracking.
///
/// Any member response returning HTTP >= 400, missing a 200 `resourcetype`,
/// failing URL parsing, or pointing at a foreign host increments
/// `failed_or_skipped` so callers never cascade local deletions from a partial
/// 207 response.
pub async fn list_calendars(
    client: &DavHttpClient,
    home_url: &str,
) -> Result<CalendarListOutcome, DavError> {
    let ms = client.propfind(home_url, PROPFIND_CALENDARS, "1").await?;
    let home = url::Url::parse(home_url).ok();
    let mut calendars = Vec::new();
    let mut failed_or_skipped = 0usize;
    for r in &ms.responses {
        if r.error.is_some() || r.status.is_some_and(|s| !(200..300).contains(&s)) {
            failed_or_skipped += 1;
            continue;
        }
        if same_collection(&r.url, home_url) {
            continue;
        }
        match parse_calendar_response(r) {
            CalendarParse::NonCalendar => continue,
            CalendarParse::Malformed | CalendarParse::UnsupportedComponents => {
                failed_or_skipped += 1;
                continue;
            }
            CalendarParse::Calendar(info) => {
                if same_collection(&info.url, home_url) {
                    continue;
                }
                // Only accept calendars on a related host; treat foreign-host
                // responses as skipped so they cannot trigger local deletions.
                if let (Some(h), Ok(c)) = (&home, url::Url::parse(&info.url))
                    && !crate::dav::url::is_related_host(h, &c)
                {
                    failed_or_skipped += 1;
                    continue;
                }
                calendars.push(info);
            }
        }
    }
    Ok(CalendarListOutcome {
        home_url: home_url.to_owned(),
        calendars,
        failed_or_skipped,
    })
}

fn parse_calendar_response(r: &crate::dav::xml::DavResponse) -> CalendarParse {
    let Some(rt) = r.ok_prop(ns::DAV, "resourcetype") else {
        return CalendarParse::Malformed;
    };
    let is_calendar = rt
        .children
        .iter()
        .any(|c| c.ns == ns::CALDAV && c.name == "calendar");
    if !is_calendar {
        return CalendarParse::NonCalendar;
    }
    let subscribed = rt.child_names().any(|n| n == "subscribed");
    let comp_set = r.ok_prop(ns::CALDAV, "supported-calendar-component-set");
    let mut components: Vec<String> = match comp_set {
        Some(cs) => cs
            .children_named(ns::CALDAV, "comp")
            .filter_map(|c| c.attr("name"))
            .map(|n| n.to_ascii_uppercase())
            .filter(|n| !n.is_empty())
            .collect(),
        None => vec!["VEVENT".to_owned(), "VTODO".to_owned()],
    };
    // Google takes no tasks here, whatever it says about a calendar.
    if url::Url::parse(&r.url).is_ok_and(|url| crate::google::is_calendar_host(&url)) {
        components.retain(|component| component != "VTODO");
    }
    if components.is_empty() || !components.iter().any(|c| c == "VEVENT" || c == "VTODO") {
        return CalendarParse::UnsupportedComponents;
    }
    let (priv_known, priv_writable) = crate::dav::discovery::parse_privileges(r);
    let order = r
        .ok_prop_text(ns::APPLE, "calendar-order")
        .and_then(|v| v.parse::<i64>().ok());
    let Some(url) = crate::dav::discovery::collection_url(&r.url) else {
        return CalendarParse::Malformed;
    };
    CalendarParse::Calendar(DavCalendarInfo {
        url,
        display_name: r.ok_prop_text(ns::DAV, "displayname").map(str::to_owned),
        color: crate::dav::discovery::normalize_calendar_color(
            r.ok_prop_text(ns::APPLE, "calendar-color"),
        ),
        components,
        ctag: r.ok_prop_text(ns::CS, "getctag").map(str::to_owned),
        sync_token: r.ok_prop_text(ns::DAV, "sync-token").map(str::to_owned),
        read_only: subscribed || (priv_known && !priv_writable),
        supports_sync_collection: crate::dav::discovery::supports_sync_collection_report(r),
        description: r
            .ok_prop_text(ns::CALDAV, "calendar-description")
            .map(str::to_owned),
        order,
    })
}

/// All objects of a calendar with ETag (calendar-query without data).
pub async fn query_etags(
    client: &DavHttpClient,
    calendar_url: &str,
) -> Result<Vec<EtagEntry>, DavError> {
    let ms = match client.report(calendar_url, QUERY_ETAGS, "1").await {
        Ok(ms) => ms,
        Err(DavError::Http { status, .. }) if [400, 403, 501].contains(&status) => {
            // Some servers reject the empty comp-filter: PROPFIND Depth 1 fallback
            client
                .propfind(calendar_url, crate::dav::discovery::PROPFIND_ETAG, "1")
                .await?
        }
        Err(e) => return Err(e),
    };
    Ok(extract_etag_entries(&ms.responses, calendar_url))
}

/// calendar-multiget in chunks of 40. Returns a [`MultigetOutcome`] that
/// tracks which requested hrefs were returned, which are missing and which
/// were unsolicited — completeness must be proven before any deletion.
pub async fn multiget(
    client: &DavHttpClient,
    calendar_url: &str,
    hrefs: &[String],
) -> Result<crate::dav::discovery::MultigetOutcome<FetchedObject>, DavError> {
    multiget_resources(
        client,
        calendar_url,
        hrefs,
        CALDAV_MULTIGET_BATCH,
        &multiget_body,
        &|r| {
            let data = r.ok_prop_text(ns::CALDAV, "calendar-data")?;
            let etag = prop_etag(r);
            Some((
                r.href.clone(),
                FetchedObject {
                    href: r.href.clone(),
                    etag,
                    ics: data.to_owned(),
                },
            ))
        },
        false,
    )
    .await
}

/// Fetch the ETag via PROPFIND (PUT returned none).
pub(crate) async fn fetch_etag(client: &DavHttpClient, object_url: &str) -> Option<String> {
    let ms = client
        .propfind(object_url, crate::dav::discovery::PROPFIND_ETAG, "0")
        .await
        .ok()?;
    ms.responses.first().and_then(prop_etag)
}

/// Absolute URL for a stored object href on the calendar's origin. Rejects
/// malformed calendar URLs or invalid/authority-changing hrefs instead of
/// falling back to the raw stored string.
pub fn object_url(cal: &CalendarRow, href: &str) -> Result<String, DavError> {
    if !href.starts_with('/') || href.starts_with("//") {
        return Err(DavError::Url(crate::dav::url::UrlError::InvalidAddress));
    }
    let base = url::Url::parse(&cal.url)
        .map_err(|_| DavError::Url(crate::dav::url::UrlError::InvalidAddress))?;
    crate::dav::url::href_to_url(href, &base)
        .ok_or(DavError::Url(crate::dav::url::UrlError::InvalidAddress))
}

struct CalendarSyncPlan {
    cal: CalendarRow,
    info: DavCalendarInfo,
    local: HashMap<String, (i64, Option<String>, Option<String>)>,
    failed_creates: HashSet<i64>,
}

struct FetchedCalendarSync {
    plan: CalendarSyncPlan,
    sync_collection_unsupported: bool,
    collected: crate::dav::sync_collection::SyncBatch,
    to_fetch: Vec<String>,
    fetched: crate::dav::discovery::MultigetOutcome<FetchedObject>,
}

fn prepare_calendar_sync(
    db: &Connection,
    cal: &CalendarRow,
    info: &DavCalendarInfo,
    force: bool,
) -> Result<Option<CalendarSyncPlan>, SyncFailure> {
    if !force
        && is_collection_unchanged(
            info.ctag.as_deref(),
            info.sync_token.as_deref(),
            cal.ctag.as_deref(),
            cal.sync_token.as_deref(),
        )
    {
        return Ok(None);
    }

    let failed_creates = super::failed_creates::list_failed_cal_creates(db, cal.id)?;
    let mut stmt =
        db.prepare("SELECT id, href, etag, pending_op FROM cal_objects WHERE calendar_id = ?1")?;
    let local: HashMap<String, (i64, Option<String>, Option<String>)> = stmt
        .query_map([cal.id], |row| {
            Ok((
                row.get::<_, String>("href")?,
                (
                    row.get::<_, i64>("id")?,
                    row.get::<_, Option<String>>("etag")?,
                    row.get::<_, Option<String>>("pending_op")?,
                ),
            ))
        })?
        .collect::<Result<HashMap<_, _>, _>>()?;

    Ok(Some(CalendarSyncPlan {
        cal: cal.clone(),
        info: info.clone(),
        local,
        failed_creates,
    }))
}

async fn fetch_calendar_sync(
    server: &impl CalendarServer,
    plan: CalendarSyncPlan,
) -> Result<FetchedCalendarSync, SyncFailure> {
    let cal_url = plan.cal.url.clone();
    let supports_sync = plan.info.supports_sync_collection || plan.cal.supports_sync;
    let CalendarChanges {
        batch: collected,
        sync_unsupported: sync_collection_unsupported,
    } = server
        .changes(&cal_url, supports_sync, plan.cal.sync_token.as_deref())
        .await?;

    // Determine what to fetch.
    let mut to_fetch: HashSet<String> = HashSet::new();
    for (href, etag) in collected.entries() {
        if let Some((_, _, pending)) = plan.local.get(href)
            && pending.is_some()
        {
            continue; // local changes not yet uploaded take precedence
        }
        let local_etag = plan.local.get(href).and_then(|(_, e, _)| e.clone());
        if local_etag.is_none() || etag.is_none() || local_etag != *etag {
            to_fetch.insert(href.clone());
        }
    }
    // Reload rolled-back local updates (etag = NULL, pending_op = NULL), but
    // NEVER re-request terminally-failed local creates that were never accepted
    // by the server — otherwise their missing href would poison `fully_complete`
    // forever.
    for (href, (id, etag, pending)) in &plan.local {
        if etag.is_none() && pending.is_none() && !plan.failed_creates.contains(id) {
            to_fetch.insert(href.clone());
        }
    }

    let to_fetch_vec: Vec<String> = to_fetch.into_iter().collect();
    let fetched = if to_fetch_vec.is_empty() {
        crate::dav::discovery::MultigetOutcome {
            fetched: Vec::new(),
            missing_hrefs: Vec::new(),
            unsolicited_hrefs: Vec::new(),
        }
    } else {
        server.objects(&plan.cal.url, &to_fetch_vec).await?
    };

    Ok(FetchedCalendarSync {
        plan,
        sync_collection_unsupported,
        collected,
        to_fetch: to_fetch_vec,
        fetched,
    })
}

/// Whether this is an event made here whose upload got through without its
/// answer. The next attempt finds it; until then it would show twice.
fn waits_for_upload(db: &Connection, calendar_id: i64, ics: &str) -> Result<bool, SyncFailure> {
    let uid = parse_calendar(ics)
        .ok()
        .and_then(|root| super::ics::extract_object_fields(&root).ok())
        .map(|fields| fields.uid);
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM cal_pending_ops
          WHERE calendar_id = ?1 AND uid = ?2 AND kind = 'create' AND status = 'pending')",
        rusqlite::params![calendar_id, uid],
        |row| row.get(0),
    )?)
}

fn apply_calendar_sync(
    db: &Connection,
    sync: FetchedCalendarSync,
    now_ms: i64,
) -> Result<bool, SyncFailure> {
    let FetchedCalendarSync {
        plan,
        sync_collection_unsupported,
        collected,
        to_fetch,
        fetched,
    } = sync;

    if sync_collection_unsupported {
        let _ = repo::set_calendar_supports_sync(db, plan.cal.id, false);
    }

    // Completeness proof: every expected multiget href must have been
    // returned, and none unsolicited. Without it, NO deletion and NO token or
    // ctag advance — only upsert what was verifiably fetched.
    let multiget_complete = fetched.is_complete(&to_fetch);
    let batch_complete = collected.is_complete();
    let fully_complete = multiget_complete && batch_complete;

    let mut changed = false;
    let tx = db.unchecked_transaction()?;
    for obj in &fetched.fetched {
        if !plan.local.contains_key(&obj.href) && waits_for_upload(&tx, plan.cal.id, &obj.ics)? {
            continue;
        }
        let listed_etag = collected.entries().get(&obj.href).cloned().flatten();
        let etag = obj.etag.clone().or(listed_etag);
        repo::upsert_object(
            &tx,
            &repo::UpsertObjectInput {
                calendar_id: plan.cal.id,
                href: &obj.href,
                etag: etag.as_deref(),
                ics: &obj.ics,
                pending_op: None,
            },
        )?;
        record_schedule_status(&tx, &obj.ics, now_ms)?;
        changed = true;
    }

    // Deletions ONLY on proven completeness. Terminally-failed local creates
    // remain preserved locally so the user's only copy is never wiped.
    let mut to_remove: Vec<i64> = Vec::new();
    if fully_complete {
        match &collected {
            crate::dav::sync_collection::SyncBatch::CompleteSnapshot { entries, .. } => {
                for (href, (id, _, pending)) in &plan.local {
                    if !entries.contains_key(href)
                        && pending.is_none()
                        && !plan.failed_creates.contains(id)
                    {
                        to_remove.push(*id);
                    }
                }
            }
            crate::dav::sync_collection::SyncBatch::Incremental { tombstones, .. } => {
                for href in tombstones {
                    if let Some((id, _, pending)) = plan.local.get(href)
                        && pending.is_none()
                        && !plan.failed_creates.contains(id)
                    {
                        to_remove.push(*id);
                    }
                }
            }
            crate::dav::sync_collection::SyncBatch::Incomplete { .. } => {}
        }
    }
    for id in to_remove {
        repo::delete_object(&tx, id)?;
        changed = true;
    }

    // Advance ctag and sync token ONLY on proven completeness so both
    // ctag-only and sync-token servers retry missing hrefs on the next sync.
    if fully_complete {
        repo::update_calendar_state(
            &tx,
            plan.cal.id,
            plan.info.ctag.as_deref(),
            collected.sync_token(),
        )?;
    }
    tx.commit()?;
    Ok(changed)
}

/// Reconcile one calendar. Returns true if local data changed.
///
/// Completeness proof: local objects are deleted and the
/// `ctag` / `sync_token` advanced ONLY when the fetch is a
/// [`SyncBatch::CompleteSnapshot`] or [`SyncBatch::Incremental`] AND every
/// expected multiget href came back. An incomplete batch never deletes local
/// data and never advances either cursor.
pub async fn sync_calendar(
    db: &Connection,
    server: &impl CalendarServer,
    cal: &CalendarRow,
    info: &DavCalendarInfo,
    force: bool,
    now_ms: i64,
) -> Result<bool, SyncFailure> {
    let Some(plan) = prepare_calendar_sync(db, cal, info, force)? else {
        return Ok(false);
    };
    let fetched = fetch_calendar_sync(server, plan).await?;
    apply_calendar_sync(db, fetched, now_ms)
}

/// Reconcile the server's calendar list into the DB.
///
/// Completeness proof: calendars are deleted ONLY when the list
/// fetch was complete. A partial or failed list
/// never cascades deletions to local work.
pub fn refresh_calendar_list(
    db: &Connection,
    account: &CalAccountRow,
    outcome: &CalendarListOutcome,
) -> Result<bool, RepoError> {
    let tx = db.unchecked_transaction()?;
    let changed = apply_calendar_list(&tx, account, outcome)?;
    tx.commit()?;
    Ok(changed)
}

/// Also used by provisioning to commit the new account and its calendars together.
pub fn apply_calendar_list(
    tx: &rusqlite::Transaction<'_>,
    account: &CalAccountRow,
    outcome: &CalendarListOutcome,
) -> Result<bool, RepoError> {
    if !same_collection(&account.home_url, &outcome.home_url) {
        return Err(RepoError::AccountNotFound);
    }
    let infos = outcome.calendars();
    let existing = repo::list_calendars(tx, account.id)?;
    let by_url: HashMap<String, &CalendarRow> =
        existing.iter().map(|c| (c.url.clone(), c)).collect();
    let mut list_changed = false;
    for (index, info) in infos.iter().enumerate() {
        let components = info.components.join(",");
        let name = info
            .display_name
            .clone()
            .unwrap_or_else(|| last_url_segment(&info.url, "Kalender"));
        match by_url.get(&info.url) {
            None => {
                tx.execute(
                    "INSERT INTO calendars (account_id, url, display_name, color, components, read_only, supports_sync, visible, sort_order)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8)",
                    rusqlite::params![
                        account.id,
                        info.url,
                        name,
                        info.color,
                        components,
                        info.read_only as i64,
                        info.supports_sync_collection as i64,
                        info.order.unwrap_or(index as i64),
                    ],
                )?;
                list_changed = true;
            }
            Some(current) => {
                if current.display_name != name
                    || current.color != info.color
                    || current.components != components
                    || current.read_only != info.read_only
                {
                    list_changed = true;
                }
                tx.execute(
                    "UPDATE calendars SET display_name = ?1, color = ?2, components = ?3, read_only = ?4, supports_sync = ?5, sort_order = ?6 WHERE id = ?7",
                    rusqlite::params![
                        name,
                        info.color,
                        components,
                        info.read_only as i64,
                        info.supports_sync_collection as i64,
                        info.order.unwrap_or(index as i64),
                        current.id,
                    ],
                )?;
            }
        }
    }
    // Remove deleted calendars ONLY on a proven-complete, non-empty list.
    if outcome.is_complete() {
        let present: HashSet<&str> = infos.iter().map(|i| i.url.as_str()).collect();
        for cal in &existing {
            if !present.contains(cal.url.as_str()) {
                // Never cascade away an unsynced or terminally failed local edit.
                let changed = tx.execute(
                    "DELETE FROM calendars WHERE id = ?1
                       AND NOT EXISTS (SELECT 1 FROM cal_objects WHERE calendar_id = ?1
                                       AND (pending_op IS NOT NULL OR etag IS NULL))
                       AND NOT EXISTS (SELECT 1 FROM cal_pending_ops WHERE calendar_id = ?1)",
                    [cal.id],
                )?;
                list_changed |= changed > 0;
            }
        }
    }
    Ok(list_changed)
}

/// Syncs an account and records in it how that went.
pub async fn sync_account(
    db: &Connection,
    server: &impl CalendarServer,
    account: &CalAccountRow,
    force: bool,
    now_ms: i64,
) -> Result<Vec<i64>, SyncFailure> {
    let result = run_sync(db, server, account, force, now_ms).await;
    let (state, detail) = match &result {
        Ok((_, None)) => ("idle", None),
        Ok((_, Some(failures))) => ("error", Some(failures.clone())),
        Err(e @ SyncFailure::Dav(DavError::Auth)) => ("needs-reauth", Some(e.to_string())),
        Err(e) => ("error", Some(e.to_string())),
    };
    repo::set_account_state(db, account.id, state, detail.as_deref())?;
    result.map(|(changed, _)| changed)
}

/// Complete sync run for an account: push ops, refresh list, sync calendars.
/// Returns the changed calendars and what failed.
///
/// Per-calendar failures are preserved explicitly: each calendar's
/// error is collected and reported, never silently discarded, and a failure
/// never advances that calendar's success marker. Auth/transport errors
/// abort the run; other per-calendar errors are recorded and the remaining
/// calendars still sync.
async fn run_sync(
    db: &Connection,
    server: &impl CalendarServer,
    account: &CalAccountRow,
    force: bool,
    now_ms: i64,
) -> Result<(Vec<i64>, Option<String>), SyncFailure> {
    push::push_pending_ops(db, server, account, now_ms).await?;
    let list_outcome = server.calendars(&account.home_url).await?;
    let list_changed = refresh_calendar_list(db, account, &list_outcome)?;
    let calendars = repo::list_calendars(db, account.id)?;

    let mut plans = Vec::new();
    for cal in &calendars {
        let Some(info) = list_outcome
            .calendars
            .iter()
            .find(|i| same_collection(&i.url, &cal.url))
        else {
            continue;
        };
        if let Some(plan) = prepare_calendar_sync(db, cal, info, force)? {
            plans.push(plan);
        }
    }

    let mut fetch_stream = stream::iter(plans)
        .map(|plan| {
            let cal_id = plan.cal.id;
            async move { (cal_id, fetch_calendar_sync(server, plan).await) }
        })
        .buffer_unordered(MAX_CONCURRENT_CALENDAR_SYNCS);

    let mut changed_ids: Vec<i64> = Vec::new();
    // Explicit per-calendar failures: (calendar_id, error message).
    let mut failures: Vec<(i64, String)> = Vec::new();
    while let Some((cal_id, fetched)) = fetch_stream.next().await {
        match fetched {
            Ok(sync_data) => match apply_calendar_sync(db, sync_data, now_ms) {
                Ok(true) => changed_ids.push(cal_id),
                Ok(false) => {}
                Err(e) if is_auth_error(&e) => return Err(e),
                Err(e) => failures.push((cal_id, e.to_string())),
            },
            Err(e) if is_auth_error(&e) => return Err(e),
            Err(e) => {
                // Preserve the individual failure; do not advance this
                // calendar's marker and do not stop the others.
                failures.push((cal_id, e.to_string()));
            }
        }
    }
    if list_changed {
        changed_ids.clear();
    }
    repo::set_account_last_sync(db, account.id, now_ms)?;
    let failures = failures
        .iter()
        .map(|(id, msg)| format!("calendar {id}: {msg}"))
        .collect::<Vec<_>>()
        .join("; ");
    Ok((changed_ids, (!failures.is_empty()).then_some(failures)))
}

fn is_auth_error(e: &SyncFailure) -> bool {
    matches!(e, SyncFailure::Dav(error) if error.stops_sync())
}
