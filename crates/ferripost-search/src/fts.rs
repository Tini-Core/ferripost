//! Search by words, in steps from exact to loose.
//!
//! 1. Mail with all words, in the index of whole words. A word also stands for
//!    longer ones that begin with it.
//! 2. Mail that has all words together with its attached files.
//! 3. Mail with all words anywhere, also inside of longer words, in the index
//!    of three-letter pieces.
//! 4. Mail with some of the words, for questions in full sentences.
//! 5. One or two letters anywhere in the subject or the sender.
//!
//! A step runs only while the ones before it left room. A question with
//! conditions (see [`crate::operators`]) stops after step 3.

use ferripost_core::{AccountId, MessageId};
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

use crate::operators::{Condition, Field, MailFilter, Request};
use crate::query::quote_fts5;
use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;

/// With more matches than this, reading all of them takes too long. Words that
/// are this frequent say little about a mail anyway.
const BROAD: i64 = 20_000;
/// So many of the newest matches are compared then.
const BROAD_SAMPLE: usize = 5_000;
/// How much a recent date counts next to the match itself.
const RECENCY_WEIGHT: f64 = 0.4;
const RANK_DAMPING: f64 = 60.0;

/// The full-text indexes. All have the same columns, `Files` has one more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Index {
    Words,
    /// Whole words of mails with files, and of these files.
    Files,
    Parts,
}

impl Index {
    /// From exact to loose.
    const ALL: [Self; 3] = [Self::Words, Self::Files, Self::Parts];

    fn table(self) -> &'static str {
        match self {
            Self::Words => "message_words",
            Self::Files => "attachment_words",
            Self::Parts => "messages_fts",
        }
    }

    /// Whether a text of this length can be looked up.
    fn holds(self, text: &str) -> bool {
        self != Self::Parts || text.chars().count() >= 3
    }

    /// One quoted phrase. In an index of whole words, `open` also finds longer
    /// words; the index of parts does that by itself.
    fn phrase(self, text: &str, open: bool) -> String {
        let star = if open && self != Self::Parts { "*" } else { "" };
        format!("{}{star}", quote_fts5(text))
    }

    fn condition(self, condition: &Condition) -> String {
        let phrase = self.phrase(&condition.text, !condition.quoted);
        format!("{}{phrase}", condition.field.column())
    }

    /// Everything that the request demands, or `None` when this index cannot
    /// answer it.
    fn all_of(self, request: &Request) -> Option<String> {
        let words = request.words.iter().map(|word| Condition {
            field: Field::Anywhere,
            text: word.clone(),
            quoted: false,
        });
        let wanted: Vec<Condition> = request.required.iter().cloned().chain(words).collect();
        let holds = |condition: &Condition| self.holds(&condition.text);
        if wanted.is_empty() || !wanted.iter().chain(&request.excluded).all(holds) {
            return None;
        }
        let join = |conditions: &[Condition], with: &str| {
            conditions
                .iter()
                .map(|condition| self.condition(condition))
                .collect::<Vec<_>>()
                .join(with)
        };
        let wanted = join(&wanted, " AND ");
        Some(if request.excluded.is_empty() {
            wanted
        } else {
            format!("({wanted}) NOT ({})", join(&request.excluded, " OR "))
        })
    }
}

/// Who may see a match: the account and the conditions beside the text.
struct Scope {
    account: Option<i64>,
    filter: MailFilter,
}

/// Mail that matches the request, best first, with falling scores. At most
/// `limit`.
pub(crate) fn word_candidates(
    conn: &Connection,
    request: &Request,
    short: &[String],
    account: Option<AccountId>,
    limit: usize,
) -> rusqlite::Result<Vec<(MessageId, f32)>> {
    let scope = Scope {
        account: account.map(|id| id.0.get()),
        filter: request.filter,
    };
    let mut found = Found::new(limit);
    if request.words.is_empty() && request.required.is_empty() {
        if request.is_precise() {
            found.add(newest(conn, request, &scope, limit)?);
        }
        return Ok(found.ranked());
    }
    for index in Index::ALL {
        if !found.is_full()
            && let Some(expression) = index.all_of(request)
        {
            found.add(best_matches(conn, index, &expression, &scope, limit)?);
        }
    }
    if request.is_precise() {
        return Ok(found.ranked());
    }
    if !found.is_full() && request.words.len() > 1 {
        // A word goes on to the next index only if no mail has it here.
        let mut words = request.words.clone();
        for index in Index::ALL {
            if found.is_full() {
                break;
            }
            let some = any_of(conn, index, &words)?;
            if !some.expression.is_empty() {
                found.add(best_matches(conn, index, &some.expression, &scope, limit)?);
            }
            words = some.missing;
        }
    }
    if !found.is_full() && !short.is_empty() {
        found.add(short_matches(conn, short, account, limit)?);
    }
    Ok(found.ranked())
}

/// Matches in the order they were found.
struct Found {
    order: Vec<MessageId>,
    seen: HashSet<i64>,
    limit: usize,
}

impl Found {
    fn new(limit: usize) -> Self {
        Self {
            order: Vec::new(),
            seen: HashSet::new(),
            limit,
        }
    }

    fn is_full(&self) -> bool {
        self.order.len() >= self.limit
    }

    fn add(&mut self, ids: Vec<i64>) {
        for id in ids {
            if self.is_full() {
                return;
            }
            if self.seen.insert(id)
                && let Ok(id) = MessageId::try_from(id)
            {
                self.order.push(id);
            }
        }
    }

    fn ranked(self) -> Vec<(MessageId, f32)> {
        let place = |(place, id)| (id, 1.0 / (1.0 + place as f32));
        self.order.into_iter().enumerate().map(place).collect()
    }
}

/// Mail with one of several words.
struct AnyOf {
    /// Empty when no mail has any of them.
    expression: String,
    missing: Vec<String>,
}

/// Leaves out the words that stand in very many mails when others say more.
fn any_of(conn: &Connection, index: Index, words: &[String]) -> rusqlite::Result<AnyOf> {
    let (mut telling, mut frequent, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for word in words.iter().filter(|word| index.holds(word)) {
        let phrase = index.phrase(word, true);
        match count_up_to(conn, index, &phrase, BROAD)? {
            0 => missing.push(word.clone()),
            count if count >= BROAD => frequent.push(phrase),
            _ => telling.push(phrase),
        }
    }
    let phrases = if telling.is_empty() {
        frequent
    } else {
        telling
    };
    Ok(AnyOf {
        expression: phrases.join(" OR "),
        missing,
    })
}

fn count_up_to(
    conn: &Connection,
    index: Index,
    expression: &str,
    most: i64,
) -> rusqlite::Result<i64> {
    let table = index.table();
    conn.prepare_cached(&format!(
        "SELECT count(*) FROM (SELECT 1 FROM {table} WHERE {table} MATCH ?1 LIMIT ?2)"
    ))?
    .query_row(params![expression, most], |row| row.get(0))
}

/// The best matches of one full-text query that the scope lets through.
fn best_matches(
    conn: &Connection,
    index: Index,
    expression: &str,
    scope: &Scope,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    if count_up_to(conn, index, expression, BROAD)? >= BROAD {
        // Matches in the subject and the sender first, then the newest ones.
        let heading = format!("{{subject sender}} : ({expression})");
        let mut hits = newest_scored(conn, index, &heading, BROAD_SAMPLE)?;
        hits.extend(newest_scored(conn, index, expression, BROAD_SAMPLE)?);
        hits.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut seen = HashSet::new();
        hits.retain(|(id, _)| seen.insert(*id));
        return in_scope(conn, &hits, scope, limit);
    }
    // The scope is checked afterwards, so mail in the trash can push the rest
    // out of a small sample. Then a larger one is needed.
    let mut sample = limit.saturating_mul(2).max(100);
    loop {
        let hits = top_scored(conn, index, expression, sample)?;
        let found = in_scope(conn, &hits, scope, limit)?;
        if found.len() >= limit || hits.len() < sample {
            return Ok(found);
        }
        sample = sample.saturating_mul(16);
    }
}

/// Ids with their BM25 score. Smaller is better. The weights belong to the
/// subject, the sender, the recipients and the text. Files count like the text.
fn top_scored(
    conn: &Connection,
    index: Index,
    expression: &str,
    limit: usize,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    let table = index.table();
    scored(
        conn,
        &format!(
            "SELECT rowid, rank FROM {table}
             WHERE {table} MATCH ?1 AND rank MATCH 'bm25(8.0, 4.0, 1.5, 1.0)'
             ORDER BY rank LIMIT ?2"
        ),
        expression,
        limit,
    )
}

/// The matches that were stored last.
fn newest_scored(
    conn: &Connection,
    index: Index,
    expression: &str,
    limit: usize,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    let table = index.table();
    scored(
        conn,
        &format!(
            "SELECT rowid, bm25({table}, 8.0, 4.0, 1.5, 1.0) FROM {table}
             WHERE {table} MATCH ?1 ORDER BY rowid DESC LIMIT ?2"
        ),
        expression,
        limit,
    )
}

fn scored(
    conn: &Connection,
    sql: &str,
    expression: &str,
    limit: usize,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    conn.prepare_cached(sql)?
        .query_map(params![expression, limit as i64], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect()
}

/// Keeps the hits that exist, may be found and meet the conditions, and gives
/// newer ones a small advantage.
fn in_scope(
    conn: &Connection,
    hits: &[(i64, f64)],
    scope: &Scope,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    let ids: Vec<i64> = hits.iter().map(|(id, _)| *id).collect();
    let dates: HashMap<i64, i64> = conn
        .prepare_cached(&format!(
            "SELECT m.id, coalesce(m.date, m.internal_date, 0)
             FROM json_each(?1) hit CROSS JOIN messages m ON m.id = hit.value
             {SEARCHABLE_JOIN_AND_WHERE} {SCOPE}"
        ))?
        .query_map(
            params![
                serde_json::json!(ids).to_string(),
                scope.account,
                scope.filter.after,
                scope.filter.before,
                scope.filter.attachment
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let mut kept: Vec<(i64, f64, i64)> = hits
        .iter()
        .filter_map(|(id, score)| Some((*id, *score, *dates.get(id)?)))
        .collect();
    kept.sort_by(|a, b| a.1.total_cmp(&b.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    kept.truncate(limit);
    Ok(prefer_recent(&kept))
}

/// `?2` to `?5` are the account, the two dates and the attachment.
const SCOPE: &str = "(?2 IS NULL OR m.account_id = ?2)
    AND (?3 IS NULL OR coalesce(m.date, m.internal_date, 0) >= ?3)
    AND (?4 IS NULL OR coalesce(m.date, m.internal_date, 0) < ?4)
    AND (NOT ?5 OR m.has_attachments = 1)";

/// Blends the order of the matches with the order of their dates.
fn prefer_recent(best_first: &[(i64, f64, i64)]) -> Vec<i64> {
    let mut by_date: Vec<usize> = (0..best_first.len()).collect();
    by_date.sort_by_key(|place| std::cmp::Reverse(best_first[*place].2));
    let share = |place: usize| 1.0 / (RANK_DAMPING + place as f64);
    let mut blended: Vec<(usize, f64)> = by_date
        .into_iter()
        .enumerate()
        .map(|(age, place)| (place, share(place) + RECENCY_WEIGHT * share(age)))
        .collect();
    blended.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    blended
        .into_iter()
        .map(|(place, _)| best_first[place].0)
        .collect()
}

/// Mail for conditions without any word, such as `has:attachment`.
fn newest(
    conn: &Connection,
    request: &Request,
    scope: &Scope,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    let excluded = request
        .excluded
        .iter()
        .map(|condition| Index::Words.condition(condition))
        .collect::<Vec<_>>()
        .join(" OR ");
    let excluded = (!excluded.is_empty()).then_some(excluded);
    let without = if excluded.is_some() {
        "AND m.id NOT IN (SELECT rowid FROM message_words WHERE message_words MATCH ?1)"
    } else {
        "AND ?1 IS NULL"
    };
    conn.prepare(&format!(
        "SELECT m.id FROM messages m {SEARCHABLE_JOIN_AND_WHERE} {SCOPE} {without}
         ORDER BY coalesce(m.date, m.internal_date, 0) DESC LIMIT ?6"
    ))?
    .query_map(
        params![
            excluded,
            scope.account,
            scope.filter.after,
            scope.filter.before,
            scope.filter.attachment,
            limit as i64
        ],
        |row| row.get(0),
    )?
    .collect()
}

/// Mail with one of the short words in the subject or the sender, newest first.
/// All of them (at most four) share one pass over the mail. LIKE wildcards are
/// escaped at this boundary, although folded words cannot contain any.
fn short_matches(
    conn: &Connection,
    shorts: &[String],
    account: Option<AccountId>,
    limit: usize,
) -> rusqlite::Result<Vec<i64>> {
    let patterns: Vec<String> = shorts
        .iter()
        .map(|term| {
            format!(
                "%{}%",
                term.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        })
        .collect();
    // One LIKE group per term over (subject, from_addr, from_name); every
    // value is a bound parameter, only placeholder numbers are interpolated.
    let mut sql = String::from(
        "SELECT DISTINCT m.id, coalesce(m.date, m.internal_date, 0) AS d FROM messages m ",
    );
    sql.push_str(SEARCHABLE_JOIN_AND_WHERE);
    sql.push('(');
    for index in 0..patterns.len() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        let base = index * 3;
        sql.push_str(&format!(
            "(m.subject LIKE ?{} ESCAPE '\\' OR m.from_addr LIKE ?{} ESCAPE '\\' \
             OR m.from_name LIKE ?{} ESCAPE '\\')",
            base + 1,
            base + 2,
            base + 3
        ));
    }
    let account_param = patterns.len() * 3 + 1;
    sql.push_str(&format!(
        ") AND (?{0} IS NULL OR m.account_id = ?{0}) ORDER BY d DESC LIMIT ?{1}",
        account_param,
        account_param + 2
    ));
    let account = account.map(|id| id.0.get());
    let limit = limit as i64;
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(patterns.len() * 3 + 3);
    for pattern in &patterns {
        values.extend([pattern as &dyn rusqlite::ToSql; 3]);
    }
    values.push(&account);
    values.push(&account);
    values.push(&limit);
    conn.prepare(&sql)?
        .query_map(values.as_slice(), |row| row.get(0))?
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::short_terms;
    use crate::test_util::{
        seed_account, seed_folder, seed_message, seed_unsearchable_messages, synthetic_embedding,
    };
    use crate::unavailable;
    use ferripost_core::AppError;
    use ferripost_test_harness::TestDb;

    #[test]
    fn mail_with_all_words_comes_before_mail_with_some() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let add = |uid, subject, body| {
            let thread = format!("t-{uid}");
            seed_message(&db.conn, folder, uid, &thread, subject, None, None, 0, body)
                .map_err(unavailable)
        };
        let some = add(1, "Rechnung Rechnung Rechnung", "")?;
        let inside = add(2, "Wintergarten", "Die Abrechnung")?;
        let all = add(3, "Hallo", "Rechnungen f\u{fc}r den Garten")?;
        let ids = |text| -> Result<Vec<_>, AppError> {
            let hits = fts_candidates(&db.conn, text, None, 10)?;
            assert!(hits.is_sorted_by(|a, b| a.1 > b.1));
            Ok(hits.into_iter().map(|(id, _)| id).collect())
        };
        assert_eq!(ids("rechnung garten")?, [all, inside, some]);
        // A word that only stands inside of others still counts.
        assert_eq!(ids("hallo intergart")?, [all, inside]);
        Ok(())
    }

    fn fts_candidates(
        conn: &Connection,
        text: &str,
        account: Option<AccountId>,
        limit: usize,
    ) -> Result<Vec<(MessageId, f32)>, AppError> {
        let request = Request::parse(text);
        word_candidates(conn, &request, &short_terms(text), account, limit).map_err(unavailable)
    }

    fn fixture() -> Result<(TestDb, AccountId, ferripost_core::FolderId), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        Ok((db, account, folder))
    }

    /// Stores the text of a file as if it came with the mail.
    fn attach(db: &TestDb, message: MessageId, text: &str) -> Result<(), AppError> {
        db.conn
            .execute(
                "INSERT INTO attachment_words(rowid, subject, sender, recipients, body, files)
                 SELECT id, subject, coalesce(from_addr, ''), '', '', ?2
                 FROM messages WHERE id = ?1",
                params![message.0.get(), text],
            )
            .map(|_| ())
            .map_err(unavailable)
    }

    #[test]
    fn mail_is_found_by_the_words_in_its_files() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let add = |uid, subject, sender, body| {
            let thread = format!("t-{uid}");
            let sender = Some(sender);
            seed_message(
                &db.conn, folder, uid, &thread, subject, sender, None, 0, body,
            )
            .map_err(unavailable)
        };
        let invoice = add(1, "Your order", "shop@example.invalid", "See the file")?;
        attach(&db, invoice, "Rechnung 2026-00417 Wintergarten")?;
        let mail = add(2, "Wintergarten", "mia@example.invalid", "")?;
        let other = add(3, "Notes", "mia@example.invalid", "")?;
        attach(&db, other, "Protokoll")?;
        let ids = |text| -> Result<Vec<_>, AppError> {
            let hits = fts_candidates(&db.conn, text, None, 10)?;
            Ok(hits.into_iter().map(|(id, _)| id).collect())
        };
        assert_eq!(ids("2026-00417")?, [invoice]);
        assert_eq!(
            ids("wintergarten")?,
            [mail, invoice],
            "the mail itself first"
        );
        // The sender stands in the mail and the word in the file.
        assert_eq!(ids("shop wintergarten")?[0], invoice);
        assert_eq!(ids("from:shop \"rechnung 2026\"")?, [invoice]);
        assert_eq!(ids("from:mia rechnung")?, []);
        assert_eq!(ids("wintergarten -rechnung")?, [mail]);
        // Not all words fit, and this one is only in a file.
        assert_eq!(ids("protokoll xylophonquark")?, [other]);
        Ok(())
    }

    #[test]
    fn trigram_substring_and_sharp_s_folding() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let winter = seed_message(
            &db.conn,
            folder,
            1,
            "t-winter",
            "Wintergarten",
            None,
            None,
            0,
            "",
        )
        .map_err(unavailable)?;
        let strasse = seed_message(
            &db.conn,
            folder,
            2,
            "t-strasse",
            "Strasse",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        // A document that carried a real ß, folded to ss at index time like
        // migration 021 does.
        let sharp_s = seed_message(
            &db.conn, folder, 3, "t-sharp", "Straße", None, None, 100, "",
        )
        .map_err(unavailable)?;

        // Trigram substring: "garten" matches the compound "Wintergarten".
        let hits = fts_candidates(&db.conn, "garten", None, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, winter);

        // Query folds ß→ss and matches the ss-spelled document…
        let hits = fts_candidates(&db.conn, "straße", None, 10)?;
        assert!(hits.iter().any(|(id, _)| *id == strasse));
        // …and the document that carried a real ß.
        assert!(hits.iter().any(|(id, _)| *id == sharp_s));
        // Reverse direction: an ss query finds the ß document.
        let hits = fts_candidates(&db.conn, "strasse", None, 10)?;
        assert!(hits.iter().any(|(id, _)| *id == sharp_s));
        Ok(())
    }

    #[test]
    fn special_characters_never_error() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Wintergarten",
            None,
            None,
            0,
            "",
        )
        .map_err(unavailable)?;
        for hostile in [
            "\"",
            "\"\"\"",
            "AND",
            "OR",
            "NOT",
            "*",
            "^",
            "(",
            ")",
            "(((",
            "NEAR(a b)",
            "garten OR mueller",
            "a\" OR \"b",
            "subject:garten",
            "*^*",
            "{}",
            "garten NEAR/3 mueller",
            "-garten",
            "+garten",
        ] {
            fts_candidates(&db.conn, hostile, None, 10)
                .unwrap_or_else(|e| panic!("hostile query {hostile:?} errored: {e}"));
        }
        Ok(())
    }

    #[test]
    fn short_terms_fall_back_to_like() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let hit = seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Al",
            Some("al@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        seed_message(
            &db.conn,
            folder,
            2,
            "t-2",
            "Wintergarten",
            None,
            None,
            0,
            "",
        )
        .map_err(unavailable)?;
        // "al" is below the trigram threshold; the LIKE fallback finds it.
        let hits = fts_candidates(&db.conn, "al", None, 10)?;
        assert!(hits.iter().any(|(id, _)| *id == hit));
        Ok(())
    }

    #[test]
    fn account_filter_and_stale_rows() -> Result<(), AppError> {
        let (db, a1, f1) = fixture()?;
        let a2 = seed_account(&db.conn, "a2").map_err(unavailable)?;
        let f2 = seed_folder(&db.conn, a2, "INBOX").map_err(unavailable)?;
        let m1 = seed_message(&db.conn, f1, 1, "t-1", "Wintergarten", None, None, 0, "")
            .map_err(unavailable)?;
        let m2 = seed_message(&db.conn, f2, 1, "t-2", "Wintergarten", None, None, 0, "")
            .map_err(unavailable)?;
        // A stale FTS row with no backing message must never be returned.
        db.conn
            .execute(
                "INSERT INTO messages_fts(rowid, subject) VALUES(999999, 'Wintergarten')",
                [],
            )
            .map_err(unavailable)?;

        let hits = fts_candidates(&db.conn, "garten", Some(a1), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m1);
        let hits = fts_candidates(&db.conn, "garten", Some(a2), 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m2);
        let hits = fts_candidates(&db.conn, "garten", None, 10)?;
        assert_eq!(hits.len(), 2);
        Ok(())
    }

    #[test]
    fn bm25_ties_break_by_recency() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        // Identical content scores identically; only the date differs.
        let old = seed_message(&db.conn, folder, 1, "t-old", "garten", None, None, 100, "")
            .map_err(unavailable)?;
        let new = seed_message(&db.conn, folder, 2, "t-new", "garten", None, None, 200, "")
            .map_err(unavailable)?;
        let hits = fts_candidates(&db.conn, "garten", None, 10)?;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, new, "equal BM25 scores break newest first");
        assert_eq!(hits[1].0, old);
        Ok(())
    }

    #[test]
    fn pasted_huge_token_is_capped() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        seed_message(&db.conn, folder, 1, "t-1", "garten", None, None, 0, "")
            .map_err(unavailable)?;
        // A 100k-character paste must neither error nor build a giant query.
        let hits = fts_candidates(&db.conn, &"x".repeat(100_000), None, 10)?;
        assert!(hits.is_empty());
        Ok(())
    }

    #[test]
    fn unsearchable_messages_never_match() -> Result<(), AppError> {
        let (db, account, folder) = fixture()?;
        let control = seed_message(
            &db.conn,
            folder,
            1,
            "t-control",
            "garten",
            Some("al@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        let hidden = seed_unsearchable_messages(
            &db.conn,
            account,
            folder,
            10,
            "t-hidden",
            "garten",
            "al@example.invalid",
            &synthetic_embedding(5),
        )
        .map_err(unavailable)?;

        // Trigram channel: subject match returns only the searchable control.
        let hits = fts_candidates(&db.conn, "garten", None, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, control);
        // Short-term LIKE fallback: sender match, same exclusion.
        let hits = fts_candidates(&db.conn, "al", None, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, control);
        for id in hidden.all() {
            assert!(
                !hits.iter().any(|(hit, _)| *hit == id),
                "unsearchable message {id:?} leaked into FTS results"
            );
        }
        Ok(())
    }
}
