//! OpenPGP key discovery: local store → WKD (advanced, then direct) → VKS.
//!
//! The HTTPS transport disables redirects and caps response reads. The lookup
//! client checks the response again and skips transport calls in local-only mode.

use std::{
    collections::HashMap,
    io::Read as _,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use ferripost_core::{AppError, KeyLookup};
use pgp::composed::{Deserializable, SignedPublicKey};
use sha1::Digest as _;

use super::keystore::{self, PeerKeySource, PgpKeyStore};

pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
pub const MISS_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_MISS_CACHE: usize = 1024;
const ZBASE32: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// The two WKD URLs for an address, in mandatory lookup order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WkdUrls {
    pub advanced: String,
    pub direct: String,
}

/// A fetched response. `final_url` must match the requested HTTPS URL.
#[derive(Clone, Debug)]
pub struct LookupResponse {
    pub final_url: String,
    pub body: Vec<u8>,
}

/// Injectable HTTP boundary. Implementations must not follow redirects and
/// must cap the response body at 256 KiB.
pub trait KeyLookupFetch: Send + Sync {
    fn fetch(&self, url: &str) -> Result<LookupResponse, AppError>;
}

/// HTTPS transport for synchronous key discovery on a blocking worker.
pub struct HttpsKeyLookupFetch {
    client: reqwest::blocking::Client,
}

impl HttpsKeyLookupFetch {
    pub fn new() -> Result<Self, AppError> {
        ferripost_core::ensure_hybrid_tls_provider()?;
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|_| AppError::Unavailable)?;
        Ok(Self { client })
    }
}

impl KeyLookupFetch for HttpsKeyLookupFetch {
    fn fetch(&self, url: &str) -> Result<LookupResponse, AppError> {
        if !https_url(url) {
            return Err(AppError::PolicyDenied);
        }
        let response = self
            .client
            .get(url)
            .send()
            .map_err(|_| AppError::Unavailable)?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
        {
            return Err(AppError::Unavailable);
        }
        let final_url = response.url().to_string();
        let mut body = Vec::new();
        response
            .take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| AppError::Unavailable)?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(AppError::PolicyDenied);
        }
        Ok(LookupResponse { final_url, body })
    }
}

/// z-base-32 (RFC 6189), used for the SHA-1 hash of the WKD local part.
pub fn zbase32(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().saturating_mul(8).div_ceil(5));
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in data {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            let index = ((buffer >> (bits - 5)) & 31) as usize;
            out.push(char::from(ZBASE32[index]));
            bits -= 5;
        }
        if bits == 0 {
            buffer = 0;
        } else {
            buffer &= (1u32 << bits) - 1;
        }
    }
    if bits > 0 {
        let index = ((buffer << (5 - bits)) & 31) as usize;
        out.push(char::from(ZBASE32[index]));
    }
    out
}

/// Builds advanced and direct WKD URLs. Invalid domains and addresses without
/// a dot in the domain are rejected rather than turned into surprising URLs.
pub fn wkd_urls(address: &str) -> Option<WkdUrls> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    let local = local.to_ascii_lowercase();
    let domain = domain.to_ascii_lowercase();
    if local.is_empty() || !valid_domain(&domain) {
        return None;
    }
    let hash = zbase32(&sha1::Sha1::digest(local.as_bytes()));
    let encoded_local: String = url::form_urlencoded::byte_serialize(local.as_bytes()).collect();
    Some(WkdUrls {
        advanced: format!(
            "https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/hu/{hash}?l={encoded_local}"
        ),
        direct: format!("https://{domain}/.well-known/openpgpkey/hu/{hash}?l={encoded_local}"),
    })
}

/// Builds the keys.openpgp.org-compatible VKS email lookup URL.
pub fn keyserver_url(address: &str, keyserver_host: &str) -> Option<String> {
    let address = address.trim().to_ascii_lowercase();
    if address.rsplit_once('@').is_none() || keyserver_host.trim().is_empty() {
        return None;
    }
    let encoded: String = url::form_urlencoded::byte_serialize(address.as_bytes()).collect();
    let url = format!(
        "https://{}/vks/v1/by-email/{encoded}",
        keyserver_host.trim()
    );
    https_url(&url).then_some(url)
}

fn valid_domain(domain: &str) -> bool {
    domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn https_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// Addresses without a public key, and when that was found out.
pub type MissCache = Arc<Mutex<HashMap<String, SystemTime>>>;

/// A stateful lookup client. The cache of misses belongs to this value unless
/// [`KeyLookupClient::with_misses`] shares one.
pub struct KeyLookupClient<'a> {
    store: &'a dyn PgpKeyStore,
    fetch: &'a dyn KeyLookupFetch,
    mode: KeyLookup,
    local_only: bool,
    keyserver_host: String,
    misses: MissCache,
}

impl<'a> KeyLookupClient<'a> {
    pub fn new(
        store: &'a dyn PgpKeyStore,
        fetch: &'a dyn KeyLookupFetch,
        mode: KeyLookup,
        local_only: bool,
        keyserver_host: impl Into<String>,
    ) -> Self {
        Self {
            store,
            fetch,
            mode,
            local_only,
            keyserver_host: keyserver_host.into(),
            misses: MissCache::default(),
        }
    }

    /// Remembers misses in a cache that outlives this client.
    pub fn with_misses(mut self, misses: MissCache) -> Self {
        self.misses = misses;
        self
    }

    /// Finds a usable key, returning the local key without any network I/O.
    pub fn find_recipient_key(&self, address: &str, now: SystemTime) -> Option<SignedPublicKey> {
        let lower = address.trim().to_ascii_lowercase();
        match keystore::encryption_key_for(self.store, &lower, now) {
            Ok(None) => {}
            // Without the stored keys nobody knows whether one is missing.
            stored => return stored.ok().flatten(),
        }
        if self.local_only || self.mode == KeyLookup::Off || self.recent_miss(&lower, now) {
            return None;
        }

        let mut found = false;
        if let Some(urls) = wkd_urls(&lower) {
            for (url, source) in [
                (urls.advanced, PeerKeySource::Wkd),
                (urls.direct, PeerKeySource::Wkd),
            ] {
                for key in self.fetch_keys(&url) {
                    if self.store_key(&lower, &key, source, now) {
                        found = true;
                        break;
                    }
                }
                if found {
                    break;
                }
            }
        }
        if !found
            && self.mode == KeyLookup::WkdAndKeyserver
            && let Some(url) = keyserver_url(&lower, &self.keyserver_host)
        {
            for key in self.fetch_keys(&url) {
                if self.store_key(&lower, &key, PeerKeySource::Keyserver, now) {
                    found = true;
                    break;
                }
            }
        }
        if found {
            keystore::encryption_key_for(self.store, &lower, now)
                .ok()
                .flatten()
        } else {
            self.record_miss(lower, now);
            None
        }
    }

    fn store_key(
        &self,
        address: &str,
        key: &SignedPublicKey,
        source: PeerKeySource,
        now: SystemTime,
    ) -> bool {
        super::encryption_key::select(key, now).is_some()
            && keystore::upsert_peer_key(self.store, address, key, source, false, now)
                .is_ok_and(|stored| stored.is_some())
    }

    fn fetch_keys(&self, url: &str) -> Vec<SignedPublicKey> {
        if !https_url(url) {
            return Vec::new();
        }
        let Ok(response) = self.fetch.fetch(url) else {
            return Vec::new();
        };
        if response.final_url != url
            || response.body.is_empty()
            || response.body.len() > MAX_RESPONSE_BYTES
        {
            return Vec::new();
        }
        parse_public_keys(&response.body)
    }

    fn recent_miss(&self, address: &str, now: SystemTime) -> bool {
        self.misses
            .lock()
            .ok()
            .and_then(|misses| misses.get(address).copied())
            .is_some_and(|at| now.duration_since(at).unwrap_or(Duration::ZERO) < MISS_TTL)
    }

    fn record_miss(&self, address: String, now: SystemTime) {
        let Ok(mut misses) = self.misses.lock() else {
            return;
        };
        if misses.len() >= MAX_MISS_CACHE && !misses.contains_key(&address) {
            misses.retain(|_, at| now.duration_since(*at).unwrap_or(Duration::ZERO) < MISS_TTL);
            if misses.len() >= MAX_MISS_CACHE
                && let Some(oldest) = misses.keys().next().cloned()
            {
                misses.remove(&oldest);
            }
        }
        misses.insert(address, now);
    }
}

/// Parses one or more public keys from armored or binary OpenPGP data. Secret
/// keys returned by a server are never accepted as peer public keys.
pub fn parse_public_keys(bytes: &[u8]) -> Vec<SignedPublicKey> {
    let Ok((keys, _)) = SignedPublicKey::from_reader_many(bytes) else {
        return Vec::new();
    };
    keys.filter_map(|item| item.ok()).collect()
}
