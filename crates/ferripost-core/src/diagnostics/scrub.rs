//! Secret and personal-data scrubbing.

use std::sync::LazyLock;

use regex::{Captures, Regex};

pub const MAX_MESSAGE_CHARS: usize = 500;
pub const MAX_STACK_LINES: usize = 24;
pub const MAX_LINE_CHARS: usize = 240;

// Letters, digits and marks of any script, as internationalised addresses and
// names have them. A dot of another script separates labels as well.
const LOCAL_PART: &str = r"[\p{L}\p{M}\p{N}._%+\-!#$&*^~]+(?:['’][\p{L}\p{M}\p{N}._%+\-!#$&*^~]+)*";
const MAIL_HOST: &str = r"[\p{L}\p{M}\p{N}.\-\u{3002}\u{ff0e}\u{ff61}]+[.\u{3002}\u{ff0e}\u{ff61}](?:xn--[A-Za-z0-9\-]+|[\p{L}\p{M}]{2,})";

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?:"[^"\n]{{1,64}}"|{LOCAL_PART})@{MAIL_HOST}"#))
        .expect("valid email regex")
});
// Display Name <email@host> — the display name can hold personal data, so the
// whole construct is replaced before the bare EMAIL rule sees it. The display
// name is in quotes, or it is one to four capitalised name words (Dr. Anna
// Schmidt, Jane Example) immediately before the angle bracket, also with small
// ones in between (Jan van der Berg); preceding sentence words are kept. Many
// scripts have no capital letters, so there every word counts.
static DISPLAY_NAME_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    let word = r"[\p{Lu}\p{Lt}\p{Lo}][\p{L}\p{M}.'’\-]{0,40}";
    let small = r"(?:\s+(?:al|bin|da|de|del|den|der|di|dos|du|el|la|le|van|von|zu|zum|zur))*";
    Regex::new(&format!(
        r#"(?:"[^"\n]{{1,120}}"|{word}(?:{small},?\s+{word}){{0,3}})\s*<(?:"[^"\n]{{1,64}}"|{LOCAL_PART})@{MAIL_HOST}>"#
    ))
    .expect("valid display-name email regex")
});
static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]*)://[^\s'"`<>()]+"#).expect("valid URL regex")
});
static URL_PARTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([a-z][a-z0-9+.-]*)://([^/?#]*)([^?#]*)").expect("valid URL parts regex")
});
static LOCAL_URL_HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(localhost|127\.0\.0\.1)(:\d+)?$").expect("valid local host regex")
});
// Match absolute POSIX and Windows paths. The replacement closure handles
// protocol-relative URLs separately.
static POSIX_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[\s('"`=\[>\{:;,])(/(?:[^\s'"`()<>\[\]{}:]+/)*[^\s'"`()<>\[\]{}:]*)"#)
        .expect("valid POSIX path regex")
});
static WIN_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b[A-Za-z]:\\(?:[^\s'"`()<>\\]+\\)*[^\s'"`()<>\\:]*"#)
        .expect("valid Windows path regex")
});
static IPV4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b").expect("valid IPv4 regex"));
// IPv6 including compressed forms (fe80::1, 2001:db8::1). Empty groups are
// allowed so the `::` compression matches; at least two colons are required.
static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b[0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2,7}\b").expect("valid IPv6 regex")
});
// host.example.org style names (two or more labels, a letter-only TLD). Code
// identifiers such as "foo.bar" are kept unless the last label is a known
// TLD shape.
static HOSTNAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?:com|net|org|de|io|dev|app|eu|uk|ch|at|fr|nl|it|es|info|biz|me|co|cloud|email|mail|local|lan|internal|xyz)\b",
    )
    .expect("valid hostname regex")
});
// Internationalised names, in their own script or as `xn--` labels. Ordinary
// text has no dot between two letters, so any ending counts here.
static IDN_HOSTNAME: LazyLock<Regex> = LazyLock::new(|| {
    let label = r"[\p{L}\p{M}\p{N}](?:[\p{L}\p{M}\p{N}\-]{0,62})";
    let dot = r"[.\u{3002}\u{ff0e}\u{ff61}]";
    Regex::new(&format!(
        r"(?i)(?:{label}{dot})+(?:xn--[a-z0-9\-]+|[\p{{L}}\p{{M}}]{{2,}})"
    ))
    .expect("valid international hostname regex")
});
// Long opaque runs: hex ids, base64 tokens, JWTs.
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9_\-+/=]{32,}\b").expect("valid token regex"));
// Hardening over the original implementation: auth tokens (Bearer and Basic) and
// explicit secret assignments are redacted even when short. Compound key
// names (client_secret, imap_password, FERRIPOST_DB_PASSWORD, refresh_token,
// bare token=, pwd=) are matched; the key name stays readable, only the value
// is redacted.
static AUTH_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+").expect("valid auth token regex")
});
static SECRET_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:^|[^a-z0-9])((?:[a-z0-9]+[_-])*(?:pass(?:word|wd)?|pwd|secret|api[_-]?key|token|authorization))(["']?\s*[:=]\s*)("[^"]*"|'[^']*'|\S+)"#,
    )
    .expect("valid secret assignment regex")
});
// Quoted text: often user content ("Subject …", a typed date, a folder name).
// Short identifier-like quotes ('calendar:events:get', "en") are kept.
static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(["'`“„«])([^"'`”“»\n]{1,400})(["'`”“»])"#).expect("valid quoted regex")
});
static IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.:/\-\[\]]{1,40}$").expect("valid identifier regex"));
static ERROR_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]{0,60}$").expect("valid error name regex")
});
static AT_FRAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^at\s").expect("valid frame regex"));

/// The app-relative part of a path inside the app, or `None` for any other
/// path.
pub fn app_relative_path(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let (_, relative) = normalized.rsplit_once("/src/")?;
    Some(format!("src/{relative}"))
}

fn scrub_url(url: &str) -> String {
    let Some(caps) = URL_PARTS.captures(url) else {
        return "<url>".to_owned();
    };
    let scheme = caps[1].to_lowercase();
    let host = &caps[2];
    let path = caps.get(3).map_or("", |m| m.as_str());
    // App code: file:// pages and the dev server keep their in-app location
    if scheme == "file" || LOCAL_URL_HOST.is_match(host) {
        let rel = app_relative_path(path)
            .or_else(|| (scheme != "file").then(|| path.trim_start_matches('/').to_owned()));
        return match rel {
            Some(rel) if !rel.is_empty() => format!("app/{rel}"),
            _ => "<path>".to_owned(),
        };
    }
    format!("{scheme}://<host>")
}

/// Removes personal data and secrets from one line of error text.
pub fn scrub_text(input: &str) -> String {
    let s = URL_RE.replace_all(input, |caps: &Captures| scrub_url(&caps[0]));
    let s = DISPLAY_NAME_EMAIL.replace_all(&s, "<email>");
    let s = EMAIL.replace_all(&s, "<email>");
    let s = WIN_PATH.replace_all(&s, |caps: &Captures| match app_relative_path(&caps[0]) {
        Some(rel) => format!("app/{rel}"),
        None => "<path>".to_owned(),
    });
    let s = POSIX_PATH.replace_all(&s, |caps: &Captures| {
        let whole = caps[0].to_owned();
        let lead = caps[1].to_owned();
        let path = caps[2].to_owned();
        // `//…` (protocol-relative) and a bare `/` are not user paths.
        if path.starts_with("//") || path.len() < 2 {
            return whole;
        }
        match app_relative_path(&path) {
            Some(rel) => format!("{lead}app/{rel}"),
            None => format!("{lead}<path>"),
        }
    });
    let s = IPV4.replace_all(&s, "<ip>");
    let s = IPV6.replace_all(&s, "<ip>");
    let s = IDN_HOSTNAME.replace_all(&s, |caps: &Captures| {
        let name = &caps[0];
        let is_international = !name.is_ascii()
            || name
                .split('.')
                .any(|label| label.to_ascii_lowercase().starts_with("xn--"));
        if is_international { "<host>" } else { name }.to_owned()
    });
    let s = HOSTNAME.replace_all(&s, "<host>");
    let s = TOKEN.replace_all(&s, |caps: &Captures| {
        let token = &caps[0];
        if token.bytes().any(|b| b.is_ascii_digit())
            && token.bytes().any(|b| b.is_ascii_alphabetic())
        {
            "<redacted>".to_owned()
        } else {
            token.to_owned()
        }
    });
    let s = AUTH_TOKEN.replace_all(&s, "<redacted-auth>");
    let s = SECRET_ASSIGNMENT.replace_all(&s, |caps: &Captures| {
        let value = &caps[3];
        // Already redacted by an earlier rule (e.g. AUTH_TOKEN): leave as-is.
        if value.starts_with('<') {
            return caps[0].to_owned();
        }
        format!("{}{}<redacted>", &caps[1], &caps[2])
    });
    let s = QUOTED.replace_all(&s, |caps: &Captures| {
        let inner = &caps[2];
        if IDENTIFIER.is_match(inner) || inner.starts_with('<') {
            caps[0].to_owned()
        } else {
            format!("{}…{}", &caps[1], &caps[3])
        }
    });
    s.into_owned()
}

pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        let truncated: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{truncated}…")
    } else {
        s.to_owned()
    }
}

/// Error message: scrubbed, one paragraph, bounded.
pub fn scrub_message(message: &str) -> String {
    let collapsed = message.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&scrub_text(collapsed.trim()), MAX_MESSAGE_CHARS)
}

/// Stack or component stack: the first line (the message) is dropped when
/// `drop_first` and it is not a frame; each frame is scrubbed and the list is
/// bounded.
pub fn scrub_stack(stack: Option<&str>, drop_first: bool) -> Option<String> {
    let stack = stack?;
    let lines: Vec<&str> = stack
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let frames: &[&str] = if drop_first && !lines.is_empty() && !AT_FRAME.is_match(lines[0]) {
        &lines[1..]
    } else {
        &lines
    };
    if frames.is_empty() {
        return None;
    }
    let mut kept: Vec<String> = frames
        .iter()
        .take(MAX_STACK_LINES)
        .map(|l| clip(&scrub_text(l), MAX_LINE_CHARS))
        .collect();
    if frames.len() > MAX_STACK_LINES {
        kept.push(format!("… {} more", frames.len() - MAX_STACK_LINES));
    }
    Some(kept.join("\n"))
}

/// Error class names are code, but a thrown string could be anything.
pub fn scrub_name(name: &str) -> String {
    if ERROR_NAME.is_match(name) {
        name.to_owned()
    } else {
        "Error".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_paths_keep_only_the_innermost_source_location() {
        assert_eq!(
            app_relative_path("/home/jane/src/project/crates/ferripost-app/src/main.rs"),
            Some("src/main.rs".to_owned())
        );
        assert_eq!(app_relative_path("/home/jane/downloads/message.txt"), None);
    }

    #[test]
    fn scrub_text_removes_personal_data() {
        assert_eq!(
            scrub_text("mail to jane@example.com bounced"),
            "mail to <email> bounced"
        );
        assert_eq!(
            scrub_text("GET https://user:pw@internal.example.com:8443/x?token=abc"),
            "GET https://<host>"
        );
        assert_eq!(
            scrub_text("open /Users/jane/secret.txt failed"),
            "open <path> failed"
        );
        assert_eq!(
            scrub_text("at C:\\Users\\jane\\app\\main.rs:42"),
            "at <path>:42"
        );
        assert_eq!(
            scrub_text("connect 192.168.1.20 refused"),
            "connect <ip> refused"
        );
        assert_eq!(scrub_text("host mail.example.org down"), "host <host> down");
        // Long opaque tokens with letters and digits are redacted.
        assert_eq!(
            scrub_text("key abcdefghijklmnopqrstuvwxyz012345 accepted"),
            "key <redacted> accepted"
        );
        // Hardening: auth tokens (Bearer and Basic) and secret assignments.
        assert_eq!(
            scrub_text("Authorization: Bearer abc123"),
            "Authorization: <redacted-auth>"
        );
        assert_eq!(
            scrub_text("Authorization: Basic dXNlcjpwYXNz"),
            "Authorization: <redacted-auth>"
        );
        assert_eq!(scrub_text("password: hunter2"), "password: <redacted>");
        // Quoted user content is elided; identifier-like quotes are kept.
        assert_eq!(
            scrub_text("failed on \"Betreff geometrisch\""),
            "failed on \"…\""
        );
        assert_eq!(
            scrub_text("channel 'calendar:events:get' ok"),
            "channel 'calendar:events:get' ok"
        );
        // App-internal paths keep their relative location.
        assert_eq!(
            scrub_text("at /home/jane/ferripost/src/main.rs:10"),
            "at app/src/main.rs:10"
        );
    }

    #[test]
    fn scrub_text_catches_compound_secrets_and_compressed_ipv6() {
        // Compound secret key names — key stays readable, value is redacted.
        assert_eq!(
            scrub_text("client_secret=hunter2"),
            "client_secret=<redacted>"
        );
        assert_eq!(scrub_text("imap_password=x"), "imap_password=<redacted>");
        assert_eq!(scrub_text("smtp_password=y"), "smtp_password=<redacted>");
        assert_eq!(
            scrub_text("account_password=z"),
            "account_password=<redacted>"
        );
        assert_eq!(
            scrub_text("FERRIPOST_DB_PASSWORD=secret"),
            "FERRIPOST_DB_PASSWORD=<redacted>"
        );
        assert_eq!(scrub_text("refresh_token=abc"), "refresh_token=<redacted>");
        assert_eq!(scrub_text("token=abc"), "token=<redacted>");
        assert_eq!(scrub_text("pwd=abc"), "pwd=<redacted>");
        assert_eq!(scrub_text("api_key=sk-12345"), "api_key=<redacted>");
        // Quoted secret values are also redacted.
        assert_eq!(
            scrub_text(r#"client_secret="hunter2""#),
            r#"client_secret=<redacted>"#
        );
        // Compressed IPv6 forms.
        assert_eq!(
            scrub_text("connect fe80::1 refused"),
            "connect <ip> refused"
        );
        assert_eq!(
            scrub_text("connect 2001:db8::1 refused"),
            "connect <ip> refused"
        );
        // Full IPv6 still works.
        assert_eq!(
            scrub_text("connect 2001:0db8:85a3:0000:0000:8a2e:0370:7334 refused"),
            "connect <ip> refused"
        );
        // POSIX paths after various lead characters.
        assert_eq!(
            scrub_text("see [/Users/alice/file] for details"),
            "see [<path>] for details"
        );
        assert_eq!(
            scrub_text("path: /Users/alice/file here"),
            "path: <path> here"
        );
        assert_eq!(
            scrub_text("error {/Users/alice/file} occurred"),
            "error {<path>} occurred"
        );
        // Display Name <email@host> — display name is scrubbed too.
        assert_eq!(
            scrub_text("From: Jane Example <jane@example.com>"),
            "From: <email>"
        );
        assert_eq!(
            scrub_text("Reply to Dr. Anna Schmidt <anna@example.org> please"),
            "Reply to <email> please"
        );
    }

    #[test]
    fn scrub_text_removes_international_names() {
        for (text, expected) in [
            (
                "mail to j\u{f6}rg@m\u{fc}ller.de bounced",
                "mail to <email> bounced",
            ),
            (
                "to \u{43f}\u{43e}\u{447}\u{442}\u{430}@\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.\u{440}\u{444}, retry",
                "to <email>, retry",
            ),
            ("to jane@xn--mller-kva.xn--p1ai now", "to <email> now"),
            ("to o'neil!x@example.com now", "to <email> now"),
            (
                "From: \u{d6}mer \u{c7}elik <omer@example.com>",
                "From: <email>",
            ),
            (
                "From: J\u{f6}rg M\u{fc}ller <joerg@m\u{fc}ller.de>",
                "From: <email>",
            ),
            ("From: Jan van der Berg <jan@example.com>", "From: <email>"),
            (
                "From: \u{674e}\u{5c0f}\u{9f99} <li@example.com>",
                "From: <email>",
            ),
            (
                "From: \"Anna, B\u{fc}ro 3\" <anna@example.com>",
                "From: <email>",
            ),
            (
                "Reply to \u{c5}sa \u{d6}berg <asa@example.org> please",
                "Reply to <email> please",
            ),
            ("host mail.m\u{fc}ller.de down", "host <host> down"),
            ("host xn--mller-kva.example down", "host <host> down"),
            ("host imap.xn--mller-kva.de. down", "host <host>. down"),
            (
                "host \u{4f8b}\u{3048}.\u{30c6}\u{30b9}\u{30c8} down",
                "host <host> down",
            ),
        ] {
            assert_eq!(scrub_text(text), expected);
        }
        // Ordinary words and code stay readable.
        for text in [
            "Verbindung fehlgeschlagen. \u{dc}ber 3 Versuche",
            "foo.bar failed in list.items",
            "Zeit\u{fc}berschreitung nach 2.5 s",
        ] {
            assert_eq!(scrub_text(text), text);
        }
    }

    #[test]
    fn scrub_message_and_stack_are_bounded() {
        let long = "x".repeat(1000);
        assert_eq!(scrub_message(&long).chars().count(), MAX_MESSAGE_CHARS);
        assert_eq!(scrub_message("a\n  b\t c"), "a b c");
        let stack = "Error: boom\nat first (app/src/a.rs:1)\nat second (app/src/b.rs:2)";
        assert_eq!(
            scrub_stack(Some(stack), true).as_deref(),
            Some("at first (app/src/a.rs:1)\nat second (app/src/b.rs:2)")
        );
        assert_eq!(
            scrub_stack(Some(stack), false).as_deref(),
            Some("Error: boom\nat first (app/src/a.rs:1)\nat second (app/src/b.rs:2)")
        );
        assert_eq!(scrub_stack(None, true), None);
        assert_eq!(scrub_stack(Some(""), true), None);
        let many = (0..30)
            .map(|i| format!("at f{i} (app/src/x.rs:{i})"))
            .collect::<Vec<_>>()
            .join("\n");
        let scrubbed = scrub_stack(Some(&many), false).expect("stack");
        assert_eq!(scrubbed.lines().count(), MAX_STACK_LINES + 1);
        assert!(scrubbed.ends_with("… 6 more"));
        assert_eq!(scrub_name("TypeError"), "TypeError");
        assert_eq!(scrub_name("<img src=x onerror=alert(1)>"), "Error");
    }
}
