//! Phishing link checks.
//!
//! Detects the pattern "visible link text looks like a URL but leads to a
//! different host" (SEC-12) and click-time risks of the link target alone:
//! userinfo credentials, Punycode/IDN hosts and raw IP addresses (including
//! the octal/hex IPv4 forms the WHATWG parser normalises away).

use std::sync::LazyLock;

use regex::Regex;
use url::{Host, Url};

static URL_LIKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:https?://)?(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}(?::\d+)?(?:[/?#]\S*)?$")
        .expect("valid URL-like regex")
});

static HTTP_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https?://").expect("valid prefix regex"));

static HTTP_SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https?:").expect("valid scheme regex"));

/// Host of an absolute URL, lowercased, with one leading `www.` removed and
/// one trailing `.` stripped (fully-qualified DNS names).
fn host_of(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
}

/// Returns the hosts if the host shown in the link text differs from the href
/// host (subdomain relationships count as equal), otherwise `None`.
pub fn link_host_mismatch(anchor_text: &str, href: &str) -> Option<(String, String)> {
    let trimmed = anchor_text.trim();
    let href = href.trim();
    if !URL_LIKE.is_match(trimmed) || !HTTP_SCHEME.is_match(href) {
        return None;
    }
    let shown_input = if HTTP_PREFIX.is_match(trimmed) {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let shown = host_of(&shown_input)?;
    let actual = host_of(href)?;
    if shown == actual
        || shown.ends_with(&format!(".{actual}"))
        || actual.ends_with(&format!(".{shown}"))
    {
        return None;
    }
    Some((shown, actual))
}

/// Click-time risks of a link target, independent of the link text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LinkRisk {
    /// `https://bank.example@evil.example/` puts a fake host in the userinfo
    /// part; the browser actually goes to evil.example.
    Credentials,
    /// Internationalised host (`xn--` label, the classic look-alike domain
    /// trick such as "pаypal.com" with a Cyrillic "а").
    Punycode,
    /// Raw IP instead of a domain — bare IPv4, IPv6, IPv4-mapped IPv6 and the
    /// octal/hex/decimal IPv4 forms (the URL parser normalises all of them to
    /// an IP host, which is what this check sees).
    IpAddress,
}

/// Risks of the link target alone; empty for unparsable or non-http(s) input.
pub fn link_risks(href: &str) -> Vec<LinkRisk> {
    let Ok(url) = Url::parse(href) else {
        return Vec::new();
    };
    if url.scheme() != "https" && url.scheme() != "http" {
        return Vec::new();
    }
    let mut risks = Vec::new();
    match url.host() {
        Some(Host::Domain(domain)) => {
            if domain.split('.').any(|label| label.starts_with("xn--")) {
                risks.push(LinkRisk::Punycode);
            }
        }
        Some(Host::Ipv4(_) | Host::Ipv6(_)) => risks.push(LinkRisk::IpAddress),
        None => {}
    }
    if !url.username().is_empty() || url.password().is_some() {
        risks.push(LinkRisk::Credentials);
    }
    risks
}

/// Query parameters that only exist to track the click (campaign, click IDs).
static TRACKING_PARAM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:utm_[a-z_]+|fbclid|gclid|gclsrc|dclid|gbraid|wbraid|msclkid|mc_cid|mc_eid|yclid|igshid|_hsenc|_hsmi|mkt_tok|oly_anon_id|oly_enc_id|vero_id|__s)$",
    )
    .expect("valid tracking param regex")
});

/// Removes well-known tracking parameters from a link. Everything else (path,
/// functional parameters, fragment) stays byte-exact; unparsable input and
/// links without tracking parameters are returned as they are. The query is
/// split on raw `&` and only the key is percent-decoded for the comparison,
/// so kept pairs are never re-encoded (`%20` stays `%20`, `flag` stays
/// `flag`, non-UTF-8 sequences survive).
pub fn strip_tracking_params(href: &str) -> String {
    let Ok(url) = Url::parse(href) else {
        return href.to_owned();
    };
    if url.scheme() != "https" && url.scheme() != "http" {
        return href.to_owned();
    }
    let Some(query) = url.query() else {
        return href.to_owned();
    };
    let raw_pairs: Vec<&str> = query.split('&').collect();
    let is_tracking = |pair: &str| {
        let raw_key = pair.split('=').next().unwrap_or(pair);
        let decoded_key = percent_decode_str(raw_key);
        TRACKING_PARAM.is_match(&decoded_key)
    };
    if !raw_pairs.iter().any(|pair| is_tracking(pair)) {
        return href.to_owned();
    }
    let kept: Vec<&str> = raw_pairs
        .into_iter()
        .filter(|pair| !is_tracking(pair))
        .collect();
    // Rebuild the URL with the kept raw pairs, preserving the fragment.
    let mut rebuilt = url.clone();
    rebuilt.set_query(None);
    let mut result = rebuilt.to_string();
    if !kept.is_empty() {
        // Insert the raw query before the fragment (if any).
        let query_string = kept.join("&");
        match result.find('#') {
            Some(hash_pos) => {
                result.insert_str(hash_pos, &format!("?{query_string}"));
            }
            None => {
                result.push('?');
                result.push_str(&query_string);
            }
        }
    }
    result
}

/// Percent-decodes a string, leaving invalid sequences as-is. Used only for
/// comparing tracking-parameter keys, never for re-encoding output.
fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &input[i + 1..i + 3];
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatch_detects_different_hosts_only() {
        assert_eq!(
            link_host_mismatch("https://paypal.com", "https://evil.example/"),
            Some(("paypal.com".to_owned(), "evil.example".to_owned()))
        );
        assert_eq!(
            link_host_mismatch("paypal.com", "https://evil.example/"),
            Some(("paypal.com".to_owned(), "evil.example".to_owned()))
        );
        // Same host, www. prefix and subdomains count as equal.
        assert_eq!(
            link_host_mismatch("https://paypal.com", "https://paypal.com/x"),
            None
        );
        assert_eq!(
            link_host_mismatch("www.paypal.com", "https://paypal.com/"),
            None
        );
        assert_eq!(
            link_host_mismatch("mail.paypal.com", "https://paypal.com/"),
            None
        );
        assert_eq!(
            link_host_mismatch("paypal.com", "https://mail.paypal.com/"),
            None
        );
        // Not URL-like text or non-http href: no check.
        assert_eq!(
            link_host_mismatch("Click here", "https://evil.example/"),
            None
        );
        assert_eq!(
            link_host_mismatch("paypal.com", "ftp://evil.example/"),
            None
        );
        assert_eq!(link_host_mismatch("paypal.com", "not a url"), None);
    }

    #[test]
    fn risks_cover_credentials_punycode_and_ips() {
        assert_eq!(
            link_risks("https://bank.example@evil.example/"),
            vec![LinkRisk::Credentials]
        );
        assert_eq!(
            link_risks("https://xn--pypal-4ve.com/"),
            vec![LinkRisk::Punycode]
        );
        // A non-ASCII IDN host is punycoded by the parser and then detected.
        assert_eq!(
            link_risks("https://p\u{0430}ypal.com/"),
            vec![LinkRisk::Punycode]
        );
        assert_eq!(
            link_risks("https://192.168.0.1/"),
            vec![LinkRisk::IpAddress]
        );
        assert_eq!(link_risks("https://[::1]/"), vec![LinkRisk::IpAddress]);
        assert_eq!(
            link_risks("https://[::ffff:127.0.0.1]/"),
            vec![LinkRisk::IpAddress]
        );
        // Octal, hex and single-number IPv4 forms normalise to an IP host.
        assert_eq!(link_risks("http://0177.0.0.1/"), vec![LinkRisk::IpAddress]);
        assert_eq!(link_risks("http://0x7f.0.0.1/"), vec![LinkRisk::IpAddress]);
        assert_eq!(link_risks("http://2130706433/"), vec![LinkRisk::IpAddress]);
        assert_eq!(link_risks("https://example.com/"), Vec::new());
        assert_eq!(link_risks("ftp://192.168.0.1/"), Vec::new());
        assert_eq!(link_risks("not a url"), Vec::new());
    }

    #[test]
    fn tracking_params_are_stripped_and_the_rest_preserved() {
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&id=42&fbclid=y#frag"),
            "https://example.com/p?id=42#frag"
        );
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_medium=a&utm_campaign=b"),
            "https://example.com/p"
        );
        // No tracking parameters: returned byte-for-byte.
        let clean = "https://example.com/p?id=42&x=1#frag";
        assert_eq!(strip_tracking_params(clean), clean);
        // Case-insensitive keys, repeated keys all removed.
        assert_eq!(
            strip_tracking_params("https://example.com/?UTM_Source=x&utm_source=y&ok=1"),
            "https://example.com/?ok=1"
        );
        // Unparsable and non-http(s) input passes through unchanged.
        assert_eq!(strip_tracking_params("not a url"), "not a url");
        assert_eq!(
            strip_tracking_params("ftp://example.com/?utm_source=x"),
            "ftp://example.com/?utm_source=x"
        );
    }

    #[test]
    fn href_is_trimmed_before_host_mismatch_check() {
        // Leading/trailing whitespace on the href must not bypass the check.
        assert_eq!(
            link_host_mismatch("paypal.com", "  https://evil.example/  "),
            Some(("paypal.com".to_owned(), "evil.example".to_owned()))
        );
        assert_eq!(
            link_host_mismatch("paypal.com", "\thttps://evil.example/\n"),
            Some(("paypal.com".to_owned(), "evil.example".to_owned()))
        );
        // Same host with whitespace is still not a mismatch.
        assert_eq!(
            link_host_mismatch("paypal.com", "  https://paypal.com/  "),
            None
        );
    }

    #[test]
    fn trailing_dot_in_dns_host_is_not_a_false_positive() {
        // "example.com" vs "https://example.com./" must not be a mismatch.
        assert_eq!(
            link_host_mismatch("example.com", "https://example.com./"),
            None
        );
        assert_eq!(
            link_host_mismatch("https://example.com.", "https://example.com/"),
            None
        );
        // But a genuinely different host is still caught.
        assert_eq!(
            link_host_mismatch("example.com", "https://evil.com./"),
            Some(("example.com".to_owned(), "evil.com".to_owned()))
        );
    }

    #[test]
    fn strip_tracking_params_preserves_raw_query_bytes() {
        // %20 stays %20 (not re-encoded to +).
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&q=hello%20world"),
            "https://example.com/p?q=hello%20world"
        );
        // A bare flag (no =) stays a bare flag.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&flag"),
            "https://example.com/p?flag"
        );
        // Percent-encoded key of a tracking param is still detected.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm%5Fsource=x&ok=1"),
            "https://example.com/p?ok=1"
        );
        // Non-UTF-8 percent sequences in kept values survive byte-exact.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&data=%FF%FE"),
            "https://example.com/p?data=%FF%FE"
        );
        // Empty value stays empty.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&empty="),
            "https://example.com/p?empty="
        );
        // Fragment is preserved.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&ok=1#frag"),
            "https://example.com/p?ok=1#frag"
        );
        // All params tracked: query string is dropped entirely.
        assert_eq!(
            strip_tracking_params("https://example.com/p?utm_source=x&fbclid=y#frag"),
            "https://example.com/p#frag"
        );
    }
}
