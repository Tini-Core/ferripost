//! What a search asks for: free words, and conditions such as `from:anna`,
//! `"exact words"`, `-newsletter`, `has:attachment` or `after:2025-03`.

use chrono::{Local, NaiveDate, TimeZone};

use crate::query::{fold_for_search, query_terms};

/// Longest value of one condition.
const MAX_VALUE_CHARS: usize = 200;
const MAX_CONDITIONS: usize = 16;

/// The part of a mail that a condition looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Anywhere,
    Sender,
    Recipients,
    Subject,
}

impl Field {
    /// The column filter of a full-text query.
    pub(crate) fn column(self) -> &'static str {
        match self {
            Self::Anywhere => "",
            Self::Sender => "sender : ",
            Self::Recipients => "recipients : ",
            Self::Subject => "subject : ",
        }
    }
}

/// Words that a mail must have, or must not have, in one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Condition {
    pub field: Field,
    /// Folded like the index.
    pub text: String,
    /// Written in quotes: the last word is complete.
    pub quoted: bool,
}

/// Conditions that do not concern the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MailFilter {
    /// Not older than this moment, in milliseconds.
    pub after: Option<i64>,
    /// Older than this moment, in milliseconds.
    pub before: Option<i64>,
    pub attachment: bool,
}

/// A parsed question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Request {
    /// Free words without filler, folded.
    pub words: Vec<String>,
    pub required: Vec<Condition>,
    pub excluded: Vec<Condition>,
    pub filter: MailFilter,
}

impl Request {
    /// With a condition, only mail that meets it is an answer. Similar names
    /// and similar meaning do not count then.
    pub(crate) fn is_precise(&self) -> bool {
        !self.required.is_empty()
            || !self.excluded.is_empty()
            || self.filter != MailFilter::default()
    }

    pub(crate) fn parse(text: &str) -> Self {
        let mut request = Self::default();
        let mut free = String::new();
        for part in parts(text) {
            if !request.take(&part) {
                free.push_str(part.source);
                free.push(' ');
            }
        }
        for word in query_terms(&free) {
            let word = fold_for_search(&word);
            if !request.words.contains(&word) {
                request.words.push(word);
            }
        }
        // "-word" alone excludes everything else from nothing.
        let nothing_asked = request.words.is_empty()
            && request.required.is_empty()
            && request.filter == MailFilter::default();
        if nothing_asked {
            let excluded = std::mem::take(&mut request.excluded);
            request.words = excluded.into_iter().map(|part| part.text).collect();
        }
        request
    }

    /// Adds a condition. False when the part is ordinary text.
    fn take(&mut self, part: &Part<'_>) -> bool {
        let value: String = part.value.chars().take(MAX_VALUE_CHARS).collect();
        let field = match part.name.as_deref() {
            None if part.quoted || part.minus => Field::Anywhere,
            None => return false,
            Some("from" | "von") => Field::Sender,
            Some("to" | "an") => Field::Recipients,
            Some("subject" | "betreff") => Field::Subject,
            Some("has" | "hat") => {
                let attachment = ["attachment", "attachments", "anhang", "anhänge"]
                    .contains(&value.to_lowercase().as_str());
                self.filter.attachment |= attachment;
                return attachment;
            }
            Some("after" | "nach" | "seit") => return set(&mut self.filter.after, &value),
            Some("before" | "vor") => return set(&mut self.filter.before, &value),
            Some(_) => return false,
        };
        let text = fold_for_search(value.trim());
        if !text.chars().any(char::is_alphanumeric) {
            // "from:" while the name is still being typed.
            return part.name.is_some() || part.quoted;
        }
        let conditions = if part.minus {
            &mut self.excluded
        } else {
            &mut self.required
        };
        if conditions.len() < MAX_CONDITIONS {
            conditions.push(Condition {
                field,
                text,
                quoted: part.quoted,
            });
        }
        true
    }
}

fn set(limit: &mut Option<i64>, value: &str) -> bool {
    let day = first_day(value);
    if day.is_some() {
        *limit = day;
    }
    day.is_some()
}

/// The start of a day, month or year: 2025, 2025-03, 2025-03-01 or 1.3.2025.
fn first_day(value: &str) -> Option<i64> {
    let german = value.contains('.');
    let mut numbers = value
        .split(if german { '.' } else { '-' })
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if german {
        numbers.reverse();
    }
    let (year, month, day) = match numbers[..] {
        [year] => (year, 1, 1),
        [year, month] => (year, month, 1),
        [year, month, day] => (year, month, day),
        _ => return None,
    };
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let start =
        NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?.and_hms_opt(0, 0, 0)?;
    Some(
        Local
            .from_local_datetime(&start)
            .earliest()?
            .timestamp_millis(),
    )
}

/// A piece of the question: `-name:value`, where value may stand in quotes.
struct Part<'a> {
    source: &'a str,
    minus: bool,
    name: Option<String>,
    value: &'a str,
    quoted: bool,
}

/// Splits at spaces, but not inside quotes.
fn parts(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let (minus, body) = match rest.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, rest),
        };
        let word_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let (name, value) = match body[..word_end].split_once(':') {
            Some((name, _)) if !name.is_empty() && name.chars().all(char::is_alphabetic) => {
                (Some(name.to_lowercase()), &body[name.len() + 1..])
            }
            _ => (None, body),
        };
        let quote = value
            .strip_prefix('"')
            .and_then(|inner| Some((inner, inner.find('"')?)));
        let (value, quoted, after) = match quote {
            Some((inner, end)) => (&inner[..end], true, &inner[end + 1..]),
            None => {
                let end = value.find(char::is_whitespace).unwrap_or(value.len());
                (&value[..end], false, &value[end..])
            }
        };
        parts.push(Part {
            source: &rest[..rest.len() - after.len()],
            minus,
            name,
            value,
            quoted,
        });
        rest = after.trim_start();
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn required(text: &str) -> Vec<(Field, String)> {
        let request = Request::parse(text);
        request
            .required
            .into_iter()
            .map(|condition| (condition.field, condition.text))
            .collect()
    }

    #[test]
    fn plain_text_has_no_conditions() {
        for text in [
            "Rechnung Wintergarten",
            "Re: Angebot",
            "https://example.invalid/a",
            "E-Mail um 12:30",
            "has:nothing",
            "after:lunch",
            "\"offen",
        ] {
            assert!(!Request::parse(text).is_precise(), "{text}");
        }
        let request = Request::parse("Was ist mit der Straße?");
        assert_eq!(request.words, ["strasse"]);
    }

    #[test]
    fn conditions_in_both_languages() {
        assert_eq!(
            required("von:Müller betreff:\"Neue Rechnung\" garten"),
            [
                (Field::Sender, "muller".to_owned()),
                (Field::Subject, "neue rechnung".to_owned())
            ]
        );
        assert_eq!(
            required("TO:anna@example.invalid"),
            [(Field::Recipients, "anna@example.invalid".to_owned())]
        );
        let request = Request::parse("rechnung -newsletter -from:shop hat:anhang");
        assert_eq!(request.words, ["rechnung"]);
        assert_eq!(request.excluded.len(), 2);
        assert_eq!(request.excluded[1].field, Field::Sender);
        assert!(request.filter.attachment);
    }

    #[test]
    fn days_months_and_years() {
        let start = |text: &str| Request::parse(text).filter.after;
        assert!(start("after:2025-03-01").is_some());
        assert_eq!(start("after:2025-03-01"), start("nach:1.3.2025"));
        assert_eq!(start("after:2025-03-01"), start("seit:2025-03"));
        assert!(start("after:2025") < start("after:2025-03"));
        assert_eq!(start("after:2025-13-01"), None);
        assert!(Request::parse("before:2024").filter.before.is_some());
    }

    #[test]
    fn half_typed_conditions_are_harmless() {
        assert_eq!(Request::parse("from:"), Request::default());
        assert_eq!(Request::parse("\"\""), Request::default());
        assert_eq!(Request::parse("-garten").words, ["garten"]);
        assert_eq!(Request::parse("- garten").words, ["garten"]);
    }
}
