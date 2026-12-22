//! The individual checks behind the local spam and phishing scores.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use ferripost_core::{
    count_invisible_chars, find_mixed_script_words, has_bidi_controls, link_host_mismatch,
};
use regex::Regex;
use url::{Host, Url};

use super::data::{
    CONFIDENTIAL_PAYMENT, DANGEROUS_EXT, DOUBLE_EXT, EXECUTIVE_TITLE, FREEMAIL, HTML_EXT,
    MACRO_EXT, SENSITIVE_REQUEST_PHRASES, SHORTENERS, SPAM_PHRASES, URGENCY_PHRASES, cap,
};
use super::domains::{
    base_domain, brand_in_name, domain_of_addr, is_homoglyph_host, is_official, is_trusted,
    lookalike_brand, same_domain, unicode_host,
};
use super::{AuthResult, MailSignals, ThreatInput, ThreatSignalKind as Kind};

const MAX_LINKS: usize = 300;
const MAX_LINK_TEXT: usize = 2_000;

fn re(source: &str) -> Regex {
    Regex::new(source).expect("static pattern")
}

static DOMAIN_IN_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(?:[a-z0-9][a-z0-9-]*\.)+[a-z]{2,}\b"));
static HREF: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)\shref\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#));
static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]*>"));
static BARE_URL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\bhttps?://[^\s<>"')\]]+"#));
static SCRIPT_URL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*(?:javascript|vbscript|data):"));
static FORM: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)<form\b|<input\b[^>]*type\s*=\s*["']?password"#));
static PILED_MARKS: LazyLock<Regex> = LazyLock::new(|| re(r"[!?]{3,}|[$€£]{2,}"));
static IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<img\b"));
static HIDDEN: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)font-size\s*:\s*0(?:px|pt|em)?\s*[;"']|visibility\s*:\s*hidden"#));
static INVISIBLE_ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)&#820[345];|&#8288;|&#65279;|&#x200[bcd];|&#x2060;|&#xfeff;|&zwn?j;")
});

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn decode_attribute(raw: &str) -> String {
    raw.replace("&amp;", "&")
}

/// Text and target of every link in the HTML (index scan, no DOM).
pub fn extract_links(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    each_link(html, |text, href| {
        out.push((link_text(text, " "), href));
        out.len() < MAX_LINKS
    });
    out
}

/// The texts of all links whose target `leads_there`, however many links the
/// mail has.
pub fn link_texts(html: &str, leads_there: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    each_link(html, |text, href| {
        if leads_there(&href) {
            // As a browser joins it: tags leave no gap to hide behind.
            out.push(link_text(text, ""));
        }
        true
    });
    out
}

/// The words inside of a link, with `gap` in place of each tag.
fn link_text(inner: &str, gap: &str) -> String {
    let text = TAG.replace_all(inner, gap).replace("&nbsp;", " ");
    decode_attribute(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Calls `visit` with the inner HTML and the target of each link, until it returns
/// `false`.
fn each_link(html: &str, mut visit: impl FnMut(&str, String) -> bool) {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    loop {
        let Some(open) = lower[pos..].find("<a").map(|at| at + pos) else {
            break;
        };
        // Real anchor tags only, not `<abbr>` or `<article>`.
        let after = lower.as_bytes().get(open + 2);
        if after.is_some_and(|b| !b.is_ascii_whitespace() && *b != b'/' && *b != b'>') {
            pos = open + 2;
            continue;
        }
        let Some(tag_end) = lower[open..].find('>').map(|at| at + open) else {
            break;
        };
        let close = lower[tag_end..].find("</a").map(|at| at + tag_end);
        pos = close.map_or(html.len(), |at| at + 3);
        let Some(found) = HREF.captures(&html[open..tag_end]) else {
            continue;
        };
        let raw = (1..=3)
            .find_map(|group| found.get(group))
            .map_or("", |m| m.as_str());
        let href = decode_attribute(raw.trim());
        let inner = match close {
            Some(close) => &html[tag_end + 1..close],
            None => cap(&html[tag_end + 1..], MAX_LINK_TEXT),
        };
        if !visit(inner, href) {
            break;
        }
    }
}

fn count_matches(text: &str, patterns: &[Regex]) -> usize {
    patterns.iter().filter(|p| p.is_match(text)).count()
}

pub(super) fn analyze_sender(input: &ThreatInput, out: &mut MailSignals) {
    let Some(from) = input.sender_address.as_deref().and_then(domain_of_addr) else {
        return;
    };
    let reply_target = input
        .reply_to
        .iter()
        .filter_map(|address| domain_of_addr(address))
        .find(|domain| !same_domain(domain, &from) && !is_trusted(domain));
    let trusted = is_trusted(&from);
    let name = input.sender_name.as_deref().unwrap_or("");

    if !trusted
        && let Some(other) = DOMAIN_IN_NAME
            .find_iter(name)
            .map(|m| m.as_str().to_lowercase())
            .find(|domain| !same_domain(domain, &from))
    {
        out.add(
            Kind::DisplayNameDomain,
            1,
            (2, 1),
            format!(
                "The display name mentions \"{other}\", but the real sender address belongs to {from}"
            ),
        );
    }
    if let Some(other) = reply_target {
        out.add(
            Kind::ReplyToDiffers,
            1,
            (1, 0),
            format!("Replies go to {other}, but the sender is {from}"),
        );
    }
    if trusted {
        return;
    }

    let homoglyph = is_homoglyph_host(&from);
    let lookalike = if homoglyph {
        None
    } else {
        lookalike_brand(&from)
    };
    if homoglyph {
        out.add(
            Kind::HomoglyphSender,
            1,
            (4, 2),
            format!(
                "The sender domain {} contains look-alike characters from another alphabet (e.g. Cyrillic) that resemble Latin letters",
                unicode_host(&from)
            ),
        );
    }
    if let Some(brand) = lookalike {
        out.add(
            Kind::LookalikeSender,
            1,
            (4, 1),
            format!("The sender domain {from} imitates \"{brand}\" with swapped characters"),
        );
    }

    let freemail = FREEMAIL.contains(&base_domain(&from).as_str());
    if let Some(brand) = brand_in_name(name).filter(|brand| !is_official(brand, &from)) {
        if freemail {
            out.add(
                Kind::BrandFreemail,
                1,
                (3, 1),
                format!(
                    "The display name claims to be \"{brand}\", but the email comes from a free email address ({from})"
                ),
            );
        } else if !homoglyph && lookalike.is_none() {
            out.add(
                Kind::BrandOtherDomain,
                1,
                (2, 0),
                format!(
                    "The display name claims to be \"{brand}\", but the email comes from {from}, which is not one of its known domains"
                ),
            );
        }
    }
    if freemail && EXECUTIVE_TITLE.is_match(name) {
        out.add(
            Kind::ExecutiveFreemail,
            1,
            (3, 0),
            format!(
                "The display name carries an executive title, but the email comes from a free email address ({from})"
            ),
        );
    }
}

pub(super) fn analyze_auth(input: &ThreatInput, out: &mut MailSignals) {
    if input.dmarc == AuthResult::Fail {
        out.add(
            Kind::DmarcFail,
            1,
            (3, 2),
            "DMARC check failed: the sender domain did not authorise this email".to_owned(),
        );
    } else if matches!(input.spf, AuthResult::Fail | AuthResult::Softfail)
        || input.dkim == AuthResult::Fail
    {
        out.add(
            Kind::AuthFail,
            1,
            (1, 1),
            "SPF or DKIM check of the sender failed".to_owned(),
        );
    }
    if input.server_spam_flag {
        out.add(
            Kind::ServerSpam,
            1,
            (0, 4),
            "The mail server marked this email as spam".to_owned(),
        );
    }
}

/// HTML source as text in which invisible characters written as entities are
/// visible to the check.
fn html_with_invisible(html: &str) -> String {
    let decoded = INVISIBLE_ENTITY.replace_all(html, "\u{200b}");
    TAG.replace_all(&decoded, "").into_owned()
}

pub(super) fn analyze_script_tricks(
    input: &ThreatInput,
    html: &str,
    text: &str,
    out: &mut MailSignals,
) {
    let name = input.sender_name.as_deref().unwrap_or("");
    let header = format!("{name} {}", input.subject);
    let mixed: BTreeSet<String> = find_mixed_script_words(&header, 5)
        .into_iter()
        .chain(find_mixed_script_words(text, 10))
        .collect();
    if !mixed.is_empty() {
        out.add(
            Kind::MixedScript,
            mixed.len(),
            (2, 2),
            format!(
                "{} Latin with Cyrillic/Greek letters (deception or filter evasion)",
                plural(mixed.len(), "word mixes", "words mix")
            ),
        );
    }
    // Newsletters pad their preview text with invisible characters between
    // spaces, so in the body only those inside words count.
    let in_body = if text.is_empty() {
        count_invisible_chars(&html_with_invisible(html), true)
    } else {
        count_invisible_chars(text, true)
    };
    if count_invisible_chars(&header, false) > 0 || in_body >= 2 {
        out.add(
            Kind::InvisibleChars,
            1,
            (1, 2),
            "Invisible characters (zero-width spaces) between letters, typically used to evade spam filters"
                .to_owned(),
        );
    }
    if has_bidi_controls(&header) || input.attachment_names.iter().any(|n| has_bidi_controls(n)) {
        out.add(
            Kind::BidiControl,
            1,
            (3, 1),
            "Text-direction control characters in subject, name or file name (e.g. hiding \".exe\")"
                .to_owned(),
        );
    }
}

/// Checks every link. Returns whether the message has any.
pub(super) fn analyze_links(html: &str, text: &str, out: &mut MailSignals) -> bool {
    let anchors = extract_links(html);
    let targets: Vec<&str> = if anchors.is_empty() {
        BARE_URL
            .find_iter(text)
            .take(MAX_LINKS)
            .map(|m| m.as_str())
            .collect()
    } else {
        anchors.iter().map(|(_, href)| href.as_str()).collect()
    };
    let mismatches = anchors
        .iter()
        .filter(|(text, href)| {
            link_host_mismatch(text, href).is_some_and(|(shown, actual)| {
                !same_domain(&shown, &actual) && !is_trusted(&actual)
            })
        })
        .count();

    let (mut ip, mut punycode, mut homoglyph, mut lookalike) = (0, 0, 0, 0);
    let (mut userinfo, mut script, mut shortener) = (0, 0, 0);
    for href in &targets {
        if SCRIPT_URL.is_match(href) {
            script += 1;
            continue;
        }
        let Ok(url) = Url::parse(href) else { continue };
        let Some(host) = url.host_str().map(str::to_lowercase) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || is_trusted(&host) {
            continue;
        }
        if !url.username().is_empty() {
            userinfo += 1;
        }
        if !matches!(url.host(), Some(Host::Domain(_))) {
            ip += 1;
        }
        // One link, one deception: a look-alike is not counted as punycode too.
        if is_homoglyph_host(&host) {
            homoglyph += 1;
        } else if lookalike_brand(&host).is_some() {
            lookalike += 1;
        } else if host.split('.').any(|label| label.starts_with("xn--")) {
            punycode += 1;
        }
        if SHORTENERS.contains(&host.strip_prefix("www.").unwrap_or(&host)) {
            shortener += 1;
        }
    }

    let leads = |n| plural(n, "link leads", "links lead");
    let found = [
        (
            Kind::LinkMismatch,
            mismatches,
            (3, 1),
            format!(
                "{}: the visible link text shows a different host than the actual target",
                plural(mismatches, "link", "links")
            ),
        ),
        (
            Kind::HomoglyphLink,
            homoglyph,
            (4, 1),
            format!(
                "{} to a domain with look-alike characters from another alphabet",
                leads(homoglyph)
            ),
        ),
        (
            Kind::LookalikeLink,
            lookalike,
            (3, 1),
            format!(
                "{} to a domain imitating a well-known brand with swapped characters",
                leads(lookalike)
            ),
        ),
        (
            Kind::IpLink,
            ip,
            (2, 1),
            format!("{} to a raw IP address", leads(ip)),
        ),
        (
            Kind::PunycodeLink,
            punycode,
            (1, 0),
            format!(
                "{} a punycode domain (xn--)",
                plural(punycode, "link uses", "links use")
            ),
        ),
        (
            Kind::UserinfoLink,
            userinfo,
            (3, 0),
            format!(
                "{} the real target behind an \"@\" (https://bank.example@other.example)",
                plural(userinfo, "link hides", "links hide")
            ),
        ),
        (
            Kind::ScriptLink,
            script,
            (3, 0),
            format!(
                "{} script or data URLs",
                plural(script, "link contains", "links contain")
            ),
        ),
        (
            Kind::ShortenerLink,
            shortener,
            (1, 1),
            format!(
                "{} a URL shortener that hides the target",
                plural(shortener, "link uses", "links use")
            ),
        ),
    ];
    for (kind, count, weights, line) in found {
        if count > 0 {
            out.add(kind, count, weights, line);
        }
    }
    !targets.is_empty()
}

pub(super) fn analyze_forms_and_pressure(
    html: &str,
    subject: &str,
    text: &str,
    has_links: bool,
    out: &mut MailSignals,
) {
    if FORM.is_match(html) {
        out.add(
            Kind::CredentialForm,
            1,
            (3, 0),
            "The email contains an input form (possible request for credentials)".to_owned(),
        );
    }
    let all = format!("{subject}\n{text}");
    let urgency = count_matches(&all, &URGENCY_PHRASES);
    if urgency > 0 && has_links {
        out.add(
            Kind::UrgencyLanguage,
            1,
            (if urgency >= 2 { 2 } else { 1 }, 0),
            "Typical pressure phrases (account locked, confirm your data, deadline in hours) together with links"
                .to_owned(),
        );
    }
    if count_matches(&all, &SENSITIVE_REQUEST_PHRASES) > 0 {
        out.add(
            Kind::SensitiveRequest,
            1,
            (2, 1),
            "Asks for bank details, card data, credentials or a fee".to_owned(),
        );
    }
    if CONFIDENTIAL_PAYMENT.is_match(&all) {
        out.add(
            Kind::ConfidentialPayment,
            1,
            (2, 0),
            "Asks for a payment or transfer to be handled confidentially (typical of CEO fraud)"
                .to_owned(),
        );
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(super) fn analyze_attachments(names: &[String], out: &mut MailSignals) {
    let (mut dangerous, mut macros, mut html, mut double) = (0, 0, 0, 0);
    for name in names {
        let clean: String = name
            .trim()
            .chars()
            .filter(|c| !is_bidi_control(*c))
            .collect();
        let runs = DANGEROUS_EXT.is_match(&clean);
        let opens = HTML_EXT.is_match(&clean);
        if runs {
            dangerous += 1;
        } else if MACRO_EXT.is_match(&clean) {
            macros += 1;
        } else if opens {
            html += 1;
        }
        if (runs || opens) && DOUBLE_EXT.is_match(&clean) {
            double += 1;
        }
    }
    let are = |n| plural(n, "attachment is", "attachments are");
    let found = [
        (
            Kind::DangerousAttachment,
            dangerous,
            (3, 1),
            format!(
                "{} executable (program, script or disk image)",
                are(dangerous)
            ),
        ),
        (
            Kind::MacroAttachment,
            macros,
            (2, 0),
            format!(
                "{} Office macros",
                plural(macros, "attachment contains", "attachments contain")
            ),
        ),
        (
            Kind::HtmlAttachment,
            html,
            (2, 0),
            format!(
                "{} an HTML/SVG file (a common way to deliver fake login pages)",
                are(html)
            ),
        ),
        (
            Kind::DoubleExtension,
            double,
            (2, 0),
            format!(
                "{} disguised with a double extension (e.g. \"invoice.pdf.exe\")",
                are(double)
            ),
        ),
    ];
    for (kind, count, weights, line) in found {
        if count > 0 {
            out.add(kind, count, weights, line);
        }
    }
}

/// Subject in capitals, or with piled-up `!!!` or `$$$`.
fn is_shouting(subject: &str) -> bool {
    let letters = subject.chars().filter(|c| c.is_alphabetic()).count();
    let upper = subject.chars().filter(|c| c.is_uppercase()).count();
    (letters >= 8 && upper * 10 >= letters * 7) || PILED_MARKS.is_match(subject)
}

pub(super) fn analyze_spam_patterns(html: &str, subject: &str, text: &str, out: &mut MailSignals) {
    let phrases = count_matches(&format!("{subject}\n{text}"), &SPAM_PHRASES);
    if phrases > 0 {
        out.add(
            Kind::SpamPhrases,
            phrases,
            (0, phrases.min(3) as u32),
            format!(
                "{} (prizes, crypto returns, inheritance …)",
                plural(phrases, "typical spam phrase", "typical spam phrases")
            ),
        );
    }
    if is_shouting(subject) {
        out.add(
            Kind::ShoutingSubject,
            1,
            (0, 1),
            "Subject in capitals or with piled-up !!!/$$$".to_owned(),
        );
    }
    let readable: usize = text.split_whitespace().map(|w| w.chars().count() + 1).sum();
    if IMAGE.is_match(html) && readable < 120 {
        out.add(
            Kind::ImageOnly,
            1,
            (0, 1),
            "The email consists almost entirely of images (text unreadable for filters)".to_owned(),
        );
    }
    if HIDDEN.find_iter(html).take(5).count() >= 5 {
        out.add(
            Kind::HiddenText,
            1,
            (0, 1),
            "Lots of hidden text in the HTML (filter evasion)".to_owned(),
        );
    }
}
