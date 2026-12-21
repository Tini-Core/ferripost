//! Folding-contract probe: locks the invariant that every single-character
//! entry in `query::FOLD_TABLE` is *actually* folded by the migration-021
//! trigram tokenizer (`remove_diacritics 1`), and that the multi-character
//! index-time folds (ß/ẞ→ss) are *not* tokenizer folds. If a SQLite upgrade
//! ever changes the tokenizer's fold set, this test fails and the table must
//! be adjusted — folding more than the tokenizer would make query and
//! document text diverge and silently break matches.

use ferripost_test_harness::TestDb;
use rusqlite::params;

use crate::query::{FOLD_TABLE, fold_for_search};

/// Distinct letters the tokenizer does NOT fold; `fold_for_search` must leave
/// them untouched too (verified against the tokenizer below).
const DISTINCT_LETTERS: &[char] = &['ł', 'ø', 'æ', 'đ', 'ħ', 'ı', 'ð', 'þ'];

fn tokenizer_matches(db: &TestDb, rowid: i64, term: &str) -> bool {
    let quoted = format!("\"{}\"", term.replace('"', "\"\""));
    db.conn
        .query_row(
            "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH ?1 AND rowid = ?2",
            params![quoted, rowid],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false)
}

#[test]
fn fold_table_is_a_subset_of_the_tokenizer_fold_set() {
    let db = TestDb::open_in_memory().expect("in-memory db");
    // Single-character replacements are diacritic folds the tokenizer must
    // perform itself; multi-character replacements (ß/ẞ→ss) are index-time
    // folds it must not perform (checked in sharp_s_is_not_a_tokenizer_diacritic).
    let diacritics: Vec<(char, char)> = FOLD_TABLE
        .iter()
        .filter_map(|(from, to)| {
            let mut chars = to.chars();
            match (chars.next(), chars.next()) {
                (Some(base), None) => Some((*from, base)),
                _ => None,
            }
        })
        .collect();
    assert!(
        !diacritics.is_empty(),
        "fold table lost its diacritic entries"
    );
    for (index, (ch, base)) in diacritics.iter().enumerate() {
        let rowid = index as i64 + 1;
        let body = format!("zz{ch}zz");
        db.conn
            .execute(
                "INSERT INTO messages_fts(rowid, body) VALUES(?1, ?2)",
                params![rowid, body],
            )
            .expect("insert probe row");
        // Control: the raw character matches its own row.
        assert!(
            tokenizer_matches(&db, rowid, &format!("zz{ch}zz")),
            "control failed for {ch:?}"
        );
        // The tokenizer must fold the char to its base, exactly like our table.
        assert!(
            tokenizer_matches(&db, rowid, &format!("zz{base}zz")),
            "tokenizer does not fold {ch:?} to {base:?}; remove it from FOLD_TABLE"
        );
        // And our fold must produce the same base form.
        assert_eq!(fold_for_search(&ch.to_string()), base.to_string());
    }
}

#[test]
fn distinct_letters_are_not_folded_by_either_side() {
    let db = TestDb::open_in_memory().expect("in-memory db");
    for (index, ch) in DISTINCT_LETTERS.iter().enumerate() {
        let rowid = index as i64 + 1;
        let body = format!("zz{ch}zz");
        db.conn
            .execute(
                "INSERT INTO messages_fts(rowid, body) VALUES(?1, ?2)",
                params![rowid, body],
            )
            .expect("insert probe row");
        assert!(
            tokenizer_matches(&db, rowid, &format!("zz{ch}zz")),
            "control failed for {ch:?}"
        );
        // Our fold leaves the letter untouched…
        assert_eq!(fold_for_search(&ch.to_string()), ch.to_string());
        // …and the tokenizer does not fold it either, so leaving it untouched
        // is the only consistent choice.
        let base = match ch {
            'ł' => 'l',
            'ø' => 'o',
            'æ' => 'a',
            'đ' => 'd',
            'ħ' => 'h',
            'ı' => 'i',
            'ð' => 'd',
            'þ' => 't',
            other => *other,
        };
        assert!(
            !tokenizer_matches(&db, rowid, &format!("zz{base}zz")),
            "tokenizer unexpectedly folds {ch:?}; add it to FOLD_TABLE"
        );
    }
}

#[test]
fn sharp_s_is_not_a_tokenizer_diacritic() {
    let db = TestDb::open_in_memory().expect("in-memory db");
    // Index-time folding per migration 021 stores ss; a raw ß or ẞ would not
    // match an ss query.
    db.conn
        .execute(
            "INSERT INTO messages_fts(rowid, body) VALUES(1, 'zzßzz')",
            [],
        )
        .expect("insert probe row");
    db.conn
        .execute(
            "INSERT INTO messages_fts(rowid, body) VALUES(2, 'zzẞzz')",
            [],
        )
        .expect("insert probe row");
    assert!(
        !tokenizer_matches(&db, 1, "zzsszz"),
        "tokenizer must not fold ß; index-time replace is required"
    );
    assert!(
        !tokenizer_matches(&db, 2, "zzsszz"),
        "tokenizer must not fold ẞ to ss either"
    );
    // The query side folds both to ss (ẞ lowercases to ß before the lookup),
    // exactly like every multi-character entry in the shared table.
    for (from, to) in FOLD_TABLE.iter().filter(|(_, to)| to.chars().count() > 1) {
        assert_eq!(
            fold_for_search(&from.to_string()),
            *to,
            "table entry {from:?} must fold to {to:?}"
        );
    }
    assert_eq!(fold_for_search("ß"), "ss");
    assert_eq!(fold_for_search("ẞ"), "ss");
}
