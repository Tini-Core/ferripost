//! Thread list query engine.
//!
//! Lists pages of threads via the lazy K-way merge in
//! [`super::thread_merge`]: eligibility filters (`unread_only` /
//! `flagged_only` / `needs_you_only`) are applied BEFORE counting toward
//! `offset`/`limit`, so read pages never hide eligible threads, and only the
//! page's keys are hydrated with set-based queries. Thread detail views and
//! mailbox counts live in [`super::thread_detail`].

use ferripost_core::now_ms;
use rusqlite::{Connection, params};

use super::sidebar::NEEDS_YOU_PRIORITY;
use super::snooze::snoozed_threads;
use super::thread_merge::ThreadKeyMerge;
use crate::Result;
use crate::repos::messages::Recipient;

/// Mailbox selector for the unified view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mailbox {
    Inbox,
    Sent,
    Spam,
    /// Inbox mail that is hidden until its time comes.
    Snoozed,
}

impl Mailbox {
    fn special_use(self) -> &'static str {
        match self {
            Self::Inbox | Self::Snoozed => "\\Inbox",
            Self::Sent => "\\Sent",
            Self::Spam => "\\Junk",
        }
    }
}

/// Query parameters for [`list_threads`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadListQuery {
    /// Restrict to one folder (folder view). Overrides `mailbox`.
    pub folder_id: Option<i64>,
    /// Restrict to one account.
    pub account_id: Option<i64>,
    /// Unified mailbox when no `folder_id` is given.
    pub mailbox: Mailbox,
    /// Only threads that Ferris rates as important ([`NEEDS_YOU_PRIORITY`]).
    pub needs_you_only: bool,
    /// Only threads with unread messages.
    pub unread_only: bool,
    /// Only threads with a flagged message.
    pub flagged_only: bool,
    pub limit: usize,
    pub offset: usize,
}

impl Default for ThreadListQuery {
    fn default() -> Self {
        Self {
            folder_id: None,
            account_id: None,
            mailbox: Mailbox::Inbox,
            needs_you_only: false,
            unread_only: false,
            flagged_only: false,
            limit: 50,
            offset: 0,
        }
    }
}

/// One row of the thread list.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadListItem {
    pub thread_key: String,
    pub account_id: i64,
    pub account_color: Option<String>,
    pub subject: Option<String>,
    pub snippet: Option<String>,
    pub from_names: Vec<String>,
    pub to_names: Vec<String>,
    pub date: i64,
    pub message_count: i64,
    pub unread: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub ai_category: Option<String>,
    pub ai_priority: Option<i64>,
    pub ai_summary: Option<String>,
    pub needs_reply: bool,
    /// When the thread returns to the inbox, or when it returned.
    pub wake_at: Option<i64>,
}

// ---------------------------------------------------------------------------
// Folder resolution
// ---------------------------------------------------------------------------

/// Resolve the target folder ids for a query.
pub(super) fn resolve_target_folder_ids(
    db: &Connection,
    query: &ThreadListQuery,
) -> Result<Vec<i64>> {
    if let Some(folder_id) = query.folder_id {
        return match query.account_id {
            Some(account_id) => {
                let mut stmt =
                    db.prepare("SELECT id FROM folders WHERE id = ?1 AND account_id = ?2")?;
                let ids = stmt
                    .query_map(params![folder_id, account_id], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(ids)
            }
            None => {
                let mut stmt = db.prepare("SELECT id FROM folders WHERE id = ?1")?;
                let ids = stmt
                    .query_map(params![folder_id], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(ids)
            }
        };
    }
    let special = query.mailbox.special_use();
    match query.account_id {
        Some(account_id) => {
            let mut stmt =
                db.prepare("SELECT id FROM folders WHERE special_use = ?1 AND account_id = ?2")?;
            let ids = stmt
                .query_map(params![special, account_id], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(ids)
        }
        None => {
            let mut stmt = db.prepare("SELECT id FROM folders WHERE special_use = ?1")?;
            let ids = stmt
                .query_map(params![special], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(ids)
        }
    }
}

// ---------------------------------------------------------------------------
// Thread aggregation + hydration
// ---------------------------------------------------------------------------

/// Aggregate row per thread within the selected folders.
#[derive(Debug)]
struct ThreadAggRow {
    thread_key: String,
    account_id: i64,
    max_date: i64,
    cnt: i64,
    unread_cnt: i64,
    flagged: i64,
    has_att: i64,
}

/// Aggregate per-thread stats within the selected folders for the given
/// thread keys, keyed by thread key.
fn aggregate_threads(
    db: &Connection,
    folder_ids: &[i64],
    keys: &[String],
) -> Result<std::collections::HashMap<String, ThreadAggRow>> {
    let mut out = std::collections::HashMap::new();
    if keys.is_empty() || folder_ids.is_empty() {
        return Ok(out);
    }
    let keys_json = serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_string());
    let folder_placeholders = folder_ids
        .iter()
        .enumerate()
        .map(|(i, _)| format!("?{}", i + 2))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT m.thread_key, m.account_id,
                max(coalesce(m.date, m.internal_date, 0)) AS max_date,
                count(*) AS cnt,
                sum(CASE WHEN m.seen = 0 THEN 1 ELSE 0 END) AS unread_cnt,
                max(m.flagged) AS flagged,
                max(m.has_attachments) AS has_att
         FROM messages m
         WHERE m.thread_key IN (SELECT value FROM json_each(?1))
           AND +m.folder_id IN ({folder_placeholders})
         GROUP BY m.thread_key"
    );
    let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(keys_json)];
    for fid in folder_ids {
        params_vec.push(Box::new(*fid));
    }
    let params_refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|v| v.as_ref()).collect();
    let rows = {
        let mut stmt = db.prepare(&sql)?;
        stmt.query_map(params_refs.as_slice(), |r| {
            Ok(ThreadAggRow {
                thread_key: r.get(0)?,
                account_id: r.get(1)?,
                max_date: r.get(2)?,
                cnt: r.get(3)?,
                unread_cnt: r.get(4)?,
                flagged: r.get(5)?,
                has_att: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for row in rows {
        out.insert(row.thread_key.clone(), row);
    }
    Ok(out)
}

/// AI annotation state per thread: (category, max_priority, summary, needs_reply).
type AiThreadState = (Option<String>, Option<i64>, Option<String>, bool);

/// AI annotation state per thread key (newest annotated message + max
/// priority). Shared by eligibility filtering and hydration so both use the
/// exact same definition.
fn ai_thread_state_map(
    db: &Connection,
    keys: &[String],
) -> Result<std::collections::HashMap<String, AiThreadState>> {
    let mut out = std::collections::HashMap::new();
    if keys.is_empty() {
        return Ok(out);
    }
    let keys_json = serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_string());
    let mut stmt = db.prepare(
        "SELECT thread_key, cat, summary, needs_reply, max_priority FROM (
           SELECT m.thread_key,
                  coalesce(a.user_override_category, a.category) AS cat,
                  a.summary, a.needs_reply,
                  max(a.priority) OVER (PARTITION BY m.thread_key) AS max_priority,
                  row_number() OVER (PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) AS rn
           FROM ai_annotations a
           JOIN messages m ON m.id = a.message_id
           WHERE m.thread_key IN (SELECT value FROM json_each(?1))
         ) WHERE rn = 1",
    )?;
    let rows = stmt
        .query_map(params![keys_json], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (k, cat, summary, needs_reply, max_priority) in rows {
        out.insert(k, (cat, max_priority, summary, needs_reply != 0));
    }
    Ok(out)
}

/// Candidate keys per eligibility-evaluation chunk (set-based queries).
const ELIGIBILITY_CHUNK: usize = 256;

/// Evaluate the query's eligibility filters for a chunk of merged thread
/// keys and append the eligible ones (in merge order) to `eligible`.
fn collect_eligible(
    db: &Connection,
    folder_ids: &[i64],
    query: &ThreadListQuery,
    chunk: &mut Vec<String>,
    eligible: &mut Vec<String>,
) -> Result<()> {
    if chunk.is_empty() {
        return Ok(());
    }
    let aggs = aggregate_threads(db, folder_ids, chunk)?;
    let ai = if query.needs_you_only {
        ai_thread_state_map(db, chunk)?
    } else {
        std::collections::HashMap::new()
    };
    for key in chunk.drain(..) {
        let Some(agg) = aggs.get(&key) else {
            continue;
        };
        if query.unread_only && agg.unread_cnt == 0 {
            continue;
        }
        if query.flagged_only && agg.flagged != 1 {
            continue;
        }
        if query.needs_you_only
            && ai
                .get(&key)
                .is_none_or(|(_, priority, _, _)| *priority < Some(NEEDS_YOU_PRIORITY))
        {
            continue;
        }
        eligible.push(key);
    }
    Ok(())
}

/// List a page of threads for the query. Lazily merges distinct thread keys
/// and applies eligibility filters BEFORE counting toward `offset`/`limit`,
/// then hydrates only the page's keys with set-based queries.
pub fn list_threads(db: &Connection, query: &ThreadListQuery) -> Result<Vec<ThreadListItem>> {
    if query.limit == 0 {
        return Ok(Vec::new());
    }
    let folder_ids = resolve_target_folder_ids(db, query)?;
    if folder_ids.is_empty() {
        return Ok(Vec::new());
    }

    if query.folder_id.is_none() && query.mailbox == Mailbox::Snoozed {
        let page: Vec<String> = snoozed_threads(db, query.account_id, now_ms())?
            .into_iter()
            .map(|(key, _)| key)
            .skip(query.offset)
            .take(query.limit)
            .collect();
        return hydrate_thread_items(db, &folder_ids, &page);
    }

    let wants = query.limit.saturating_add(query.offset);
    let filtered = query.unread_only || query.flagged_only || query.needs_you_only;
    let mut merge = ThreadKeyMerge::new(db, &folder_ids)?;

    // Phase 1: collect up to `wants` ELIGIBLE thread keys in merge order.
    let mut eligible: Vec<String> = Vec::new();
    if filtered {
        let mut chunk: Vec<String> = Vec::with_capacity(ELIGIBILITY_CHUNK);
        while eligible.len() < wants {
            match merge.next_key()? {
                Some(key) => {
                    chunk.push(key);
                    if chunk.len() >= ELIGIBILITY_CHUNK {
                        collect_eligible(db, &folder_ids, query, &mut chunk, &mut eligible)?;
                    }
                }
                None => {
                    collect_eligible(db, &folder_ids, query, &mut chunk, &mut eligible)?;
                    break;
                }
            }
        }
    } else {
        while eligible.len() < wants {
            match merge.next_key()? {
                Some(key) => eligible.push(key),
                None => break,
            }
        }
    }

    // Phase 2: page the eligible keys, then hydrate only the page.
    let page_keys: Vec<String> = eligible
        .into_iter()
        .skip(query.offset)
        .take(query.limit)
        .collect();
    if page_keys.is_empty() {
        return Ok(Vec::new());
    }
    hydrate_thread_items(db, &folder_ids, &page_keys)
}

/// Hydrate page keys (in merge order) into full `ThreadListItem`s with
/// set-based queries (aggregates, latest subject/snippet, sender names,
/// recipients, AI state).
fn hydrate_thread_items(
    db: &Connection,
    folder_ids: &[i64],
    page_keys: &[String],
) -> Result<Vec<ThreadListItem>> {
    if page_keys.is_empty() {
        return Ok(Vec::new());
    }
    let aggs = aggregate_threads(db, folder_ids, page_keys)?;
    let keys_json = serde_json::to_string(page_keys).unwrap_or_else(|_| "[]".to_string());

    // Latest subject+snippet per thread.
    let mut latest: std::collections::HashMap<String, (Option<String>, Option<String>)> =
        std::collections::HashMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT thread_key, subject, snippet FROM (
               SELECT m.thread_key, m.subject, m.snippet,
                      row_number() OVER (PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) rn
               FROM messages m
               WHERE m.thread_key IN (SELECT value FROM json_each(?1))
             ) WHERE rn = 1",
        )?;
        let rows = stmt
            .query_map(params![keys_json], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (k, subj, snip) in rows {
            latest.insert(k, (subj, snip));
        }
    }

    // Up to three distinct sender names per thread, most recent first.
    let mut from_names: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT thread_key, from_name FROM (
               SELECT thread_key, from_name,
                      row_number() OVER (PARTITION BY thread_key ORDER BY min(pos)) rk
               FROM (
                 SELECT m.thread_key, m.from_name,
                        row_number() OVER (PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) pos
                 FROM messages m
                 WHERE m.thread_key IN (SELECT value FROM json_each(?1)) AND m.from_name IS NOT NULL
               )
               GROUP BY thread_key, from_name
             ) WHERE rk <= 3 ORDER BY thread_key, rk",
        )?;
        let rows = stmt
            .query_map(params![keys_json], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (k, name) in rows {
            from_names.entry(k).or_default().push(name);
        }
    }

    // Latest to_json per thread for recipient labels.
    let mut to_labels: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT thread_key, to_json FROM (
               SELECT m.thread_key, m.to_json,
                      row_number() OVER (PARTITION BY m.thread_key ORDER BY m.date DESC, m.id DESC) rn
               FROM messages m
               WHERE m.thread_key IN (SELECT value FROM json_each(?1)) AND m.to_json IS NOT NULL
             ) WHERE rn = 1",
        )?;
        let rows = stmt
            .query_map(params![keys_json], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (k, json) in rows {
            let labels = serde_json::from_str::<Vec<Recipient>>(&json)
                .unwrap_or_default()
                .iter()
                .map(|r| r.name.clone().unwrap_or_else(|| r.address.clone()))
                .filter(|s| !s.is_empty())
                .take(3)
                .collect::<Vec<_>>();
            to_labels.insert(k, labels);
        }
    }

    // Account colors.
    let mut colors: std::collections::HashMap<i64, Option<String>> =
        std::collections::HashMap::new();
    {
        let mut stmt = db.prepare("SELECT id, color FROM accounts")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, color) in rows {
            colors.insert(id, color);
        }
    }

    let wake_times: std::collections::HashMap<String, i64> = db
        .prepare(
            "SELECT m.thread_key, max(s.wake_at)
             FROM snoozed_messages s JOIN messages m ON m.id = s.message_id
             WHERE m.thread_key IN (SELECT value FROM json_each(?1))
             GROUP BY m.thread_key",
        )?
        .query_map([&keys_json], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    // AI annotation state per thread (same definition as eligibility).
    let ai_map = ai_thread_state_map(db, page_keys)?;

    let mut result = Vec::with_capacity(page_keys.len());
    for key in page_keys {
        let Some(agg) = aggs.get(key) else {
            continue;
        };
        let ai = ai_map.get(key);
        let (subject, snippet) = latest.get(key).cloned().unwrap_or((None, None));
        let (ai_category, ai_priority, ai_summary, needs_reply) =
            ai.cloned().unwrap_or((None, None, None, false));
        result.push(ThreadListItem {
            thread_key: key.clone(),
            account_id: agg.account_id,
            account_color: colors.get(&agg.account_id).cloned().flatten(),
            subject,
            snippet,
            from_names: from_names.get(key).cloned().unwrap_or_default(),
            to_names: to_labels.get(key).cloned().unwrap_or_default(),
            date: agg.max_date,
            message_count: agg.cnt,
            unread: agg.unread_cnt > 0,
            flagged: agg.flagged == 1,
            has_attachments: agg.has_att == 1,
            ai_category,
            ai_priority,
            ai_summary,
            needs_reply,
            wake_at: wake_times.get(key).copied(),
        });
    }

    Ok(result)
}
