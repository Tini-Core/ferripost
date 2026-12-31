#![forbid(unsafe_code)]

//! Ferripost DAV: hardened WebDAV, CalDAV/Calendar/iTIP, CardDAV contacts and
//! Tasks VTODO bidirectional sync, and the calendars and contacts of Google
//! and Microsoft accounts.
//!
//! Security properties:
//! - XXE-immune XML via `roxmltree` (rejects `<!DOCTYPE`/`<!ENTITY`) with
//!   parser-level node limits + depth/node guards
//! - Manual redirect loop: HTTPS→HTTP downgrade rejected, credentials bound
//!   to one configured `ApprovedOrigin`, sensitive headers stripped on every
//!   hop, private bodies never replayed cross-origin
//! - PSL-based `is_related_host` (multi-label public suffixes like
//!   `.github.io`, `.s3.amazonaws.com` never treat unrelated tenants as related)
//! - Resource hrefs stored as validated path segments — `//host/x` authority
//!   changes and scheme injections are rejected, never joined
//! - vCard `PHOTO`/`LOGO`/`SOUND`/`KEY` dropped before storing (never decoded/fetched)
//! - iTIP auto-apply requires `sender_domain_verified == true` (aligned DMARC/DKIM)
//!   or an explicit user-confirmation token at the public mutation boundary
//! - SHA-256 `fields_hash` for VTODO reconciliation (upgrading SHA-1)
//! - Stored DAV passwords zeroized, `Debug` redacts credentials, Basic auth
//!   attached as a `set_sensitive(true)` header value
//! - Sync deletions and token advances only on proven completeness (`SyncBatch`)

pub mod calendar;
pub mod contacts;
pub mod contacts_sync;
pub mod dav;
pub mod google;
pub mod itip;
pub mod microsoft;
pub mod vtodo;
