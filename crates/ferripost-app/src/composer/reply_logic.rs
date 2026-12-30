//! Pure reply/forward recipient and body logic.
//!
//! Kept separate from [`super::send_state`] so both files stay scannable.

use std::collections::HashSet;
use std::sync::LazyLock;

use ferripost_core::{EmailAddress, Language};
use regex::Regex;

/// Reply scope (M80): just the sender or everybody.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyScope {
    Sender,
    All,
}

/// The message data the reply computation needs.
#[derive(Clone, Debug, Default)]
pub struct ReplyMessage {
    pub id: i64,
    pub from_addr: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub reply_to: Vec<String>,
    pub subject: Option<String>,
}

/// The computed reply recipients (port of `ReplyRecipients`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplyRecipients {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub reply_to_message_id: i64,
}

fn normalized(address: &str) -> String {
    address.trim().to_lowercase()
}

/// Dedupes case-insensitively, preserving order, skipping blanks and
/// excluded addresses.
fn dedupe(addresses: impl IntoIterator<Item = String>, exclude: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for address in addresses {
        let key = normalized(&address);
        if key.is_empty() || exclude.contains(&key) || seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        result.push(address.trim().to_owned());
    }
    result
}

/// Recipient computation for replies (M80). Pure function so the rules are
/// testable — the reply card calls it both for sending and for the recipient
/// row above the composer.
///
/// Rules:
/// - The reply targets the last foreign message of the thread (fallback: the
///   last message when the thread only contains own ones).
/// - TO = Reply-To header of that message; without Reply-To its From.
/// - ALL: CC = its original To/CC recipients, plus the To/CC of every own
///   message sent after it, minus all own addresses, the TO addresses and
///   duplicates (case-insensitive, order preserved).
pub fn compute_reply_recipients(
    messages: &[ReplyMessage],
    own_emails: &[String],
    scope: ReplyScope,
) -> Option<ReplyRecipients> {
    let last = messages.last()?;
    let own: HashSet<String> = own_emails
        .iter()
        .map(|e| normalized(e))
        .filter(|e| !e.is_empty())
        .collect();
    let is_own = |m: &ReplyMessage| {
        m.from_addr
            .as_deref()
            .is_some_and(|from| own.contains(&normalized(from)))
    };
    let last_foreign_index = messages.iter().rposition(|m| !is_own(m));
    let last_foreign = last_foreign_index.map_or(last, |index| &messages[index]);
    // Own messages after the one being answered: whoever the user wrote to
    // there belongs in a reply-all too.
    let own_since: &[ReplyMessage] = match last_foreign_index {
        Some(index) => &messages[index + 1..],
        None => &[],
    };

    let mut to = dedupe(
        if last_foreign.reply_to.is_empty() {
            last_foreign
                .from_addr
                .iter()
                .cloned()
                .collect::<Vec<String>>()
        } else {
            last_foreign.reply_to.clone()
        },
        &HashSet::new(),
    );
    // Degenerate case (thread only of own messages): reply to the own
    // address — as before M80.
    if to.is_empty()
        && let Some(from) = &last_foreign.from_addr
    {
        to.push(from.clone());
    }

    let to_keys: HashSet<String> = to.iter().map(|a| normalized(a)).collect();
    let cc = if scope == ReplyScope::All {
        let exclude: HashSet<String> = own.union(&to_keys).cloned().collect();
        let candidates: Vec<String> = std::iter::once(last_foreign)
            .chain(own_since.iter())
            .flat_map(|m| m.to.iter().chain(m.cc.iter()).cloned())
            .collect();
        dedupe(candidates, &exclude)
    } else {
        Vec::new()
    };

    let subject = format!(
        "Re: {}",
        strip_reply_prefix(last_foreign.subject.as_deref().unwrap_or(""))
    );
    Some(ReplyRecipients {
        to,
        cc,
        subject,
        reply_to_message_id: last.id,
    })
}

/// Strips one leading `Re:`/`Aw:` prefix (port of the reply subject rule).
fn strip_reply_prefix(subject: &str) -> String {
    static RE_PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(re|aw)\s*:\s*").expect("valid reply prefix regex"));
    RE_PREFIX.replace(subject, "").into_owned()
}

/// The message data the forward builders need.
#[derive(Clone, Debug, Default)]
pub struct ForwardMessage {
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    /// (display name, address) pairs.
    pub to: Vec<(Option<String>, String)>,
    pub cc: Vec<(Option<String>, String)>,
    /// Preformatted locale date (the caller formats it via `ferripost_core::i18n`).
    pub date_label: Option<String>,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
}

/// Strips leading `Re:`/`Aw:`/`Fwd:`/`WG:` prefixes (any number).
static SUBJECT_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*((re|aw|fwd?|wg)\s*:\s*)+").expect("valid subject prefix regex")
});

/// `"Fwd: <subject>"` — existing Re:/AW:/Fwd:/WG: prefixes are folded into one.
pub fn forward_subject(subject: Option<&str>) -> String {
    let base = SUBJECT_PREFIX
        .replace(subject.unwrap_or(""), "")
        .trim()
        .to_owned();
    format!("Fwd: {base}").trim_end().to_owned()
}

/// Very small HTML → text fallback for messages without a text part (port of
/// `htmlToPlainText`). This is a text extraction convenience, not a
/// sanitizer — untrusted HTML is never rendered from it.
pub fn html_to_plain_text(html: &str) -> String {
    static BLOCK_OPEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)<(p|div|li|tr|h[1-6]|blockquote)\b[^>]*>").expect("valid regex")
    });
    static BLOCK_CLOSE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)</(p|div|li|tr|h[1-6]|blockquote)\s*>").expect("valid regex")
    });
    static BR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("valid regex"));
    static ANY_TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid regex"));
    static ACTIVE_BLOCKS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        ["script", "style", "head"]
            .iter()
            .map(|tag| {
                Regex::new(&format!(r"(?is)<{tag}\b[^>]*>[\s\S]*?</{tag}\s*>"))
                    .expect("valid regex")
            })
            .collect()
    });
    static TRAILING_SPACES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[ \t]+\n").expect("valid regex"));
    static BLANK_RUN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\n{3,}").expect("valid regex"));

    let mut text = html.to_owned();
    for block in ACTIVE_BLOCKS.iter() {
        text = block.replace_all(&text, "").into_owned();
    }
    text = BR.replace_all(&text, "\n").into_owned();
    text = BLOCK_OPEN.replace_all(&text, "\n").into_owned();
    text = BLOCK_CLOSE.replace_all(&text, "\n").into_owned();
    text = ANY_TAG.replace_all(&text, "").into_owned();
    for (entity, replacement) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ] {
        text = text.replace(entity, replacement);
    }
    text = TRAILING_SPACES.replace_all(&text, "\n").into_owned();
    text = BLANK_RUN.replace_all(&text, "\n\n").into_owned();
    text.trim().to_owned()
}

fn person(name: Option<&str>, address: Option<&str>) -> String {
    match (name, address) {
        (Some(name), Some(address)) if name != address => format!("{name} <{address}>"),
        (_, Some(address)) => address.to_owned(),
        (Some(name), None) => name.to_owned(),
        (None, None) => String::new(),
    }
}

fn person_list(recipients: &[(Option<String>, String)]) -> String {
    recipients
        .iter()
        .map(|(name, address)| person(name.as_deref(), Some(address)))
        .collect::<Vec<String>>()
        .join(", ")
}

/// The forwarded block that goes below the user's own text: a header in the
/// common "Forwarded message" form (which Ferripost's quote splitter and other
/// clients recognise) followed by the original text.
pub fn forward_body(message: &ForwardMessage, lang: Language) -> String {
    let de = lang == Language::De;
    let mut header = vec![
        if de {
            "---------- Weitergeleitete Nachricht ----------".to_owned()
        } else {
            "---------- Forwarded message ----------".to_owned()
        },
        format!(
            "{}: {}",
            if de { "Von" } else { "From" },
            person(message.from_name.as_deref(), message.from_addr.as_deref())
        ),
    ];
    if let Some(date) = &message.date_label {
        header.push(format!("{}: {date}", if de { "Datum" } else { "Date" }));
    }
    header.push(format!(
        "{}: {}",
        if de { "Betreff" } else { "Subject" },
        message.subject.as_deref().unwrap_or("")
    ));
    if !message.to.is_empty() {
        header.push(format!(
            "{}: {}",
            if de { "An" } else { "To" },
            person_list(&message.to)
        ));
    }
    if !message.cc.is_empty() {
        header.push(format!("CC: {}", person_list(&message.cc)));
    }
    let text = match &message.body_text {
        Some(body) if !body.trim().is_empty() => body.trim().to_owned(),
        _ => match &message.body_html {
            Some(html) => html_to_plain_text(html),
            None => String::new(),
        },
    };
    format!("\n\n{}\n\n{text}", header.join("\n"))
}

/// The first line of a forwarded mail, as [`forward_body`] writes it.
fn is_forward_marker(line: &str) -> bool {
    line.starts_with("---------- ") && line.ends_with(" ----------") && line.len() < 60
}

/// The user's own words, without the mail that is forwarded below them.
pub(super) fn own_text(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if is_forward_marker(line.trim_end_matches('\n')) {
            return &text[..at];
        }
        at += line.len();
    }
    text
}

/// Everybody named in the header of the forwarded mail that `text` holds, as
/// [`forward_body`] writes it.
pub(super) fn forwarded_people(text: &str) -> Vec<String> {
    let is_person_line = |line: &&str| {
        ["Von: ", "From: ", "An: ", "To: ", "CC: "]
            .iter()
            .any(|field| line.starts_with(field))
    };
    text.lines()
        .skip_while(|line| !is_forward_marker(line))
        .take_while(|line| !line.trim().is_empty())
        .filter(is_person_line)
        .flat_map(|line| line.split(|c: char| c.is_whitespace() || "<>,;".contains(c)))
        .filter(|part| EmailAddress::parse(part).is_ok())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: i64, from: &str, to: &[&str], cc: &[&str], subject: &str) -> ReplyMessage {
        ReplyMessage {
            id,
            from_addr: Some(from.to_owned()),
            to: to.iter().map(|s| s.to_string()).collect(),
            cc: cc.iter().map(|s| s.to_string()).collect(),
            reply_to: Vec::new(),
            subject: Some(subject.to_owned()),
        }
    }

    fn own() -> Vec<String> {
        vec!["ferris@ferripost.example".to_owned()]
    }

    #[test]
    fn the_people_of_a_forwarded_mail_are_read_from_its_header() {
        let pair = |name: &str, address: &str| (Some(name.to_owned()), address.to_owned());
        let message = ForwardMessage {
            subject: Some("Ask kim@northwind.example".to_owned()),
            from_name: Some("Ben".to_owned()),
            from_addr: Some("ben@linden.example".to_owned()),
            to: vec![
                pair("Clara", "clara@linden.example"),
                (None, "ida@linden.example".to_owned()),
            ],
            cc: vec![pair("Tom", "tom@orchard.example")],
            body_text: Some("To: nobody@example.invalid".to_owned()),
            ..ForwardMessage::default()
        };
        for language in [Language::De, Language::En] {
            let text = format!("FYI{}", forward_body(&message, language));
            assert_eq!(
                forwarded_people(&text),
                [
                    "ben@linden.example",
                    "clara@linden.example",
                    "ida@linden.example",
                    "tom@orchard.example"
                ]
            );
        }
        assert!(forwarded_people("To: ben@linden.example").is_empty());
    }

    #[test]
    fn empty_thread_has_no_recipients() {
        assert_eq!(
            compute_reply_recipients(&[], &own(), ReplyScope::Sender),
            None
        );
    }

    #[test]
    fn reply_targets_last_foreign_message() {
        let messages = vec![
            msg(
                1,
                "lena@ferripost.example",
                &["ferris@ferripost.example"],
                &[],
                "Plan",
            ),
            msg(
                2,
                "ferris@ferripost.example",
                &["lena@ferripost.example"],
                &[],
                "Re: Plan",
            ),
            msg(
                3,
                "jonas@ferripost.example",
                &["ferris@ferripost.example"],
                &[],
                "Re: Plan",
            ),
        ];
        let reply =
            compute_reply_recipients(&messages, &own(), ReplyScope::Sender).expect("recipients");
        assert_eq!(reply.to, ["jonas@ferripost.example"]);
        assert!(reply.cc.is_empty());
        assert_eq!(reply.subject, "Re: Plan");
        assert_eq!(reply.reply_to_message_id, 3);
    }

    #[test]
    fn reply_all_excludes_self_and_to() {
        let messages = vec![msg(
            1,
            "lena@ferripost.example",
            &["ferris@ferripost.example", "jonas@ferripost.example"],
            &["mira@ferripost.example", "Lena@ferripost.example"],
            "Plan",
        )];
        let reply =
            compute_reply_recipients(&messages, &own(), ReplyScope::All).expect("recipients");
        assert_eq!(reply.to, ["lena@ferripost.example"]);
        // Self, the TO address and duplicates (case-insensitive) are excluded.
        assert_eq!(
            reply.cc,
            ["jonas@ferripost.example", "mira@ferripost.example"]
        );
    }

    #[test]
    fn reply_all_keeps_people_written_to_since() {
        // C1 "Offsite logistics": Jonas wrote only to the user, the user then
        // wrote to Lena; reply-all must keep Lena.
        let messages = vec![
            msg(
                1,
                "jonas@ferripost.example",
                &["ferris@ferripost.example"],
                &[],
                "Offsite",
            ),
            msg(
                2,
                "ferris@ferripost.example",
                &["lena@ferripost.example"],
                &[],
                "Re: Offsite",
            ),
        ];
        let reply =
            compute_reply_recipients(&messages, &own(), ReplyScope::All).expect("recipients");
        assert_eq!(reply.to, ["jonas@ferripost.example"]);
        assert_eq!(reply.cc, ["lena@ferripost.example"]);
    }

    #[test]
    fn reply_to_header_wins_over_from() {
        let mut message = msg(1, "lena@ferripost.example", &[], &[], "Plan");
        message.reply_to = vec!["team@ferripost.example".to_owned()];
        let reply =
            compute_reply_recipients(&[message], &own(), ReplyScope::Sender).expect("recipients");
        assert_eq!(reply.to, ["team@ferripost.example"]);
    }

    #[test]
    fn own_only_thread_replies_to_own_address() {
        let messages = vec![msg(
            1,
            "ferris@ferripost.example",
            &["lena@ferripost.example"],
            &[],
            "Notiz",
        )];
        let reply =
            compute_reply_recipients(&messages, &own(), ReplyScope::Sender).expect("recipients");
        assert_eq!(reply.to, ["ferris@ferripost.example"]);
    }

    #[test]
    fn subject_strips_one_reply_prefix() {
        let messages = vec![msg(1, "lena@ferripost.example", &[], &[], "Aw: Re: Plan")];
        let reply =
            compute_reply_recipients(&messages, &own(), ReplyScope::Sender).expect("recipients");
        assert_eq!(reply.subject, "Re: Re: Plan");
    }

    #[test]
    fn forward_subject_folds_prefixes() {
        assert_eq!(forward_subject(Some("Plan")), "Fwd: Plan");
        assert_eq!(forward_subject(Some("Re: Aw: Plan")), "Fwd: Plan");
        assert_eq!(forward_subject(Some("WG: Plan")), "Fwd: Plan");
        assert_eq!(forward_subject(None), "Fwd:");
    }

    #[test]
    fn forward_body_builds_recognizable_header() {
        let message = ForwardMessage {
            subject: Some("Plan".to_owned()),
            from_name: Some("Lena".to_owned()),
            from_addr: Some("lena@ferripost.example".to_owned()),
            to: vec![(None, "ferris@ferripost.example".to_owned())],
            cc: vec![],
            date_label: Some("5. Jan. 2026, 10:00".to_owned()),
            body_text: Some("  Hallo \n".to_owned()),
            body_html: None,
        };
        let body = forward_body(&message, Language::En);
        assert_eq!(
            body,
            "\n\n---------- Forwarded message ----------\nFrom: Lena <lena@ferripost.example>\nDate: 5. Jan. 2026, 10:00\nSubject: Plan\nTo: ferris@ferripost.example\n\nHallo"
        );
        let de = forward_body(&message, Language::De);
        assert!(de.contains("---------- Weitergeleitete Nachricht ----------"));
        assert!(de.contains("Von: Lena <lena@ferripost.example>"));
        assert!(de.contains("Betreff: Plan"));
        assert!(de.contains("An: ferris@ferripost.example"));
    }

    #[test]
    fn forward_body_falls_back_to_html_text() {
        let message = ForwardMessage {
            subject: None,
            from_addr: Some("lena@ferripost.example".to_owned()),
            body_html: Some("<p>Zeile <b>eins</b></p><p>zwei</p><script>x()</script>".to_owned()),
            ..ForwardMessage::default()
        };
        let body = forward_body(&message, Language::En);
        assert!(body.contains("Zeile eins"));
        assert!(body.contains("zwei"));
        assert!(!body.contains("x()"));
        assert!(!body.contains("<p>"));
    }

    #[test]
    fn html_to_plain_text_strips_tags_and_entities() {
        assert_eq!(
            html_to_plain_text("<p>a&nbsp;b</p><br/><div>c &amp; d</div>"),
            "a b\n\nc & d"
        );
        assert_eq!(html_to_plain_text("<script>alert(1)</script>ok"), "ok");
    }
}
