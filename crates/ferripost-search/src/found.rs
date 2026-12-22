//! What a result shows: the mail around a hit and why it matched.

use ferripost_core::SearchHit;
use ferripost_db::repos::html_to_text;
use rusqlite::{Connection, OptionalExtension};

use crate::query::{fold_for_search, query_terms};

/// Characters of the mail text under a result.
const EXCERPT_CHARS: usize = 240;
/// Text shown before the first found word.
const EXCERPT_LEAD: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundMail {
    pub message_id: i64,
    pub thread_key: String,
    pub subject: Option<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub account_name: String,
    pub special_use: Option<String>,
    pub date_ms: i64,
    /// The part of the text where the question was found.
    pub excerpt: String,
    /// More than one sign speaks for this mail.
    pub clear: bool,
}

/// Loads the mails behind `hits` in the same order.
pub fn describe_hits(
    conn: &Connection,
    question: &str,
    hits: &[SearchHit],
) -> rusqlite::Result<Vec<FoundMail>> {
    let terms: Vec<String> = query_terms(question)
        .iter()
        .map(|term| fold_for_search(term))
        .collect();
    let mut statement = conn.prepare(
        "SELECT m.thread_key, m.subject, m.from_name, m.from_addr,
                coalesce(nullif(trim(a.account_name), ''), a.email), f.special_use,
                coalesce(m.date, m.internal_date, 0), m.snippet, b.text_plain, b.html_raw,
                coalesce((SELECT group_concat(t.filename, ' ') FROM attachments t
                          WHERE t.message_id = m.id AND t.filename IS NOT NULL), '')
         FROM messages m
         JOIN accounts a ON a.id = m.account_id
         JOIN folders f ON f.id = m.folder_id
         LEFT JOIN message_bodies b ON b.message_id = m.id
         WHERE m.id = ?1",
    )?;
    let mut found = Vec::with_capacity(hits.len());
    for hit in hits {
        let mail = statement
            .query_row([hit.message.0.get()], |row| {
                let subject: Option<String> = row.get(1)?;
                let from_name: Option<String> = row.get(2)?;
                let from_addr: Option<String> = row.get(3)?;
                let snippet: Option<String> = row.get(7)?;
                let plain: Option<String> = row.get(8)?;
                let html: Option<String> = row.get(9)?;
                let attachments: String = row.get(10)?;
                let text = plain
                    .filter(|text| !text.trim().is_empty())
                    .or_else(|| html.as_deref().map(html_to_text))
                    .filter(|text| !text.trim().is_empty())
                    .or(snippet)
                    .or_else(|| subject.clone())
                    .unwrap_or_default();
                let text = format!("{text} {attachments}");
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let sender = format!(
                    "{} {}",
                    from_name.as_deref().unwrap_or_default(),
                    from_addr.as_deref().unwrap_or_default()
                );
                let heading = subject.as_deref().unwrap_or_default();
                let clear = (hit.by_words && hit.by_meaning)
                    || count_terms(heading, &terms) > 0
                    || count_terms(&sender, &terms) > 0
                    || (hit.by_words && count_terms(&text, &terms) >= 2);
                Ok(FoundMail {
                    message_id: hit.message.0.get(),
                    thread_key: row.get(0)?,
                    account_name: row.get(4)?,
                    special_use: row.get(5)?,
                    date_ms: row.get(6)?,
                    excerpt: excerpt(&text, &terms),
                    clear,
                    subject,
                    from_name,
                    from_addr,
                })
            })
            .optional()?;
        found.extend(mail);
    }
    Ok(found)
}

fn count_terms(text: &str, terms: &[String]) -> usize {
    let text = fold_for_search(text);
    terms
        .iter()
        .filter(|term| text.contains(term.as_str()))
        .count()
}

/// The text around the first found word.
fn excerpt(text: &str, terms: &[String]) -> String {
    let length = text.chars().count();
    if length <= EXCERPT_CHARS {
        return text.to_owned();
    }
    let folded = fold_for_search(text);
    let first = terms
        .iter()
        .filter_map(|term| folded.find(term.as_str()))
        .min()
        .map_or(0, |byte| folded[..byte].chars().count());
    // Folding can add letters (\u{df} becomes ss), so the place is only nearly right.
    let start = first
        .saturating_sub(EXCERPT_LEAD)
        .min(length.saturating_sub(EXCERPT_CHARS));
    let part: String = text.chars().skip(start).take(EXCERPT_CHARS).collect();
    let before = if start > 0 { "\u{2026}" } else { "" };
    let after = if start + EXCERPT_CHARS < length {
        "\u{2026}"
    } else {
        ""
    };
    format!("{before}{}{after}", part.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{seed_account, seed_folder, seed_message};
    use ferripost_test_harness::TestDb;

    fn hit(message: ferripost_core::MessageId, by_words: bool, by_meaning: bool) -> SearchHit {
        SearchHit {
            message,
            score: 1.0,
            by_words,
            by_meaning,
        }
    }

    #[test]
    fn a_result_shows_the_text_around_the_word_and_how_sure_it_is() {
        let db = TestDb::open_in_memory().expect("database");
        let conn = &db.conn;
        let account = seed_account(conn, "Private").expect("account");
        let folder = seed_folder(conn, account, "INBOX").expect("folder");
        let message = seed_message(
            conn,
            folder,
            1,
            "thread",
            "Hello",
            Some("mia@example.org"),
            Some("Mia"),
            1_000,
            "",
        )
        .expect("message");
        let body = format!(
            "{} the invoice for the garden stra\u{df}e {}",
            "one ".repeat(100),
            "two ".repeat(100)
        );
        conn.execute(
            "INSERT INTO message_bodies(message_id, text_plain) VALUES (?1, ?2)",
            rusqlite::params![message.0.get(), body],
        )
        .expect("body");

        let describe = |question: &str, hit: SearchHit| {
            describe_hits(conn, question, &[hit])
                .expect("describe")
                .remove(0)
        };
        let one_word = describe("invoice", hit(message, true, false));
        assert!(one_word.excerpt.contains("the invoice for the garden"));
        assert!(one_word.excerpt.starts_with('\u{2026}') && one_word.excerpt.ends_with('\u{2026}'));
        assert!(!one_word.clear, "one word in a long text is a weak sign");
        assert!(describe("invoice strasse", hit(message, true, false)).clear);
        assert!(describe("invoice", hit(message, true, true)).clear);
        assert!(describe("mia", hit(message, false, false)).clear);
        assert!(!describe("bill", hit(message, false, true)).clear);
        assert_eq!(one_word.account_name, "Private");
    }
}
