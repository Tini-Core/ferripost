//! Helpers that calendars and address books share: collection addresses, ETags
//! and fetching many resources in batches.

use url::Url;

use super::client::DavHttpClient;
use super::url::normalize_collection_href;
use super::xml::{DavResponse, XmlNode, ns};

pub const XML_HEAD: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>";

pub const PROPFIND_ETAG: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
    "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:getetag/></d:prop></d:propfind>"
);

#[derive(Debug, Clone)]
pub struct EtagEntry {
    pub href: String,
    pub etag: Option<String>,
}

/// Absolute URL with trailing slash (collections).
pub fn collection_url(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    let path = normalize_collection_href(u.path(), &u)?;
    let mut out = u.clone();
    out.set_path(&path);
    Some(out.to_string())
}

pub fn same_collection(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Normalize an ETag header value: quotes stay (for If-Match), as does `W/`.
pub fn clean_etag(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_owned())
    }
}

/// ETag from `<getetag>` (property text).
pub fn prop_etag(r: &DavResponse) -> Option<String> {
    clean_etag(r.ok_prop_text(ns::DAV, "getetag"))
}

pub fn supports_sync_collection_report(r: &DavResponse) -> bool {
    let Some(reports) = r.ok_prop(ns::DAV, "supported-report-set") else {
        return false;
    };
    reports.children.iter().any(|sr| {
        sr.children.iter().any(|rep| {
            rep.children
                .iter()
                .any(|x| x.ns == ns::DAV && x.name == "sync-collection")
        })
    })
}

pub fn looks_like_email(v: &str) -> bool {
    let t = v.trim();
    let Some((local, domain)) = t.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !local.contains(['@', '/', ' '])
        && !domain.contains(['@', '/', ' '])
        && domain.contains('.')
}

pub fn looks_like_bare_domain(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && !t.contains(['@', '/', ':'])
        && t.contains('.')
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && t.rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

/// Extract ETag entries from multistatus responses (PROPFIND/REPORT fallback).
pub fn extract_etag_entries(responses: &[DavResponse], base_url: &str) -> Vec<EtagEntry> {
    let mut out = Vec::new();
    for r in responses {
        if r.status.is_some_and(|s| s >= 400) {
            continue;
        }
        if same_collection(&r.url, base_url) {
            continue;
        }
        if let Ok(href_url) = Url::parse(base_url).and_then(|b| b.join(&r.href))
            && same_collection(href_url.as_str(), base_url)
        {
            continue;
        }
        let etag = prop_etag(r);
        if etag.is_none() {
            continue;
        }
        out.push(EtagEntry {
            href: r.href.clone(),
            etag,
        });
    }
    out
}

/// The outcome of a multiget fetch: which requested hrefs were returned with
/// valid data, which are missing, and which returned errors. Completeness is
/// proven only when `missing_hrefs` is empty and no response carried an
/// error status for a requested href.
#[derive(Debug, Clone)]
pub struct MultigetOutcome<T> {
    pub fetched: Vec<T>,
    /// Requested hrefs that came back with an error status or no data.
    pub missing_hrefs: Vec<String>,
    /// Hrefs the server returned that were NOT requested (unsolicited).
    pub unsolicited_hrefs: Vec<String>,
}

impl<T> MultigetOutcome<T> {
    /// True when every requested href was returned and none were unsolicited.
    pub fn is_complete(&self, requested: &[String]) -> bool {
        self.missing_hrefs.is_empty()
            && self.unsolicited_hrefs.is_empty()
            && self.fetched.len() == requested.len()
    }
}

/// Fetch resources in batches via multiget REPORT, splitting oversized
/// batches in half on [`DavError::ResponseTooLarge`]. Returns a
/// [`MultigetOutcome`] that tracks completeness per requested href.
pub async fn multiget_resources<T>(
    client: &DavHttpClient,
    collection_url: &str,
    hrefs: &[String],
    batch_size: usize,
    build_body: &dyn Fn(&[String]) -> String,
    parse_response: &dyn Fn(&DavResponse) -> Option<(String, T)>,
    split_on_too_large: bool,
) -> Result<MultigetOutcome<T>, super::client::DavError> {
    let mut fetched: Vec<T> = Vec::new();
    let mut returned_hrefs: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut errors: Vec<String> = Vec::new();
    let mut i = 0;
    while i < hrefs.len() {
        let end = (i + batch_size).min(hrefs.len());
        let batch = &hrefs[i..end];
        match fetch_batch(
            client,
            collection_url,
            batch,
            build_body,
            parse_response,
            split_on_too_large,
        )
        .await
        {
            Ok((mut items, mut hrefs_seen, mut batch_errors)) => {
                fetched.append(&mut items);
                returned_hrefs.extend(hrefs_seen.drain(..));
                errors.append(&mut batch_errors);
            }
            Err(e) => return Err(e),
        }
        i = end;
    }
    // Completeness: every requested href must have been returned.
    let requested: std::collections::HashSet<&str> = hrefs.iter().map(|h| h.as_str()).collect();
    let mut missing_hrefs: Vec<String> = hrefs
        .iter()
        .filter(|h| !returned_hrefs.contains(h.as_str()))
        .cloned()
        .collect();
    let unsolicited_hrefs: Vec<String> = returned_hrefs
        .iter()
        .filter(|h| !requested.contains(h.as_str()))
        .cloned()
        .collect();
    if !errors.is_empty() {
        // Errors on requested hrefs make the batch incomplete.
        missing_hrefs.extend(errors);
    }
    Ok(MultigetOutcome {
        fetched,
        missing_hrefs,
        unsolicited_hrefs,
    })
}

async fn fetch_batch<T>(
    client: &DavHttpClient,
    collection_url: &str,
    batch: &[String],
    build_body: &dyn Fn(&[String]) -> String,
    parse_response: &dyn Fn(&DavResponse) -> Option<(String, T)>,
    split_on_too_large: bool,
) -> Result<(Vec<T>, Vec<String>, Vec<String>), super::client::DavError> {
    let body = build_body(batch);
    match client.report(collection_url, &body, "1").await {
        Ok(ms) => {
            let mut items = Vec::new();
            let mut hrefs_seen = Vec::new();
            let mut errors = Vec::new();
            for r in &ms.responses {
                if r.status.is_some_and(|s| s >= 400) {
                    // An error status for a requested href = missing.
                    errors.push(r.href.clone());
                    continue;
                }
                if let Some((href, item)) = parse_response(r) {
                    hrefs_seen.push(href);
                    items.push(item);
                } else {
                    // Returned but unparseable / no data = missing.
                    errors.push(r.href.clone());
                }
            }
            Ok((items, hrefs_seen, errors))
        }
        Err(e) => {
            if split_on_too_large && matches!(e, super::client::DavError::ResponseTooLarge) {
                if batch.len() <= 1 {
                    return Ok((Vec::new(), Vec::new(), batch.to_vec()));
                }
                let mid = batch.len() / 2;
                let (left, left_hrefs, left_errs) = Box::pin(fetch_batch(
                    client,
                    collection_url,
                    &batch[..mid],
                    build_body,
                    parse_response,
                    split_on_too_large,
                ))
                .await?;
                let (right, right_hrefs, right_errs) = Box::pin(fetch_batch(
                    client,
                    collection_url,
                    &batch[mid..],
                    build_body,
                    parse_response,
                    split_on_too_large,
                ))
                .await?;
                let mut out = left;
                out.extend(right);
                let mut hrefs = left_hrefs;
                hrefs.extend(right_hrefs);
                let mut errs = left_errs;
                errs.extend(right_errs);
                Ok((out, hrefs, errs))
            } else {
                Err(e)
            }
        }
    }
}

/// Last URL path segment (decoded), or `fallback`.
pub fn last_url_segment(url: &str, fallback: &str) -> String {
    let Ok(u) = Url::parse(url) else {
        return fallback.to_owned();
    };
    let segs: Vec<&str> = u.path_segments().map(|s| s.collect()).unwrap_or_default();
    segs.last()
        .filter(|s| !s.is_empty())
        .map(|s| percent_decode_str(s).unwrap_or_else(|| (*s).to_owned()))
        .unwrap_or_else(|| fallback.to_owned())
}

fn percent_decode_str(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let v = u8::from_str_radix(hex, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Reduce `#RRGGBBAA`/`#RGB`/`red` calendar colors to `#RRGGBB`; else `None`.
pub fn normalize_calendar_color(raw: Option<&str>) -> Option<String> {
    let v = raw?.trim();
    let long = v.strip_prefix('#')?;
    if long.len() == 6 && long.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{}", long.to_ascii_lowercase()));
    }
    if long.len() == 8 && long.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{}", long[..6].to_ascii_lowercase()));
    }
    if long.len() == 3 && long.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = String::from("#");
        for c in long.chars() {
            out.push(c);
            out.push(c);
        }
        return Some(out.to_ascii_lowercase());
    }
    None
}

/// Parse the privilege set of a response → (known, writable).
pub fn parse_privileges(r: &DavResponse) -> (bool, bool) {
    let Some(set) = r.ok_prop(ns::DAV, "current-user-privilege-set") else {
        return (false, true);
    };
    let mut names = std::collections::HashSet::new();
    collect_privilege_names(set, &mut names);
    let writable = names.contains("all")
        || names.contains("write")
        || names.contains("write-content")
        || names.contains("bind");
    (true, writable)
}

fn collect_privilege_names(node: &XmlNode, out: &mut std::collections::HashSet<String>) {
    for child in &node.children {
        if child.ns == ns::DAV && child.name == "privilege" {
            for c in &child.children {
                out.insert(c.name.clone());
            }
        }
    }
}
