//! Domain, look-alike and brand helpers of the local threat rules.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use ferripost_core::{
    ORG_CONFIG, Script, domain_skeleton, registrable_domain, script_of, skeleton,
};

use super::data::BRANDS;

struct Policy {
    brands: BTreeMap<String, Vec<String>>,
    trusted: Vec<String>,
}

/// Built-in brands plus the organization's brands and trusted domains.
static POLICY: LazyLock<Policy> = LazyLock::new(|| {
    let mut brands: BTreeMap<String, Vec<String>> = BRANDS
        .iter()
        .map(|(brand, domains)| {
            let domains = domains.iter().map(|d| (*d).to_owned()).collect();
            ((*brand).to_owned(), domains)
        })
        .collect();
    let organization = ORG_CONFIG.security.as_ref();
    for (brand, domains) in organization.iter().flat_map(|security| &security.brands) {
        brands
            .entry(brand.clone())
            .or_default()
            .extend(domains.iter().cloned());
    }
    Policy {
        brands,
        trusted: organization
            .map(|security| security.trusted_domains.clone())
            .unwrap_or_default(),
    }
});

/// The registrable domain, or the host itself when the list does not know it.
pub(super) fn base_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_lowercase();
    registrable_domain(&host).unwrap_or(host)
}

/// Host part of an address. Everything after the first structuring character
/// is garbage from a malformed address and must not reach a prompt.
pub(super) fn domain_of_addr(address: &str) -> Option<String> {
    let (_, domain) = address.rsplit_once('@')?;
    let domain = domain
        .trim()
        .split(|c: char| c.is_whitespace() || "<>()\"';\\,".contains(c))
        .next()?
        .to_lowercase();
    (!domain.is_empty()).then_some(domain)
}

pub(super) fn same_domain(a: &str, b: &str) -> bool {
    base_domain(a) == base_domain(b)
}

/// Decodes punycode labels, so the look-alike checks see the real characters.
pub(super) fn unicode_host(host: &str) -> String {
    idna::domain_to_unicode(host).0
}

/// A host whose labels are made of foreign characters that look Latin
/// (`pаypal.com` with a Cyrillic `а`). Purely Cyrillic domains are fine.
pub(super) fn is_homoglyph_host(host: &str) -> bool {
    let decoded = unicode_host(&host.to_lowercase());
    let has = |wanted: &[Script]| {
        decoded
            .chars()
            .any(|c| script_of(c).is_some_and(|script| wanted.contains(&script)))
    };
    if !has(&[Script::Latin]) || !has(&[Script::Cyrillic, Script::Greek]) {
        return false;
    }
    decoded
        .split('.')
        .any(|label| !label.is_ascii() && skeleton(label).is_ascii())
}

/// Trusted by the organization: the domain itself or a subdomain of it.
pub(super) fn is_trusted(host: &str) -> bool {
    let host = host.to_lowercase();
    POLICY.trusted.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain.as_str())
                .is_some_and(|rest| rest.ends_with('.'))
    })
}

pub(super) fn is_official(brand: &str, domain: &str) -> bool {
    POLICY
        .brands
        .get(brand)
        .is_some_and(|domains| domains.iter().any(|known| same_domain(known, domain)))
}

/// The brand a domain imitates through swapped characters (`paypa1.com`,
/// `rnicrosoft-login.net`). `paypal-community.com` hides nothing and passes.
pub(super) fn lookalike_brand(host: &str) -> Option<&'static str> {
    let domain = unicode_host(&host.to_lowercase());
    let base = base_domain(&domain);
    let (labels, _) = base.rsplit_once('.')?;
    labels
        .split(['.', '-'])
        .filter(|label| !label.is_empty())
        .find_map(|label| {
            let skeleton = domain_skeleton(label);
            if skeleton == label {
                return None;
            }
            POLICY
                .brands
                .keys()
                .find(|brand| **brand == skeleton && !is_official(brand, &domain))
                .map(String::as_str)
        })
}

/// A brand in a display name (whole word, look-alike characters resolved).
pub(super) fn brand_in_name(name: &str) -> Option<&'static str> {
    let folded = skeleton(name);
    let words: Vec<&str> = folded.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    POLICY
        .brands
        .keys()
        .find(|brand| words.contains(&brand.as_str()))
        .map(String::as_str)
}
