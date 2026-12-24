//! Shared text and domain utilities deduplicated across crates:
//! - [`registrable_domain`]: PSL-backed registrable domain (`psl` crate).
//! - [`normalize_subject`]: RFC/JWZ subject normalization (strip `Re:`/`Fwd:`/`[tag]`).
//! - [`truncate_utf8`]: char-boundary-safe UTF-8 prefix truncation.
//! - [`escape_html`]: text for HTML content and quoted attributes.

/// Escapes text for HTML content and quoted attribute values.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Registrable domain per the Public Suffix List (`psl` crate): public suffix
/// plus one label. Private hosted suffixes (`github.io`, `s3.amazonaws.com`,
/// `pages.dev`, …) and multi-label suffixes (`co.uk`) come from the list
/// itself, so sibling tenants never compare as the same site.
pub fn registrable_domain(host: &str) -> Option<String> {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = normalized.strip_prefix("www.").unwrap_or(&normalized);
    if host.is_empty() {
        return None;
    }
    psl::domain_str(host).map(str::to_owned)
}

/// Strips `Re:`/`Fwd:`/`Aw:`/`Wg:`/`Sv:`/`Antw:` and `[tag]` prefixes
/// iteratively and normalizes whitespace + case for thread grouping.
pub fn normalize_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        let stripped = ["re", "fwd", "fw", "aw", "wg", "sv", "antw"]
            .iter()
            .find_map(|prefix| {
                let after = lower.strip_prefix(prefix)?;
                let mut offset = prefix.len();
                let mut rest = after;
                // Optional `[N]` counter before `:` (e.g. `Re[2]:`, `Fwd[2]:`).
                if let Some(after_open) = rest.strip_prefix('[')
                    && let Some(close) = after_open.find(']')
                    && !after_open[..close].is_empty()
                    && after_open[..close].chars().all(|c| c.is_ascii_digit())
                {
                    offset += 1 + close + 1;
                    rest = &after_open[close + 1..];
                }
                let ws_len = rest.len() - rest.trim_start().len();
                offset += ws_len;
                rest = rest.trim_start();
                if rest.starts_with(':') {
                    Some(offset + 1)
                } else {
                    None
                }
            });
        match stripped {
            Some(prefix_len) => {
                let rest = s[prefix_len..].trim_start();
                let rest = if rest.starts_with('[') {
                    match rest.find(']') {
                        Some(close) if rest[1..close].chars().all(|c| c.is_ascii_digit()) => {
                            rest[close + 1..].trim_start()
                        }
                        _ => rest,
                    }
                } else {
                    rest
                };
                let rest = strip_leading_tag(rest);
                if rest.len() == s.len() {
                    break;
                }
                s = rest;
            }
            None => {
                let tagged = strip_leading_tag(s);
                if tagged.len() == s.len() {
                    break;
                }
                s = tagged;
            }
        }
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .trim()
        .to_owned()
}

fn strip_leading_tag(s: &str) -> &str {
    let trimmed = s.trim_start();
    if trimmed.starts_with('[')
        && let Some(close) = trimmed.find(']')
    {
        let inner = &trimmed[1..close];
        if !inner.is_empty() && !inner.contains('[') {
            return trimmed[close + 1..].trim_start();
        }
    }
    s
}

/// Truncates `s` to at most `max_bytes` bytes without splitting a UTF-8 code
/// point. Never panics on multibyte characters.
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domain_uses_psl() {
        assert_eq!(
            registrable_domain("www.Mail.Example.Co.UK.").as_deref(),
            Some("example.co.uk")
        );
        assert_ne!(
            registrable_domain("alice.github.io"),
            registrable_domain("bob.github.io")
        );
        assert_eq!(
            registrable_domain("sub.alice.github.io").as_deref(),
            Some("alice.github.io")
        );
        assert!(registrable_domain("").is_none());
    }

    #[test]
    fn normalize_subject_strips_prefixes_and_tags() {
        assert_eq!(
            normalize_subject("Re: [list] Fwd[2]: Hello   World"),
            "hello world"
        );
        assert_eq!(normalize_subject("AW: WG: Termin"), "termin");
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "äöü🚀hello"; // ä(2) ö(2) ü(2) 🚀(4) = 10 bytes before "hello"
        assert_eq!(truncate_utf8(s, 0), "");
        assert_eq!(truncate_utf8(s, 1), "");
        assert_eq!(truncate_utf8(s, 2), "ä");
        assert_eq!(truncate_utf8(s, 7), "äöü");
        assert_eq!(truncate_utf8(s, 10), "äöü🚀");
        assert_eq!(truncate_utf8(s, 100), s);
    }
}
