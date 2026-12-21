//! URL utilities: secure-URL enforcement, origin binding, href normalization
//! as validated path segments, and PSL-based same-provider host relation.
//!
//! Security upgrade over the previous client:
//! - [`ApprovedOrigin`] binds credentials to one configured (scheme, host,
//!   port); resource hrefs are stored as validated path segments and any
//!   href that would change the authority (`//evil.com/x`, `https://evil.com/x`)
//!   is rejected instead of being joined into a foreign origin.
//! - [`is_related_host`] uses the Public Suffix List (`psl` crate) instead of
//!   a hardcoded TLD array, so multi-label public suffixes (`.co.uk`,
//!   `.github.io`, `.s3.amazonaws.com`) never treat unrelated tenants as related.
//! - Loopback classification is shared with `ferripost_core::util::local_host`;
//!   path/query encoding uses the `url` crate's own percent-encoding.

use thiserror::Error;
use url::Url;

#[derive(Debug, Error)]
pub enum UrlError {
    #[error("unencrypted connection (http://) is not allowed — use https://")]
    InsecureHttp,
    #[error("unsupported protocol: {0}")]
    UnsupportedProtocol(String),
    #[error("invalid server address")]
    InvalidAddress,
    #[error("credentials do not belong in the URL")]
    CredentialsInUrl,
    #[error("the server address is missing")]
    MissingAddress,
    #[error("the href changes the origin (authority or scheme) and is rejected")]
    OriginChange,
}

/// A configured, approved origin: credentials are only ever sent here.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ApprovedOrigin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl ApprovedOrigin {
    /// Derive the origin of a URL (scheme, host, effective port).
    pub fn of(url: &Url) -> Option<Self> {
        Some(Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default()?,
        })
    }

    /// Parse an origin from a base URL string.
    pub fn parse(base: &str) -> Option<Self> {
        Self::of(&Url::parse(base).ok()?)
    }

    /// True when `url` resolves to exactly this origin.
    pub fn matches(&self, url: &Url) -> bool {
        url.scheme() == self.scheme
            && url.host_str().is_some_and(|h| h == self.host)
            && url.port_or_known_default() == Some(self.port)
    }

    /// `scheme://host:port` (port omitted when it is the scheme default).
    pub fn authority(&self) -> String {
        let default = match self.scheme.as_str() {
            "https" => 443,
            "http" => 80,
            _ => 0,
        };
        if self.port == default {
            format!("{}://{}", self.scheme, self.host)
        } else {
            format!("{}://{}:{}", self.scheme, self.host, self.port)
        }
    }
}

/// True for loopback hosts (localhost, 127.0.0.0/8, ::1) — the only places
/// plain `http://` is allowed (local Radicale/Baïkal for testing).
///
/// Delegates to the shared `ferripost_core` classification and additionally
/// accepts `*.localhost` names and a trailing dot.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.ends_with(".localhost") {
        return true;
    }
    ferripost_core::is_loopback_host(&h)
}

/// Credentials only go out over HTTPS. `http://` is allowed exclusively for
/// loopback hosts.
pub fn assert_secure_url(url: &Url) -> Result<(), UrlError> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if url.host_str().is_some_and(is_loopback_host) => Ok(()),
        "http" => Err(UrlError::InsecureHttp),
        other => Err(UrlError::UnsupportedProtocol(other.to_owned())),
    }
}

/// Parse a server address entered by the user (no scheme → `https://`).
pub fn parse_server_input(raw: &str) -> Result<Url, UrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UrlError::MissingAddress);
    }
    let has_scheme = trimmed.find("://").is_some_and(|i| {
        i > 0
            && trimmed[..i]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    let with_scheme = if has_scheme {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let mut url = Url::parse(&with_scheme).map_err(|_| UrlError::InvalidAddress)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlError::CredentialsInUrl);
    }
    assert_secure_url(&url)?;
    url.set_fragment(None);
    Ok(url)
}

/// RFC 3986 path-segment encoding set (standard `percent-encoding` crate):
/// keeps ASCII alphanumerics + `-._~!$&'()*+,;=:@` unescaped so `%40` and `@`
/// canonicalize identically without a hand-rolled codec.
const PATH_SEGMENT_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'!')
    .remove(b'$')
    .remove(b'&')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'*')
    .remove(b'+')
    .remove(b',')
    .remove(b';')
    .remove(b'=')
    .remove(b':')
    .remove(b'@');

/// Canonicalize one path segment for DB keys using the standard
/// `percent-encoding` crate: decode valid UTF-8 percent escapes, then
/// re-encode minimally so `%40` and `@` compare equal.
fn canonical_segment(segment: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| segment.to_owned());
    percent_encoding::utf8_percent_encode(&decoded, PATH_SEGMENT_ENCODE_SET).to_string()
}

/// Normalized path of an href (absolute or relative to `base`): same
/// resource → same string, even if the server sometimes sends `%40` and
/// sometimes `@`. Used as a DB key and for comparisons.
///
/// Returns `None` when the href would change the origin (a network-path
/// reference `//host/x`, an absolute URL on another host, or a scheme
/// injection) — such hrefs are rejected, never joined into a foreign origin.
pub fn normalize_href(href: &str, base: &Url) -> Option<String> {
    let base_origin = ApprovedOrigin::of(base)?;
    let url = base.join(href).ok()?;
    if !base_origin.matches(&url) {
        return None;
    }
    let path = url
        .path_segments()
        .map(|seg| seg.map(canonical_segment).collect::<Vec<_>>().join("/"))
        .unwrap_or_default();
    Some(if path.is_empty() {
        "/".to_owned()
    } else {
        format!("/{path}")
    })
}

/// Normalized path with trailing slash (for collections).
pub fn normalize_collection_href(href: &str, base: &Url) -> Option<String> {
    let p = normalize_href(href, base)?;
    Some(if p.ends_with('/') { p } else { format!("{p}/") })
}

/// Resolve an href against a base URL string → (normalized path, absolute URL).
/// Rejects hrefs that would leave the base origin.
pub fn resolve_href(href: &str, base_url: &str) -> Option<(String, String)> {
    let base = Url::parse(base_url).ok()?;
    let base_origin = ApprovedOrigin::of(&base)?;
    let abs = base.join(href).ok()?;
    if !base_origin.matches(&abs) {
        return None;
    }
    let path = normalize_href(href, &base)?;
    let normalized_abs = Url::parse(&base_origin.authority())
        .ok()?
        .join(&path)
        .ok()?;
    Some((path, normalized_abs.to_string()))
}

/// Absolute URL for a stored path on the server `origin`. The stored path is
/// joined onto the origin authority only — it can never change the origin
/// because it was validated as path segments when stored.
pub fn href_to_url(href: &str, base: &Url) -> Option<String> {
    let origin = ApprovedOrigin::of(base)?;
    let root = Url::parse(&origin.authority()).ok()?;
    // Strip any leading slashes so the stored path is treated purely as
    // segments, never as a network-path reference, and verify the joined URL
    // never leaves `origin` (e.g. scheme injections like `https://evil/x`).
    let segments = href.trim_start_matches('/');
    let joined = root.join(segments).ok()?;
    if !origin.matches(&joined) {
        return None;
    }
    Some(joined.to_string())
}

pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Does `candidate` belong to the same provider as `anchor`?
///
/// Uses the Public Suffix List: two hosts are related when they share the
/// same registrable domain (public suffix + one label). Multi-label public
/// suffixes (`.co.uk`, `.github.io`, `.s3.amazonaws.com`, …) are handled
/// correctly — sibling tenants on `github.io` are NOT related.
pub fn is_related_host(anchor: &Url, candidate: &Url) -> bool {
    if same_origin(anchor, candidate) {
        return true;
    }
    // Never follow a downgrade to a different host.
    if anchor.scheme() != candidate.scheme() && candidate.scheme() != "https" {
        return false;
    }
    let (Some(a), Some(c)) = (anchor.host_str(), candidate.host_str()) else {
        return false;
    };
    let a = a.trim_end_matches('.').to_ascii_lowercase();
    let c = c.trim_end_matches('.').to_ascii_lowercase();
    if a == c {
        return true;
    }
    let Some(a_reg) = ferripost_core::registrable_domain(&a) else {
        return false;
    };
    let Some(c_reg) = ferripost_core::registrable_domain(&c) else {
        return false;
    };
    a_reg == c_reg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("valid url")
    }

    #[test]
    fn secure_url_enforcement() {
        assert!(assert_secure_url(&url("https://dav.example.com/")).is_ok());
        assert!(assert_secure_url(&url("http://127.0.0.1:8080/")).is_ok());
        assert!(assert_secure_url(&url("http://localhost:5232/")).is_ok());
        assert!(assert_secure_url(&url("http://dav.example.com/")).is_err());
        assert!(assert_secure_url(&url("ftp://dav.example.com/")).is_err());
    }

    #[test]
    fn parse_server_input_defaults_to_https() {
        let u = parse_server_input("dav.example.com").expect("parse");
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.host_str(), Some("dav.example.com"));
        assert!(parse_server_input("https://user:pass@dav.example.com/").is_err());
        assert!(parse_server_input("").is_err());
    }

    #[test]
    fn psl_rejects_sibling_github_io_tenants() {
        let anchor = url("https://alice.github.io/dav/");
        let sibling = url("https://bob.github.io/dav/");
        assert!(!is_related_host(&anchor, &sibling));
        let sub = url("https://caldav.alice.github.io/dav/");
        assert!(is_related_host(&anchor, &sub));
    }

    #[test]
    fn psl_rejects_sibling_s3_tenants() {
        let anchor = url("https://bucket-a.s3.amazonaws.com/");
        let sibling = url("https://bucket-b.s3.amazonaws.com/");
        assert!(!is_related_host(&anchor, &sibling));
    }

    #[test]
    fn psl_rejects_sibling_herokuapp_tenants() {
        let anchor = url("https://app-a.herokuapp.com/");
        let sibling = url("https://app-b.herokuapp.com/");
        assert!(!is_related_host(&anchor, &sibling));
    }

    #[test]
    fn psl_handles_co_uk() {
        let anchor = url("https://caldav.example.co.uk/");
        let same = url("https://mail.example.co.uk/");
        let other = url("https://caldav.other.co.uk/");
        assert!(is_related_host(&anchor, &same));
        assert!(!is_related_host(&anchor, &other));
    }

    #[test]
    fn psl_handles_ne_jp() {
        let anchor = url("https://caldav.example.ne.jp/");
        let same = url("https://mail.example.ne.jp/");
        let other = url("https://caldav.other.ne.jp/");
        assert!(is_related_host(&anchor, &same));
        assert!(!is_related_host(&anchor, &other));
    }

    #[test]
    fn icloud_subdomains_are_related() {
        let anchor = url("https://caldav.icloud.com/");
        let sub = url("https://p01-caldav.icloud.com/");
        assert!(is_related_host(&anchor, &sub));
    }

    #[test]
    fn https_downgrade_to_other_host_rejected() {
        let anchor = url("https://dav.example.com/");
        let http_other = url("http://evil.example.com/");
        assert!(!is_related_host(&anchor, &http_other));
    }

    #[test]
    fn normalize_href_canonicalizes_percent_encoding() {
        let base = url("https://dav.example.com/cal/");
        let a = normalize_href("/cal/events/a%40b.ics", &base).expect("normalize");
        let b = normalize_href("/cal/events/a@b.ics", &base).expect("normalize");
        assert_eq!(a, b);
    }

    #[test]
    fn doubled_slash_authority_change_rejected() {
        let base = url("https://dav.example.com/cal/");
        // `//evil.com/x` is a network-path reference: must NOT change authority.
        assert!(normalize_href("//evil.com/x", &base).is_none());
        assert!(resolve_href("//evil.com/x", "https://dav.example.com/cal/").is_none());
    }

    #[test]
    fn absolute_foreign_url_rejected() {
        let base = url("https://dav.example.com/cal/");
        assert!(normalize_href("https://evil.com/x", &base).is_none());
        assert!(normalize_href("http://dav.example.com/x", &base).is_none());
    }

    #[test]
    fn same_origin_absolute_url_accepted() {
        let base = url("https://dav.example.com/cal/");
        let path = normalize_href("https://dav.example.com/cal/events/a.ics", &base);
        assert_eq!(path.as_deref(), Some("/cal/events/a.ics"));
    }

    #[test]
    fn href_to_url_never_changes_origin() {
        let base = url("https://dav.example.com:8443/cal/");
        let u = href_to_url("/cal/events/a.ics", &base).expect("url");
        assert!(u.starts_with("https://dav.example.com:8443/"));
        // Even a stored value with leading slashes stays on the origin.
        let u2 = href_to_url("//evil.com/x", &base).expect("url");
        assert!(u2.starts_with("https://dav.example.com:8443/"));
    }

    #[test]
    fn approved_origin_matching() {
        let origin = ApprovedOrigin::parse("https://dav.example.com:8443/cal/").expect("origin");
        assert_eq!(origin.scheme, "https");
        assert_eq!(origin.host, "dav.example.com");
        assert_eq!(origin.port, 8443);
        assert!(origin.matches(&url("https://dav.example.com:8443/other")));
        assert!(!origin.matches(&url("https://dav.example.com/other")));
        assert!(!origin.matches(&url("http://dav.example.com:8443/other")));
        assert!(!origin.matches(&url("https://evil.com:8443/other")));
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("foo.localhost"));
        assert!(is_loopback_host("localhost."));
        assert!(!is_loopback_host("dav.example.com"));
        assert!(!is_loopback_host("192.168.1.1"));
    }
}
