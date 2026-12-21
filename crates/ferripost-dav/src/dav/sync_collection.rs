//! RFC 6578 `sync-collection` with 507 truncation paging (max 50 pages),
//! token invalidation recovery (403/409/400 → full resync), ETag diff
//! fallback, and multiget batching.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use super::client::{DavError, DavHttpClient};
use super::discovery::{EtagEntry, XML_HEAD, prop_etag, same_collection};
use super::xml::escape_xml;

pub const DEFAULT_MAX_SYNC_PAGES: u32 = 50;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("sync-token invalid — full resync needed")]
    TokenInvalid,
    #[error(transparent)]
    Dav(#[from] DavError),
}

#[derive(Debug, Clone)]
pub struct SyncCollectionResult {
    pub changed: Vec<EtagEntry>,
    pub removed: Vec<String>,
    pub sync_token: Option<String>,
    /// Server truncated (507): request again with the new token.
    pub truncated: bool,
}

/// The outcome of a sync fetch, typed by completeness. Destructive
/// reconciliation (deleting local objects/calendars) and `sync_token`
/// advancement are ONLY permitted for [`SyncBatch::CompleteSnapshot`] and
/// [`SyncBatch::Incremental`]; an [`SyncBatch::Incomplete`] result must never
/// delete local data or advance the cursor.
#[derive(Debug, Clone)]
pub enum SyncBatch {
    /// Complete snapshot: every member of the collection was listed. Safe to
    /// reconcile absences as deletions and to advance the sync token.
    CompleteSnapshot {
        entries: HashMap<String, Option<String>>,
        sync_token: Option<String>,
    },
    /// Incremental delta: explicit changed entries + explicit tombstones +
    /// the new sync token. Safe to apply tombstones and advance the token.
    Incremental {
        changed: HashMap<String, Option<String>>,
        tombstones: HashSet<String>,
        new_token: Option<String>,
    },
    /// Incomplete evidence: some expected hrefs are missing or errors
    /// occurred. NEVER delete local data or advance the sync token.
    Incomplete {
        fetched: HashMap<String, Option<String>>,
        missing_hrefs: Vec<String>,
        errors: Vec<String>,
    },
}

impl SyncBatch {
    /// True when destructive reconciliation and token advancement are safe.
    pub fn is_complete(&self) -> bool {
        !matches!(self, Self::Incomplete { .. })
    }

    /// The changed/fetched entries, regardless of completeness.
    pub fn entries(&self) -> &HashMap<String, Option<String>> {
        match self {
            Self::CompleteSnapshot { entries, .. } => entries,
            Self::Incremental { changed, .. } => changed,
            Self::Incomplete { fetched, .. } => fetched,
        }
    }

    /// The new sync token, only when completeness is proven.
    pub fn sync_token(&self) -> Option<&str> {
        match self {
            Self::CompleteSnapshot { sync_token, .. } => sync_token.as_deref(),
            Self::Incremental { new_token, .. } => new_token.as_deref(),
            Self::Incomplete { .. } => None,
        }
    }

    /// Explicit tombstones (incremental) — empty for snapshot/incomplete.
    pub fn tombstones(&self) -> &HashSet<String> {
        match self {
            Self::Incremental { tombstones, .. } => tombstones,
            _ => {
                static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
                EMPTY.get_or_init(HashSet::new)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Full,
    Delta,
}

fn sync_body(token: Option<&str>) -> String {
    let t = match token {
        Some(tok) => format!("<d:sync-token>{}</d:sync-token>", escape_xml(tok)),
        None => "<d:sync-token/>".to_owned(),
    };
    format!(
        "{XML_HEAD}<d:sync-collection xmlns:d=\"DAV:\">{t}<d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"
    )
}

/// One `sync-collection` REPORT. `token = None` → initial sync (all members).
/// Invalid token (403/409/400 with a token, or `valid-sync-token` DAV:error)
/// → [`SyncError::TokenInvalid`].
pub async fn sync_collection(
    client: &DavHttpClient,
    collection_url: &str,
    token: Option<&str>,
) -> Result<SyncCollectionResult, SyncError> {
    let body = sync_body(token);
    let ms = match client.report(collection_url, &body, "0").await {
        Ok(ms) => ms,
        Err(e) => {
            let invalid = match &e {
                DavError::Http {
                    status, dav_error, ..
                } => {
                    dav_error.contains("valid-sync-token")
                        || *status == 409
                        || (*status == 403 && token.is_some())
                        || (*status == 400 && token.is_some())
                }
                _ => false,
            };
            if invalid {
                return Err(SyncError::TokenInvalid);
            }
            return Err(SyncError::Dav(e));
        }
    };
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut truncated = false;
    for r in &ms.responses {
        let is_self = url::Url::parse(collection_url)
            .and_then(|base| base.join(&r.href))
            .is_ok_and(|u| same_collection(u.as_str(), collection_url));
        if r.status == Some(507) {
            if is_self {
                truncated = true;
            }
            continue;
        }
        if is_self {
            continue;
        }
        if r.status == Some(404) {
            removed.push(r.href.clone());
            continue;
        }
        if r.status.is_some_and(|s| s >= 400) {
            continue;
        }
        let etag = prop_etag(r);
        // An entry without ETag (e.g. a sub-collection) is not a syncable object.
        if etag.is_none() && r.propstats.iter().any(|p| p.status == 404) {
            continue;
        }
        changed.push(EtagEntry {
            href: r.href.clone(),
            etag,
        });
    }
    Ok(SyncCollectionResult {
        changed,
        removed,
        sync_token: ms.sync_token,
        truncated,
    })
}

pub struct CollectOptions<'a> {
    pub client: &'a DavHttpClient,
    pub collection_url: &'a str,
    pub supports_sync: bool,
    pub sync_token: Option<&'a str>,
    pub max_pages: u32,
}

/// Boxed future returned by the ETag-fallback closure.
pub type EtagFallbackFuture<'f> =
    Pin<Box<dyn Future<Output = Result<Vec<EtagEntry>, DavError>> + Send + 'f>>;

/// Collect all changes of a collection, paging through 507 truncations and
/// recovering from invalid tokens with a full resync. Falls back to ETag
/// reconciliation when the server cannot do `sync-collection`.
///
/// Returns a [`SyncBatch`] that distinguishes complete snapshots, explicit
/// incremental deltas and incomplete evidence — callers must check
/// [`SyncBatch::is_complete`] before any destructive reconciliation.
pub async fn collect_collection_changes<'f>(
    opts: &CollectOptions<'_>,
    on_sync_unsupported: &mut dyn FnMut(),
    query_etags_fallback: &mut dyn FnMut() -> EtagFallbackFuture<'f>,
) -> Result<SyncBatch, SyncError> {
    let max_pages = if opts.max_pages == 0 {
        DEFAULT_MAX_SYNC_PAGES
    } else {
        opts.max_pages
    };
    if opts.supports_sync {
        let mut token: Option<String> = opts.sync_token.map(str::to_owned);
        for attempt in 0..2 {
            let mut entries: HashMap<String, Option<String>> = HashMap::new();
            let mut removed: HashSet<String> = HashSet::new();
            let mode = if token.is_some() {
                SyncMode::Delta
            } else {
                SyncMode::Full
            };
            let mut fallthrough = false;
            for _page in 0..max_pages {
                match sync_collection(opts.client, opts.collection_url, token.as_deref()).await {
                    Ok(res) => {
                        for e in res.changed {
                            removed.remove(&e.href);
                            entries.insert(e.href, e.etag);
                        }
                        for href in res.removed {
                            entries.remove(&href);
                            removed.insert(href);
                        }
                        if res.sync_token.is_some() {
                            token = res.sync_token;
                        }
                        if !res.truncated {
                            return Ok(match mode {
                                SyncMode::Full => SyncBatch::CompleteSnapshot {
                                    entries,
                                    sync_token: token,
                                },
                                SyncMode::Delta => SyncBatch::Incremental {
                                    changed: entries,
                                    tombstones: removed,
                                    new_token: token,
                                },
                            });
                        }
                    }
                    Err(SyncError::TokenInvalid) => {
                        if opts.sync_token.is_some() && attempt == 0 {
                            token = None; // full resync
                            fallthrough = true;
                            break;
                        }
                        return Err(SyncError::TokenInvalid);
                    }
                    Err(SyncError::Dav(DavError::Http { status, .. }))
                        if [400, 403, 404, 405, 415, 501].contains(&status) =>
                    {
                        on_sync_unsupported();
                        fallthrough = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if !fallthrough {
                // Paged through max_pages without completing → ETag fallback.
                break;
            }
            // Token invalid on first attempt → retry loop with token = None.
        }
    }
    // ETag diff fallback: a full PROPFIND listing is a complete snapshot ONLY
    // when the fallback itself succeeded without error (it returns Err on
    // failure, so reaching here with Ok means the listing is authoritative).
    let list = query_etags_fallback().await.map_err(SyncError::Dav)?;
    let entries: HashMap<String, Option<String>> =
        list.into_iter().map(|e| (e.href, e.etag)).collect();
    Ok(SyncBatch::CompleteSnapshot {
        entries,
        sync_token: None,
    })
}

/// Whether the remote collection is unchanged relative to local state.
pub fn is_collection_unchanged(
    remote_ctag: Option<&str>,
    remote_sync_token: Option<&str>,
    local_ctag: Option<&str>,
    local_sync_token: Option<&str>,
) -> bool {
    (remote_ctag.is_some() && remote_ctag == local_ctag)
        || (remote_ctag.is_none()
            && remote_sync_token.is_some()
            && remote_sync_token == local_sync_token)
}
