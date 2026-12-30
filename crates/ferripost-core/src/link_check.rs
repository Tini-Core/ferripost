//! Phishing link checks.
//!
//! Detects the pattern "visible link text looks like a URL but leads to a
//! different host" (SEC-12) and click-time risks of the link target alone:
//! userinfo credentials, Punycode/IDN hosts and raw IP addresses (including
//! the octal/hex IPv4 forms the WHATWG parser normalises away).

use std::sync::LazyLock;

use regex::Regex;
use url::{Host, Url};

use crate::confusables::skeleton;
use crate::mail_link::named_recipients;
use crate::mail_request::strip_invisible;
use crate::util::registrable_domain;

static HTTP_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https?:[/\\]*").expect("valid prefix regex"));

static MAIL_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^mailto:").expect("valid prefix regex"));

static HTTP_SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^https?:").expect("valid scheme regex"));

/// A host as the URL parser writes it, without one leading `www.` and the
/// trailing `.` of fully-qualified DNS names.
fn plain_host(host: &str) -> String {
    let host = host.to_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    host.strip_prefix("www.").unwrap_or(host).to_owned()
}

/// What the text of a link says about its target.
struct Shown {
    /// In the ASCII form, so that look-alike letters are not equal.
    host: String,
    /// The whole mail address, if the text is one.
    address: Option<String>,
}

/// Reads the host or mail address that the text of a link shows, as a person
/// sees it: characters without a shape and the marks around it don't count.
fn shown_target(anchor_text: &str) -> Option<Shown> {
    let text = strip_invisible(anchor_text);
    let text = text
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim_end_matches(|c: char| !c.is_alphanumeric() && c != '/');
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let text = &*MAIL_PREFIX.replace(text, "");
    let without_scheme = HTTP_PREFIX.replace(text, "");
    let has_scheme = without_scheme.len() != text.len();
    let authority = without_scheme
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let (user, host) = match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, authority),
    };
    let host = match host.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => host,
    };
    // The signs that count as a dot in internationalised names.
    let host = host.replace(['\u{3002}', '\u{ff0e}', '\u{ff61}'], ".");
    let host = host.trim_end_matches('.');
    if !looks_like_host(host, has_scheme) {
        return None;
    }
    let ascii = Url::parse(&format!("http://{host}/"))
        .ok()
        .and_then(|url| url.host_str().map(plain_host))
        // Not a possible name, but the reader takes it for one.
        .unwrap_or_else(|| plain_host(host));
    let address = user
        .filter(|user| !has_scheme && !user.is_empty())
        .map(|user| format!("{}@{ascii}", user.to_lowercase()));
    Some(Shown {
        host: ascii,
        address,
    })
}

fn looks_like_host(host: &str, has_scheme: bool) -> bool {
    let Some((name, last)) = host.rsplit_once('.') else {
        return false;
    };
    let allowed = |c: char| c == '-' || c.is_alphanumeric() || (!c.is_ascii() && !c.is_control());
    let labels = name
        .split('.')
        .all(|label| !label.is_empty() && label.chars().all(allowed));
    let ending = last.starts_with("xn--") && last.chars().all(allowed)
        || last.chars().count() >= 2 && last.chars().all(char::is_alphabetic);
    if !labels || !ending {
        return false;
    }
    // Words in other scripts with a dot between them are no address, unless
    // they end like one, at least to the eye.
    host.is_ascii() || has_scheme || is_known_ending(last) || is_known_ending(&skeleton(last))
}

/// A top-level domain that exists.
fn is_known_ending(label: &str) -> bool {
    let ascii = Url::parse(&format!("http://a.{label}/"))
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    ascii.is_some_and(|host| psl::suffix(host.as_bytes()).is_some_and(|suffix| suffix.is_known()))
}

/// Whether two hosts belong to the same owner. Subdomains do, but not two
/// customers below a shared ending such as `github.io`, nor the ending itself.
fn is_same_site(a: &str, b: &str) -> bool {
    a == b || registrable_domain(a).is_some_and(|site| registrable_domain(b) == Some(site))
}

/// Returns the hosts if the host shown in the link text differs from the href
/// host (hosts of the same registrable domain count as equal), otherwise
/// `None`.
pub fn link_host_mismatch(anchor_text: &str, href: &str) -> Option<(String, String)> {
    let href = href.trim();
    if !HTTP_SCHEME.is_match(href) {
        return None;
    }
    let shown = shown_target(anchor_text)?.host;
    let actual = plain_host(Url::parse(href).ok()?.host_str()?);
    (!is_same_site(&shown, &actual)).then_some((shown, actual))
}

/// Like [`link_host_mismatch`], also for `mailto:` links: returns what the text
/// shows and where the link leads if these differ. Every recipient of a
/// `mailto:` link counts, hidden ones too.
pub fn link_text_mismatch(anchor_text: &str, href: &str) -> Option<(String, String)> {
    let recipients = mail_recipients(href);
    if recipients.is_empty() {
        return link_host_mismatch(anchor_text, href);
    }
    let shown = shown_target(anchor_text)?;
    let expected = |recipient: &String| match (&shown.address, recipient.rsplit_once('@')) {
        (Some(address), _) => address == recipient,
        (None, Some((_, host))) => is_same_site(&shown.host, host),
        (None, None) => false,
    };
    let other = recipients.iter().find(|recipient| !expected(recipient))?;
    Some((shown.address.unwrap_or(shown.host), other.clone()))
}

/// Everyone who gets a mail that a `mailto:` link starts, in the same form as
/// the address in a text.
fn mail_recipients(href: &str) -> Vec<String> {
    let one = |address: String| {
        let address = address.to_lowercase();
        match address.rsplit_once('@') {
            Some((user, host)) => match Url::parse(&format!("http://{host}/")) {
                Ok(url) => format!("{user}@{}", plain_host(url.host_str().unwrap_or(host))),
                Err(_) => address,
            },
            None => address,
        }
    };
    named_recipients(href).into_iter().map(one).collect()
}

/// Where a link leads, to show it to the user: its host, or the address that
/// gets a mail. Empty if there is none.
pub fn link_target(href: &str) -> String {
    let host = Url::parse(href.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned));
    host.unwrap_or_else(|| mail_recipients(href).join(", "))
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
    /// The mail has no such link, or none that can be read, so nobody knows
    /// what its text says. [`link_risks`] never finds this one.
    UnknownText,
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

/// Percent-decodes a string, leaving invalid sequences as-is. What is no UTF-8
/// is read as Latin-1, which old websites use. Never for re-encoding output.
pub(crate) fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // `get`, because a character may end anywhere.
            let hex = input.get(i + 1..i + 3).unwrap_or_default();
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out)
        .unwrap_or_else(|other| other.as_bytes().iter().copied().map(char::from).collect())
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

    fn differs(text: &str, href: &str) -> bool {
        link_text_mismatch(text, href).is_some()
    }

    #[test]
    fn customers_of_a_shared_ending_are_strangers() {
        for (text, href) in [
            ("bank.github.io", "https://evil.github.io/"),
            ("bank.github.io", "https://github.io/"),
            ("github.io", "https://evil.github.io/"),
            ("shop.co.uk", "https://co.uk/"),
            ("bank.example.co.uk", "https://evil.co.uk/"),
        ] {
            assert!(differs(text, href), "{text} {href}");
        }
        for (text, href) in [
            ("me.github.io", "https://me.github.io/page"),
            ("www.example.co.uk", "https://news.example.co.uk/"),
            ("shop.example.com", "https://login.example.com/"),
        ] {
            assert!(!differs(text, href), "{text} {href}");
        }
    }

    #[test]
    fn names_that_only_look_right_are_caught() {
        let evil = "https://evil.example/";
        for text in [
            "p\u{0430}ypal.com",
            "https://p\u{0430}ypal.com/login",
            "paypal.\u{0441}\u{043e}m",
            "m\u{00fc}nchen.de",
            "xn--mnchen-3ya.de",
            "\u{043f}\u{0440}\u{0438}\u{043c}\u{0435}\u{0440}.\u{0440}\u{0444}",
            "paypal.com.",
            "https://paypal.com./x",
            "pay\u{200b}pal.com",
            "\u{202a}paypal.com\u{202c}",
            "\u{ff50}aypal\u{ff0e}com",
            "(paypal.com)",
            "\u{2192} paypal.com!",
            "HTTPS:\\\\paypal.com",
            "https://user@paypal.com/",
            "service@paypal.com",
        ] {
            assert!(differs(text, evil), "{text}");
        }
        // The same name in both spellings.
        assert!(!differs("m\u{00fc}nchen.de", "https://xn--mnchen-3ya.de/"));
        assert!(!differs("paypal.com.", "https://paypal.com/"));
        assert_eq!(
            link_text_mismatch("p\u{0430}ypal.com", "https://paypal.com/"),
            Some(("xn--pypal-4ve.com".to_owned(), "paypal.com".to_owned()))
        );
        // Words, not addresses.
        for text in [
            "Gr\u{00fc}\u{00df}e.Dein Team",
            "Gr\u{00fc}\u{00df}e.Dein",
            "Weiter \u{2192}",
            "...",
            "",
            "v1.2",
        ] {
            assert!(!differs(text, evil), "{text}");
        }
    }

    #[test]
    fn a_mail_link_leads_to_whom_it_names() {
        for (text, href) in [
            ("help@bank.example", "mailto:evil@other.example"),
            ("help@bank.example", "mailto:help2@bank.example"),
            (
                "help@bank.example",
                "mailto:help@bank.example?bcc=evil%40other.example",
            ),
            (
                "help@bank.example",
                "mailto:help@bank.example,evil@other.example",
            ),
            ("help@bank.example", "mailto:?to=evil@other.example"),
            // Where a link hides them from others is where the composer finds them.
            (
                "help@bank.example",
                "mailto:help@bank.example?subject=1#&bcc=evil@other.example",
            ),
            (
                "help@bank.example",
                "mailto:help@bank.example%20<evil@other.example>",
            ),
            ("https://bank.example", "mailto:evil@other.example"),
            ("mailto:help@bank.example", "mailto:evil@other.example"),
            ("b\u{0430}nk.example.com", "mailto:info@example.org"),
        ] {
            assert!(differs(text, href), "{text} {href}");
        }
        for (text, href) in [
            (
                "Help@Bank.example",
                "mailto:help@bank.example?subject=Hi%20there",
            ),
            ("help@m\u{00fc}nchen.de", "mailto:help@m%C3%BCnchen.de"),
            ("www.bank.example", "mailto:info@bank.example"),
            (
                "mailto:info@bank.example?cc=help@bank.example",
                "mailto:info@bank.example",
            ),
            ("Write to us", "mailto:info@bank.example"),
        ] {
            assert!(!differs(text, href), "{text} {href}");
        }
        assert_eq!(link_target("mailto:info@bank.example"), "info@bank.example");
        assert_eq!(link_target("https://bank.example/x"), "bank.example");
    }
}
