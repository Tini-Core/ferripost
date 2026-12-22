//! WebDAV / CalDAV / CardDAV client layer.

pub mod client;
pub mod discovery;
mod service;
pub mod sync_collection;
pub mod url;
pub mod xml;

pub use client::{
    DavClientOptions, DavCredentials, DavError, DavHttpClient, DavRequestInit, DavResponseRaw,
};
pub use discovery::{
    EtagEntry, PROPFIND_ETAG, XML_HEAD, clean_etag, collection_url, extract_etag_entries,
    last_url_segment, looks_like_bare_domain, looks_like_email, multiget_resources,
    normalize_calendar_color, parse_privileges, prop_etag, same_collection,
    supports_sync_collection_report,
};
pub use service::{DavLocation, DavService, SignIn, find_service};
pub use sync_collection::{
    CollectOptions, DEFAULT_MAX_SYNC_PAGES, EtagFallbackFuture, SyncBatch, SyncCollectionResult,
    SyncError, SyncMode, collect_collection_changes, is_collection_unchanged, sync_collection,
};
pub use url::{
    ApprovedOrigin, UrlError, assert_secure_url, href_to_url, is_loopback_host, is_related_host,
    normalize_collection_href, normalize_href, parse_server_input, resolve_href, same_origin,
};
pub use xml::{
    DavPropstat, DavResponse, Multistatus, XmlError, XmlNode, escape_xml, parse_multistatus,
    parse_status_line, parse_xml,
};
