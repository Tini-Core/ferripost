//! Local/on-prem host detection.

use std::net::{Ipv4Addr, Ipv6Addr};
use url::Url;

/// Host of a URL without port/brackets, lowercased; `None` for an invalid URL.
pub fn host_of(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_lowercase();
    Some(
        host.strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(&host)
            .to_owned(),
    )
}

/// Strict loopback check on a host name: `localhost`, 127.0.0.0/8, `::1`
/// (bracketed or not, any IPv6 spelling of it).
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let lower = unbracketed.to_ascii_lowercase();
    if lower == "localhost" {
        return true;
    }
    if let Ok(ip) = lower.parse::<Ipv4Addr>() {
        return ip.is_loopback();
    }
    if let Ok(ip) = lower.parse::<Ipv6Addr>() {
        return ip.is_loopback();
    }
    false
}

/// Heuristic: is a profile's base URL local/on-prem? Only a suggestion when
/// creating it — the user decides on the flag. Covers localhost, *.localhost,
/// *.local, ::1, 127/8 and RFC1918 (10/8, 172.16/12, 192.168/16).
pub fn suggest_is_local(url: &str) -> bool {
    let Some(host) = host_of(url) else {
        return false;
    };
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return true;
    }
    if host == "::1" {
        return true;
    }
    let octets: Vec<u32> = host
        .split('.')
        .map(|part| part.parse::<u32>())
        .collect::<Result<_, _>>()
        .unwrap_or_default();
    if octets.len() != 4 || octets.iter().any(|&n| n > 255) {
        return false;
    }
    let a = octets[0];
    let b = octets[1];
    a == 127 || a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_and_local_hosts() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.53.1.9"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(is_loopback_host("0:0:0:0:0:0:0:1"));
        assert!(!is_loopback_host("192.168.1.1"));
        assert!(!is_loopback_host("example.com"));
        assert!(!is_loopback_host("127.0.0.1.example.com"));

        assert!(suggest_is_local("http://localhost:8080/x"));
        assert!(suggest_is_local("http://127.0.0.1:9000"));
        assert!(suggest_is_local("http://[::1]:3000"));
        assert!(suggest_is_local("https://nas.local/x"));
        assert!(suggest_is_local("http://10.0.0.5"));
        assert!(suggest_is_local("http://172.16.0.1"));
        assert!(suggest_is_local("http://192.168.1.20"));
        assert!(!suggest_is_local("http://172.15.0.1"));
        assert!(!suggest_is_local("https://example.com"));
        assert!(!suggest_is_local("not a url"));
        assert_eq!(host_of("http://[::1]:8080/x").as_deref(), Some("::1"));
    }
}
