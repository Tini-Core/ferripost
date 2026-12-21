//! FTS5 trigram retrieval over `messages_fts` with BM25 scoring.
//!
//! Each term is evaluated with its own quoted MATCH query and the per-term
//! BM25 scores are summed per message (BM25 over `t1 OR t2` is additive, so
//! this equals a single OR query). Every term query joins `messages` on the
//! rowid, which discards stale FTS rows that no longer exist in `messages`
//! and applies the optional account filter plus the shared searchable filter
//! (no drafts, no Drafts/Junk/Spam/Trash folders) inside SQL. BM25 ties break
//! by message recency, newest first. Terms shorter than three characters
//! cannot hit the trigram index; up to four of them fold into ONE
//! bound-parameter `LIKE` query ranked below all trigram hits, run only when
//! the trigram hits did not fill the limit.

use ferripost_core::{AccountId, AppError, MessageId};
use rusqlite::Connection;
use std::collections::HashMap;

use crate::query::{fts_terms, quote_fts5, short_terms};
use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;
use crate::unavailable;

/// Ranked FTS candidates: `(message, score)` sorted descending by score, where
/// the score is the negated summed BM25 value (FTS5 bm25() is smaller-better,
/// so negating makes higher-better). Short-term LIKE hits rank below all
/// trigram hits, newest first. At most `limit` hits are returned.
pub fn fts_candidates(
    conn: &Connection,
    query: &str,
    account: Option<AccountId>,
    limit: usize,
) -> Result<Vec<(MessageId, f32)>, AppError> {
    let terms = fts_terms(query);
    let shorts = short_terms(query);
    if terms.is_empty() && shorts.is_empty() {
        return Ok(Vec::new());
    }

    let mut summed: HashMap<i64, (f64, i64)> = HashMap::new();
    if !terms.is_empty() {
        // Weights for `subject, sender, recipients, body`. The JOINs discard stale FTS
        // rows and apply the account and searchable filters before scores are summed;
        // the effective date breaks BM25 ties by recency.
        let mut stmt = conn
            .prepare(&format!(
                "SELECT messages_fts.rowid, bm25(messages_fts, 8.0, 4.0, 1.5, 1.0), \
                 coalesce(m.date, m.internal_date, 0) \
                 FROM messages_fts \
                 JOIN messages m ON m.id = messages_fts.rowid \
                 {SEARCHABLE_JOIN_AND_WHERE} messages_fts MATCH ?1 \
                 AND (?2 IS NULL OR m.account_id = ?2)"
            ))
            .map_err(unavailable)?;
        let account_raw = account.map(|id| id.0.get());
        for term in &terms {
            let quoted = quote_fts5(term);
            let rows = stmt
                .query_map(
                    [
                        &quoted as &dyn rusqlite::ToSql,
                        &account_raw as &dyn rusqlite::ToSql,
                    ],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, f64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .map_err(unavailable)?;
            for row in rows {
                let (rowid, score, date) = row.map_err(unavailable)?;
                let entry = summed.entry(rowid).or_insert((0.0, date));
                entry.0 += score;
            }
        }
    }

    // Negated BM25: higher is better. Sort descending; ties break by recency
    // (newest first), then rowid for a deterministic order.
    let mut ranked: Vec<(i64, (f64, i64))> = summed.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.0
            .total_cmp(&a.1.0)
            .then_with(|| b.1.1.cmp(&a.1.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut hits: Vec<(MessageId, f32)> = Vec::new();
    for (rowid, (score, _)) in ranked {
        if hits.len() >= limit {
            break;
        }
        let Ok(id) = MessageId::try_from(rowid) else {
            // A non-positive rowid cannot join to messages; skip defensively.
            continue;
        };
        hits.push((id, (-score) as f32));
    }

    if !shorts.is_empty() && hits.len() < limit {
        append_short_term_hits(conn, &shorts, account, limit - hits.len(), &mut hits)?;
    }
    Ok(hits)
}

/// Append short-term (`< 3` chars) LIKE matches below the trigram hits, folded
/// into ONE query for all (at most four) short terms instead of one full
/// table scan per term. Scores are assigned strictly below the weakest
/// trigram score so the returned list stays sorted descending; among
/// themselves the hits order by recency. Folded terms are alphanumeric, but
/// LIKE wildcards are escaped defensively at this boundary anyway.
fn append_short_term_hits(
    conn: &Connection,
    shorts: &[String],
    account: Option<AccountId>,
    limit: usize,
    hits: &mut Vec<(MessageId, f32)>,
) -> Result<(), AppError> {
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
    let mut stmt = conn.prepare(&sql).map_err(unavailable)?;
    let account_raw = account.map(|id| id.0.get());
    let limit_raw = limit as i64;
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(patterns.len() * 3 + 3);
    for pattern in &patterns {
        values.push(pattern);
        values.push(pattern);
        values.push(pattern);
    }
    values.push(&account_raw);
    values.push(&account_raw);
    values.push(&limit_raw);
    let rows = stmt
        .query_map(values.as_slice(), |row| row.get::<_, i64>(0))
        .map_err(unavailable)?;

    let floor = hits.last().map(|(_, score)| *score).unwrap_or(0.0) - 1.0;
    let mut existing: std::collections::HashSet<MessageId> =
        hits.iter().map(|(id, _)| *id).collect();
    let mut appended = 0_usize;
    for row in rows {
        if appended >= limit {
            break;
        }
        let rowid = row.map_err(unavailable)?;
        let Ok(id) = MessageId::try_from(rowid) else {
            continue;
        };
        if !existing.insert(id) {
            continue;
        }
        hits.push((id, floor - appended as f32));
        appended += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{
        seed_account, seed_folder, seed_message, seed_unsearchable_messages, synthetic_embedding,
    };
    use ferripost_test_harness::TestDb;

    fn fixture() -> Result<(TestDb, AccountId, ferripost_core::FolderId), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        Ok((db, account, folder))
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
