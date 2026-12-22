//! How the user writes: learned on this device from sent mail, without a model.

use std::sync::LazyLock;

use ferripost_core::is_ai_dispatch_allowed;
use ferripost_core::{AiPolicy, ProtectedMailClass, TargetLocality};
use ferripost_db::repos::{self, get_setting};
use ferripost_db::{DbError, DbHandle};
use regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::untrusted::sanitize_untrusted;

/// Sent mails the profile is learned from.
const PROFILE_SAMPLES: i64 = 50;
/// Shorter mails say nothing about the style.
const MIN_SAMPLE_CHARS: i64 = 40;

/// Whether the user and a contact are on first-name terms (German).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Formality {
    Du,
    Sie,
}

impl Formality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Du => "du",
            Self::Sie => "Sie",
        }
    }
}

/// The writing style of one account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleProfile {
    pub languages: Vec<String>,
    pub formality: String,
    pub greetings: Vec<String>,
    pub closings: Vec<String>,
    pub style_notes: Vec<String>,
}

/// Which mail may go into a prompt.
#[derive(Clone, Copy)]
pub(super) struct MailAccess {
    /// Encrypted and signed mail may be used as well.
    pub(super) protected: bool,
}

impl MailAccess {
    pub(super) fn new(policy: AiPolicy, target: TargetLocality) -> Self {
        Self {
            protected: is_ai_dispatch_allowed(policy, ProtectedMailClass::Encrypted, target),
        }
    }
}

/// Text without the quoted history below it, so that other people's words do
/// not count as the author's.
pub(super) fn strip_quoted(text: &str) -> String {
    static QUOTE_INTRO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^(Am|On) .{5,120}(schrieb|wrote)").expect("quote pattern")
    });
    let head = QUOTE_INTRO
        .find(text)
        .map_or(text, |intro| &text[..intro.start()]);
    head.lines()
        .filter(|line| !line.trim_start().starts_with('>'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Texts of the user's sent mail, newest first; with `recipient` only mail to
/// that address.
fn sent_texts(
    conn: &Connection,
    account_id: i64,
    recipient: Option<&str>,
    access: MailAccess,
    limit: i64,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT substr(b.text_plain, 1, 4000) FROM messages m
         JOIN folders f ON f.id = m.folder_id
         JOIN message_bodies b ON b.message_id = m.id
         WHERE m.account_id = ?1 AND f.special_use = '\\Sent' AND length(b.text_plain) > ?2
           AND (?3 IS NULL OR instr(lower(m.to_json), ?3) > 0)
           AND (?4 OR NOT EXISTS (SELECT 1 FROM message_security s
                                   WHERE s.message_id = m.id
                                     AND (s.encrypted = 1 OR s.signature <> 'none')))
         ORDER BY m.date DESC LIMIT ?5",
    )?;
    let recipient = recipient.map(|address| format!("\"{}\"", address.to_lowercase()));
    let minimum = if recipient.is_some() {
        0
    } else {
        MIN_SAMPLE_CHARS
    };
    stmt.query_map(
        params![account_id, minimum, recipient, access.protected, limit],
        |row| row.get::<_, String>(0),
    )?
    .collect()
}

/// Three earlier mails of the user, first those to the same person.
pub(super) fn style_examples(
    conn: &Connection,
    account_id: i64,
    recipient: Option<&str>,
    access: MailAccess,
) -> rusqlite::Result<Vec<String>> {
    let mut texts = match recipient {
        Some(_) => sent_texts(conn, account_id, recipient, access, 3)?,
        None => Vec::new(),
    };
    for text in sent_texts(conn, account_id, None, access, 6)? {
        if texts.len() < 3 && !texts.contains(&text) {
            texts.push(text);
        }
    }
    Ok(texts
        .iter()
        .map(|text| {
            sanitize_untrusted(&strip_quoted(text), 800)
                .trim()
                .to_owned()
        })
        .filter(|text| !text.is_empty())
        .collect())
}

/// Recent mail of the user to one person, without quotes.
pub(super) fn texts_to(
    conn: &Connection,
    account_id: i64,
    recipient: &str,
    access: MailAccess,
) -> rusqlite::Result<Vec<String>> {
    let texts = sent_texts(conn, account_id, Some(recipient), access, 5)?;
    Ok(texts.iter().map(|text| strip_quoted(text)).collect())
}

/// The salutation and sign-off the user last used with a contact.
pub(super) fn contact_style(texts: &[String]) -> (Option<String>, Option<String>) {
    for text in texts.iter().take(3) {
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.len() < 2 || lines[0].chars().count() > 60 {
            continue;
        }
        let closing: Vec<&str> = lines[lines.len().saturating_sub(3).max(1)..]
            .iter()
            .copied()
            .filter(|line| line.chars().count() <= 40)
            .collect();
        let closing = (!closing.is_empty()).then(|| closing.join(" "));
        return (Some(lines[0].to_owned()), closing);
    }
    (None, None)
}

/// Finds out from German mail whether it says du or Sie. "Sie" at the start of
/// a sentence can mean "she" and does not count. A tie goes to Sie, the less
/// harmful mistake.
pub fn detect_formality<S: AsRef<str>>(texts: &[S]) -> Option<Formality> {
    static SIE: LazyLock<[(Regex, usize); 3]> = LazyLock::new(|| {
        [
            (r"\b(Ihnen|Ihrem|Ihren|Ihrer)\b", 1),
            (r"(?i)sehr geehrte", 2),
            (r"[a-zäöüß,;:]\sSie\b", 1),
        ]
        .map(|(pattern, weight)| (Regex::new(pattern).expect("Sie pattern"), weight))
    });
    static DU: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            r"\b[Dd](ich|ir|ein|eine|einem|einen|einer)\b",
            r"[a-zäöüß,;:]\s[Dd]u\b",
        ]
        .map(|pattern| Regex::new(pattern).expect("du pattern"))
    });
    let (mut sie, mut du) = (0, 0);
    for text in texts {
        let text = text.as_ref();
        sie += SIE
            .iter()
            .map(|(pattern, weight)| pattern.find_iter(text).count() * weight)
            .sum::<usize>();
        du += DU
            .iter()
            .map(|pattern| pattern.find_iter(text).count())
            .sum::<usize>();
    }
    match (sie, du) {
        (0, 0) => None,
        _ if sie >= du => Some(Formality::Sie),
        _ => Some(Formality::Du),
    }
}

/// The stored profile of an account.
pub fn stored_profile(conn: &Connection, account_id: i64) -> Option<StyleProfile> {
    let raw = match get_setting(conn, &format!("ai.styleProfile.{account_id}")) {
        Ok(Some(raw)) => raw,
        _ => get_setting(conn, "ai.styleProfile").ok()??,
    };
    serde_json::from_str(&raw).ok()
}

/// Learns the profile of an account and stores it. Returns how many sent mails
/// it is based on, or `None` when there are none or the account uses no AI.
pub fn learn_profile(db: &DbHandle, account_id: i64) -> Result<Option<usize>, DbError> {
    let plain = MailAccess { protected: false };
    let (allowed, texts) = db.read_err::<_, DbError>(|conn| {
        Ok((
            ai_enabled(conn, account_id)?,
            sent_texts(conn, account_id, None, plain, PROFILE_SAMPLES)?,
        ))
    })?;
    let samples: Vec<String> = texts
        .iter()
        .map(|text| strip_quoted(text))
        .filter(|text| text.split_whitespace().count() >= 5)
        .collect();
    if !allowed || samples.is_empty() {
        return Ok(None);
    }
    let count = samples.len();
    let profile = serde_json::to_string(&profile_of(&samples))?;
    let now = chrono::Local::now().timestamp_millis();
    let meta = serde_json::json!({"replies": count, "updatedAt": now}).to_string();
    db.write_err::<_, DbError>(|tx| {
        // The user may have turned AI off for the account meanwhile.
        if !ai_enabled(tx, account_id)? {
            return Ok(None);
        }
        repos::set_setting(tx, &format!("ai.styleProfile.{account_id}"), &profile)?;
        repos::set_setting(tx, &format!("ai.styleMeta.{account_id}"), &meta)?;
        Ok(Some(count))
    })
}

fn ai_enabled(conn: &Connection, account_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE id = ?1 AND ai_enabled = 1)",
        [account_id],
        |row| row.get(0),
    )
}

/// Phrases that open a line in at least a third of the samples.
fn common_phrases(samples: &[String], phrases: &[&str]) -> Vec<String> {
    let opens = |line: &str, phrase: &str| {
        line.trim()
            .strip_prefix(phrase)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ',', '!']))
    };
    phrases
        .iter()
        .filter(|phrase| {
            let count = samples
                .iter()
                .filter(|sample| sample.lines().any(|line| opens(line, phrase)))
                .count();
            count * 3 >= samples.len()
        })
        .map(|phrase| (*phrase).to_owned())
        .collect()
}

fn profile_of(samples: &[String]) -> StyleProfile {
    let greetings = common_phrases(
        samples,
        &[
            "Hallo",
            "Hi",
            "Hello",
            "Dear",
            "Guten Tag",
            "Sehr geehrte",
            "Liebe",
            "Lieber",
            "Hey",
        ],
    );
    let closings = common_phrases(
        samples,
        &[
            "Viele Grüße",
            "Beste Grüße",
            "Liebe Grüße",
            "Mit freundlichen Grüßen",
            "Best regards",
            "Kind regards",
            "Thanks",
            "Best",
            "Cheers",
        ],
    );
    let has = |list: &[String], words: &[&str]| list.iter().any(|w| words.contains(&w.as_str()));
    let formality = detect_formality(samples);
    let mut languages = Vec::new();
    if formality.is_some() || has(&greetings, &["Hallo", "Guten Tag", "Liebe", "Lieber"]) {
        languages.push("de".to_owned());
    }
    if has(&greetings, &["Hello", "Dear"])
        || has(
            &closings,
            &["Best regards", "Kind regards", "Thanks", "Cheers"],
        )
    {
        languages.push("en".to_owned());
    }
    let words = |text: &String| text.split_whitespace().count();
    let average = samples.iter().map(words).sum::<usize>() / samples.len().max(1);
    let sentences: usize = samples
        .iter()
        .map(|text| {
            text.split(['.', '!', '?'])
                .filter(|s| s.trim().len() > 1)
                .count()
        })
        .sum();
    let per_sentence = samples.iter().map(words).sum::<usize>() / sentences.max(1);
    let mut style_notes = vec![
        format!("Average reply length: {average} words."),
        format!("Average sentence length: {per_sentence} words."),
    ];
    let with = |test: &dyn Fn(char) -> bool| {
        let count = samples.iter().filter(|text| text.contains(test)).count();
        count * 3 >= samples.len()
    };
    if with(&|c| ('\u{1F300}'..='\u{1FAFF}').contains(&c)) {
        style_notes.push("Uses emojis.".to_owned());
    }
    if with(&|c| c == '!') {
        style_notes.push("Uses exclamation marks.".to_owned());
    }
    StyleProfile {
        languages,
        formality: formality.map_or("unknown", Formality::as_str).to_owned(),
        greetings,
        closings,
        style_notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formality_ignores_ambiguous_words() {
        let detect = |text: &str| detect_formality(&[text]);
        assert_eq!(detect("Hallo Anna, wie geht es dir?"), Some(Formality::Du));
        assert_eq!(detect("Könnten Sie mir helfen?"), Some(Formality::Sie));
        assert_eq!(
            detect("Sehr geehrte Frau Müller, Ihre Anfrage"),
            Some(Formality::Sie)
        );
        // "She is coming" and "the one" are no address.
        assert_eq!(detect("Sie kommt morgen. Das ist eine gute Idee."), None);
        assert_eq!(
            detect("Hast du Zeit? Ich rufe Sie an."),
            Some(Formality::Sie)
        );
        assert_eq!(detect("See you tomorrow"), None);
    }

    #[test]
    fn quoted_history_is_cut() {
        let text = "Passt mir.\n> alt\nGruß\n\nAm 3. Mai 2026 um 10:00 schrieb Anna:\n> Wann?";
        assert_eq!(strip_quoted(text), "Passt mir.\nGruß\n");
    }

    #[test]
    fn a_contact_keeps_the_usual_salutation() {
        let texts = vec![
            "Moin Jan,\n\nklar, machen wir so und danach sehen wir weiter, ob es passt.\n\nLG\nTim"
                .to_owned(),
        ];
        let (salutation, closing) = contact_style(&texts);
        assert_eq!(salutation.as_deref(), Some("Moin Jan,"));
        assert_eq!(closing.as_deref(), Some("LG Tim"));
        assert_eq!(contact_style(&["ok".to_owned()]), (None, None));
    }

    #[test]
    fn the_profile_holds_no_names_from_the_mails() {
        let sample = "Hallo Beispielname,\nwie geht es dir heute?\nViele Grüße\nBeispielname";
        let profile = profile_of(&[sample.to_owned()]);
        assert_eq!(profile.formality, "du");
        assert_eq!(profile.greetings, ["Hallo"]);
        assert_eq!(profile.closings, ["Viele Grüße"]);
        assert_eq!(profile.languages, ["de"]);
        let stored = serde_json::to_string(&profile).expect("json");
        assert!(!stored.contains("Beispielname"));
    }
}
