//! Local, rule-based phishing & spam threat analyzer. Runs purely
//! on local data.
//!
//! Link checks reuse [`ferripost_core::link_check`] and homoglyph/confusable
//! detection reuses [`ferripost_core::confusables`] — the shared, hardened copies
//! (ICU NFKC folding, `unicode-script` script detection, WHATWG URL parsing).
//!
//! Hardening (Wave 1 review):
//! * Punycode/IDN labels are decoded (`idna::domain_to_unicode`) before
//!   mixed-script and brand-skeleton checks, so ASCII-normalized IDN lookalikes
//!   (`xn--...`) trigger the homoglyph checks properly.
//! * Userinfo-credential detection uses proper URL parsing
//!   ([`ferripost_core::link_check::link_risks`]), so an `@` inside a URL path
//!   (`https://example.com/@user/post`) no longer false-positives.
//! * Registrable domains come from the Public Suffix List (`psl` crate), so
//!   sibling hosted tenants (`evil.github.io` vs `trusted.github.io`, plus
//!   `pages.dev`, `netlify.app`, `herokuapp.com`, `appspot.com`,
//!   `s3.amazonaws.com`, `vercel.app`, `web.app`, `firebaseapp.com`) and
//!   multi-label suffixes (`co.uk`) are never treated as same-site/related
//!   domains — no hand-maintained suffix approximation.

use std::collections::HashMap;

use ferripost_core::{
    LinkRisk, count_invisible_chars, domain_skeleton, has_bidi_controls, is_mixed_script_word,
    link_host_mismatch, link_risks, registrable_domain, skeleton,
};

use crate::ThreatLevel;

/// Result of an SPF/DKIM/DMARC check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthResult {
    /// No header present.
    #[default]
    None,
    Pass,
    Fail,
    Softfail,
}

/// The kind of a single detected signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreatSignalKind {
    ReplyToMismatch,
    DisplayNameSpoof,
    AuthFailure,
    ServerSpamFlag,
    ScriptInHtml,
    InvisibleChars,
    BidiControls,
    BrandImpersonation,
    HomoglyphDomain,
    LookalikeDomain,
    LinkMismatch,
    PunycodeLink,
    IpLink,
    UserinfoLink,
    DangerousAttachment,
    DoubleExtension,
    UrgencyCue,
}

/// One detected signal: a kind, a severity weight, and a human-readable detail.
#[derive(Clone, Debug)]
pub struct ThreatSignal {
    pub kind: ThreatSignalKind,
    pub severity: f32,
    pub detail: String,
}

/// The full assessment of one message.
#[derive(Clone)]
pub struct ThreatAssessment {
    pub level: ThreatLevel,
    pub score: f32,
    pub signals: Vec<ThreatSignal>,
}

/// Everything the analyzer needs about a message (all local, already stored).
#[derive(Clone, Debug, Default)]
pub struct ThreatInput {
    pub sender_name: Option<String>,
    pub sender_address: Option<String>,
    pub reply_to: Option<String>,
    pub spf: AuthResult,
    pub dkim: AuthResult,
    pub dmarc: AuthResult,
    pub server_spam_flag: bool,
    pub subject: String,
    pub text: String,
    pub html: String,
    /// (anchor_text, href) pairs extracted from the HTML.
    pub links: Vec<(String, String)>,
    pub attachment_names: Vec<String>,
    pub trusted_domains: Vec<String>,
    /// brand name -> official domains.
    pub brands: HashMap<String, Vec<String>>,
}

/// True when two hosts share a registrable domain (via `ferripost_core::registrable_domain`).
///
/// Because the PSL lists hosted platforms as private suffixes, sibling
/// tenants (`evil.github.io` vs `trusted.github.io`) have different
/// registrable domains and are correctly treated as unrelated. Hosts the
/// list does not know (intranet names, raw IPs) only count as same-site
/// when exactly equal — fail closed.
fn same_domain(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (registrable_domain(a), registrable_domain(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Decodes punycode/IDN labels to Unicode so mixed-script and brand-skeleton
/// checks see the real characters (e.g. `xn--pypal-4ve.com` -> `pаypal.com`
/// with a Cyrillic `а`). Falls back to the input on decode failure.
fn decode_idn_host(host: &str) -> String {
    let (unicode, _) = idna::domain_to_unicode(host);
    unicode
}

/// Extracts the lowercased domain part of an address (after the last '@').
fn domain_of_addr(addr: &str) -> Option<String> {
    let at = addr.rfind('@')?;
    let domain = addr[at + 1..].trim().to_lowercase();
    (!domain.is_empty()).then_some(domain)
}

/// Host (lowercased) of an absolute URL, if it parses.
fn host_of(href: &str) -> Option<String> {
    url::Url::parse(href)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
}

/// True when a host label's skeleton matches a known brand (look-alike domain).
/// IDN labels are decoded to Unicode first so punycode-encoded lookalikes are
/// caught by the skeleton comparison.
fn lookalike_brand(host: &str, brands: &HashMap<String, Vec<String>>) -> Option<String> {
    let decoded = decode_idn_host(host);
    let base = registrable_domain(&decoded).unwrap_or(decoded);
    let first_label = base.split('.').next().unwrap_or("");
    for label in first_label.split('-') {
        let skel = domain_skeleton(label);
        if skel == label {
            continue;
        }
        for brand in brands.keys() {
            if skel == brand.as_str() {
                return Some(brand.clone());
            }
        }
    }
    None
}

/// Finds a brand name mentioned (whole word, homoglyphs resolved) in a name.
fn brand_in_name(name: &str, brands: &HashMap<String, Vec<String>>) -> Option<String> {
    let skel = skeleton(name);
    brands
        .keys()
        .find(|brand| {
            skel.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == brand.as_str())
        })
        .cloned()
}

/// Dangerous executable/script/disk-image extensions.
fn is_dangerous_ext(name: &str) -> bool {
    const EXTS: [&str; 18] = [
        "exe", "scr", "bat", "cmd", "js", "vbs", "ps1", "dmg", "pkg", "app", "iso", "lnk", "hta",
        "com", "pif", "msi", "jar", "reg",
    ];
    EXTS.iter().any(|e| name.ends_with(&format!(".{e}")))
}

/// Double extension like ".pdf.exe" (a safe-looking name hiding an executable).
fn is_double_ext(name: &str) -> bool {
    const INNER: [&str; 6] = ["pdf", "doc", "docx", "xls", "xlsx", "zip"];
    INNER
        .iter()
        .any(|inner| name.contains(&format!(".{inner}.")) && is_dangerous_ext(name))
}

/// Pressure/urgency phishing cues (lowercased substrings).
const URGENCY_CUES: [&str; 6] = [
    "verify your",
    "account suspended",
    "account has been locked",
    "confirm your",
    "act now",
    "within 24 hours",
];

/// Maps a total score deterministically to a threat level.
fn level_for_score(score: f32) -> ThreatLevel {
    if score >= 5.0 {
        ThreatLevel::Dangerous
    } else if score >= 2.0 {
        ThreatLevel::Suspicious
    } else {
        ThreatLevel::Clear
    }
}

/// Active-content tags checked in raw HTML (built at runtime from these names).
const ACTIVE_TAGS: [&str; 3] = ["script", "form", "iframe"];

/// Local, rule-based threat analyzer. Self-contained; no network or DB access.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalThreatAnalyzer;

impl LocalThreatAnalyzer {
    pub fn new() -> Self {
        Self
    }

    /// Analyzes a message and returns the assessment with per-signal detail.
    pub fn assess(&self, input: &ThreatInput) -> ThreatAssessment {
        let mut signals: Vec<ThreatSignal> = Vec::new();
        macro_rules! add {
            ($kind:expr, $sev:expr, $detail:expr) => {
                signals.push(ThreatSignal {
                    kind: $kind,
                    severity: $sev,
                    detail: $detail,
                })
            };
        }
        let sender_domain = input.sender_address.as_deref().and_then(domain_of_addr);
        let trusted = |host: &str| {
            input
                .trusted_domains
                .iter()
                .any(|d| host == d.as_str() || host.ends_with(&format!(".{d}")))
        };

        if let (Some(sender), Some(reply)) = (
            sender_domain.as_deref(),
            input.reply_to.as_deref().and_then(domain_of_addr),
        ) && !same_domain(sender, &reply)
            && !trusted(&reply)
        {
            add!(
                ThreatSignalKind::ReplyToMismatch,
                2.5,
                format!("Replies go to {reply}, sender is {sender}")
            );
        }
        if let (Some(name), Some(sender)) = (input.sender_name.as_deref(), sender_domain.as_deref())
            && !trusted(sender)
            && let Some(nd) = domain_of_addr(name)
            && !same_domain(&nd, sender)
        {
            add!(
                ThreatSignalKind::DisplayNameSpoof,
                2.0,
                format!("Name mentions {nd}, sender is {sender}")
            );
        }
        if input.dmarc == AuthResult::Fail {
            add!(
                ThreatSignalKind::AuthFailure,
                3.0,
                "DMARC failed".to_string()
            );
        } else if input.spf == AuthResult::Fail
            || input.spf == AuthResult::Softfail
            || input.dkim == AuthResult::Fail
        {
            add!(
                ThreatSignalKind::AuthFailure,
                1.0,
                "SPF/DKIM failed".to_string()
            );
        }
        if input.server_spam_flag {
            add!(
                ThreatSignalKind::ServerSpamFlag,
                1.5,
                "Server spam flag".to_string()
            );
        }
        let html_lower = input.html.to_lowercase();
        if ACTIVE_TAGS
            .iter()
            .any(|t| html_lower.contains(&format!("<{t}")))
        {
            add!(
                ThreatSignalKind::ScriptInHtml,
                3.0,
                "Active content in HTML".to_string()
            );
        }
        let header = format!(
            "{}{}",
            input.sender_name.as_deref().unwrap_or(""),
            input.subject
        );
        // Header: any invisible char is suspicious. Body: only count zero-width
        // chars inside words (newsletters pad preview text between spaces) and
        // require at least two.
        if count_invisible_chars(&header, false) > 0
            || count_invisible_chars(&input.text, true) >= 2
        {
            add!(
                ThreatSignalKind::InvisibleChars,
                1.0,
                "Invisible characters".to_string()
            );
        }
        if has_bidi_controls(&header) || input.attachment_names.iter().any(|n| has_bidi_controls(n))
        {
            add!(
                ThreatSignalKind::BidiControls,
                3.0,
                "BiDi control characters".to_string()
            );
        }
        if let Some(sender) = sender_domain.as_deref()
            && !trusted(sender)
        {
            // Decode IDN/punycode before the mixed-script check so ASCII-
            // normalized lookalikes (xn--...) are detected properly.
            let decoded_sender = decode_idn_host(sender);
            if is_mixed_script_word(&decoded_sender) {
                add!(
                    ThreatSignalKind::HomoglyphDomain,
                    4.0,
                    format!("Sender domain {sender} look-alike chars")
                );
            }
            if let Some(brand) = lookalike_brand(sender, &input.brands) {
                add!(
                    ThreatSignalKind::LookalikeDomain,
                    3.0,
                    format!("Sender domain imitates {brand}")
                );
            }
            if let Some(name) = input.sender_name.as_deref()
                && let Some(brand) = brand_in_name(name, &input.brands)
            {
                let official = input
                    .brands
                    .get(&brand)
                    .is_some_and(|doms| doms.iter().any(|d| same_domain(d, sender)));
                if !official {
                    add!(
                        ThreatSignalKind::BrandImpersonation,
                        3.0,
                        format!("Name claims {brand}, sender is {sender}")
                    );
                }
            }
        }
        for (text, href) in &input.links {
            let Some(host) = host_of(href) else { continue };
            if trusted(&host) {
                continue;
            }
            // Visible-text vs target host mismatch, via the shared hardened
            // check (WHATWG URL parsing, www.- and subdomain-aware). The
            // additional same_domain filter applies the PSL registrable-domain
            // rule: sibling tenants on github.io & co are never same-site.
            if let Some((shown, actual)) = link_host_mismatch(text, href)
                && !same_domain(&shown, &actual)
            {
                add!(
                    ThreatSignalKind::LinkMismatch,
                    3.0,
                    format!("Link shows {shown}, target {actual}")
                );
            }
            // Click-time risks of the target alone, from proper URL parsing:
            // userinfo credentials (an `@` in the path does NOT trigger this),
            // punycode/IDN hosts and raw IPs (incl. octal/hex IPv4 forms).
            for risk in link_risks(href) {
                match risk {
                    LinkRisk::Credentials => add!(
                        ThreatSignalKind::UserinfoLink,
                        3.0,
                        "Link hides target behind userinfo".to_string()
                    ),
                    LinkRisk::Punycode => add!(
                        ThreatSignalKind::PunycodeLink,
                        1.0,
                        format!("Punycode domain {host}")
                    ),
                    LinkRisk::IpAddress => {
                        add!(ThreatSignalKind::IpLink, 2.0, format!("Raw IP host {host}"))
                    }
                }
            }
            // Homoglyph check on the IDN-decoded host so punycode-encoded
            // mixed-script lookalikes are caught.
            let decoded_host = decode_idn_host(&host);
            if is_mixed_script_word(&decoded_host) {
                add!(
                    ThreatSignalKind::HomoglyphDomain,
                    4.0,
                    format!("Link domain {host} look-alike chars")
                );
            }
        }
        for name in &input.attachment_names {
            let clean = name.trim().to_lowercase();
            if is_dangerous_ext(&clean) {
                add!(
                    ThreatSignalKind::DangerousAttachment,
                    3.0,
                    format!("Executable attachment {name}")
                );
            }
            if is_double_ext(&clean) {
                add!(
                    ThreatSignalKind::DoubleExtension,
                    2.0,
                    format!("Double extension {name}")
                );
            }
        }
        let body = format!("{}\n{}", input.subject, input.text).to_lowercase();
        if URGENCY_CUES.iter().any(|cue| body.contains(cue)) {
            add!(
                ThreatSignalKind::UrgencyCue,
                1.0,
                "Urgency phrasing".to_string()
            );
        }

        let score: f32 = signals.iter().map(|s| s.severity).sum();
        let level = level_for_score(score);
        ThreatAssessment {
            level,
            score,
            signals,
        }
    }
}

#[cfg(test)]
mod tests;
