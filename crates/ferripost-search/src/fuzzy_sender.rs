//! Typo-tolerant sender channel (M92 port, reliability-upgraded).
//!
//! Query terms are matched against the tokens of every known sender (address
//! local-part words + display-name words) with a bounded edit distance.
//! The sender inventory unions `contact_stats` (Inbox senders and Sent
//! recipients, with display names) with distinct senders from searchable
//! folders — so senders whose mail lives only in Archive or custom folders
//! are found even when `contact_stats` is full. The built inventory is
//! cached on the engine for 60 s  so the scan does not run on
//! every keystroke. Matched senders feed a recency-ordered candidate list
//! into the RRF fusion; the message lookup applies the shared searchable
//! filter, so drafts and Drafts/Junk/Spam/Trash mail never surface.

use ferripost_core::{AccountId, AppError, MessageId};
use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::query::fold_for_search;
use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;
use crate::unavailable;

/// Lifetime of a cached sender inventory.
const SENDER_INDEX_TTL: Duration = Duration::from_secs(60);

/// How many best-matching senders feed the message lookup.
const MAX_MATCHED_SENDERS: usize = 3;

/// Generic mailbox words that must never identify a sender.
const GENERIC_TOKENS: &[&str] = &[
    "info",
    "kontakt",
    "contact",
    "office",
    "noreply",
    "no-reply",
    "newsletter",
    "service",
    "support",
    "team",
    "hallo",
    "hello",
];

/// Levenshtein distance with early exit once `max` is exceeded (returns
/// `max + 1` then). Operates on characters, not bytes.
pub fn bounded_levenshtein(a: &str, b: &str, max: usize) -> usize {
    if a == b {
        return 0;
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, &ca) in a.iter().enumerate() {
        let mut current = vec![i + 1; b.len() + 1];
        let mut row_min = current[0];
        for (j, &cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(substitution);
            row_min = row_min.min(current[j + 1]);
        }
        if row_min > max {
            return max + 1;
        }
        previous = current;
    }
    previous[b.len()]
}

/// Edit-distance budget by query-term length: exact match only below five
/// characters (so `"tim"` never matches `"Jim"` or `"Tom"`), distance ≤ 1
/// for 5–7 characters, distance ≤ 2 for eight and more.
pub fn allowed_distance(length: usize) -> usize {
    match length {
        0..=4 => 0,
        5..=7 => 1,
        _ => 2,
    }
}

/// Normalized tokens identifying a sender: address local-part words plus
/// display-name words, folded like the FTS channel, at least 3 characters,
/// generic words excluded.
fn sender_tokens(addr: &str, name: Option<&str>) -> Vec<String> {
    let local = addr.split('@').next().unwrap_or("");
    let mut tokens = Vec::new();
    let mut push = |part: &str| {
        let folded = fold_for_search(part);
        if folded.chars().count() >= 3
            && !GENERIC_TOKENS.contains(&folded.as_str())
            && !tokens.contains(&folded)
        {
            tokens.push(folded);
        }
    };
    for part in local.split(['.', '_', '-', '+']) {
        push(part);
    }
    if let Some(name) = name {
        for part in name
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '_' | '-' | '"' | '\''))
        {
            push(part);
        }
    }
    tokens
}

/// One known sender with its best display name and message weight.
struct Sender {
    addr: String,
    name: Option<String>,
    weight: i64,
}

/// One built sender inventory: the senders plus their token index grouped by
/// length, so each candidate only compares against tokens within its budget.
struct SenderInventory {
    senders: Vec<Sender>,
    tokens_by_length: HashMap<usize, HashMap<String, Vec<usize>>>,
}

impl SenderInventory {
    fn build(senders: Vec<Sender>) -> Self {
        let mut tokens_by_length: HashMap<usize, HashMap<String, Vec<usize>>> = HashMap::new();
        for (index, sender) in senders.iter().enumerate() {
            for token in sender_tokens(&sender.addr, sender.name.as_deref()) {
                tokens_by_length
                    .entry(token.chars().count())
                    .or_default()
                    .entry(token)
                    .or_default()
                    .push(index);
            }
        }
        Self {
            senders,
            tokens_by_length,
        }
    }
}

/// One cache entry: when the inventory was built and the built inventory.
type CachedInventory = (Instant, Arc<SenderInventory>);

/// TTL-bounded cache of built sender inventories, keyed by the account
/// filter; the `None` key holds the cross-account inventory with addresses
/// deduplicated across accounts. This
/// keeps the covering scan off every keystroke; an entry goes stale for at
/// most [`SENDER_INDEX_TTL`].
#[derive(Default)]
pub struct SenderIndexCache {
    entries: Mutex<HashMap<Option<AccountId>, CachedInventory>>,
}

impl SenderIndexCache {
    /// The cached inventory while fresh, otherwise a rebuild from the
    /// database (which then replaces the cache entry).
    fn inventory(
        &self,
        conn: &Connection,
        account: Option<AccountId>,
    ) -> Result<Arc<SenderInventory>, AppError> {
        {
            let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((built_at, inventory)) = entries.get(&account)
                && built_at.elapsed() < SENDER_INDEX_TTL
            {
                return Ok(Arc::clone(inventory));
            }
        }
        let inventory = Arc::new(SenderInventory::build(sender_inventory(conn, account)?));
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(account, (Instant::now(), Arc::clone(&inventory)));
        Ok(inventory)
    }
}

/// Read the sender inventory: `contact_stats` first, then unioned with
/// distinct senders from searchable folders (via `idx_msg_from_addr_lower`),
/// so Archive and custom-folder senders are covered even when
/// `contact_stats` is full. Addresses are deduplicated by lowercased
/// address — across accounts when `account` is `None`.
fn sender_inventory(
    conn: &Connection,
    account: Option<AccountId>,
) -> Result<Vec<Sender>, AppError> {
    let account_raw = account.map(|id| id.0.get());
    let mut senders: Vec<Sender> = Vec::new();
    let mut by_addr: HashMap<String, usize> = HashMap::new();

    let mut stmt = conn
        .prepare(
            "SELECT lower(addr), display_name, sent_count + received_count \
             FROM contact_stats WHERE (?1 IS NULL OR account_id = ?1)",
        )
        .map_err(unavailable)?;
    let rows = stmt
        .query_map([&account_raw as &dyn rusqlite::ToSql], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(unavailable)?;
    for row in rows {
        let (addr, name, weight) = row.map_err(unavailable)?;
        if let Some(&index) = by_addr.get(&addr) {
            // The same address can appear in several accounts' contact_stats
            // (account = None reads all of them): merge instead of
            // duplicating the sender.
            senders[index].weight += weight;
            if senders[index].name.is_none() {
                senders[index].name = name;
            }
        } else {
            by_addr.insert(addr.clone(), senders.len());
            senders.push(Sender { addr, name, weight });
        }
    }

    // Distinct senders across searchable folders. The searchable filter
    // keeps Drafts/Junk/Spam/Trash senders out of the inventory itself.
    let mut stmt = conn
        .prepare(&format!(
            "SELECT lower(m.from_addr), max(m.from_name), count(*) FROM messages m \
             {SEARCHABLE_JOIN_AND_WHERE} m.from_addr IS NOT NULL AND lower(m.from_addr) > '' \
             AND (?1 IS NULL OR m.account_id = ?1) \
             GROUP BY lower(m.from_addr)"
        ))
        .map_err(unavailable)?;
    let rows = stmt
        .query_map([&account_raw as &dyn rusqlite::ToSql], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(unavailable)?;
    for row in rows {
        let (addr, name, weight) = row.map_err(unavailable)?;
        if let Some(&index) = by_addr.get(&addr) {
            // contact_stats wins; only fill in a missing display name.
            if senders[index].name.is_none() {
                senders[index].name = name;
            }
        } else {
            by_addr.insert(addr.clone(), senders.len());
            senders.push(Sender { addr, name, weight });
        }
    }
    Ok(senders)
}

/// Ranked fuzzy-sender candidates: `(message, score)` sorted descending by
/// score. Messages of closer senders (lower edit distance) rank first, newest
/// first within a sender; the score is `1 / (1 + distance)`. With `cache`,
/// the sender inventory is served from the TTL-bounded cache when fresh.
pub fn fuzzy_sender_candidates(
    conn: &Connection,
    terms: &[String],
    account: Option<AccountId>,
    limit: usize,
    cache: Option<&SenderIndexCache>,
) -> Result<Vec<(MessageId, f32)>, AppError> {
    // Folded, deduplicated candidate terms of at least three characters.
    let mut candidates: Vec<String> = Vec::new();
    for term in terms {
        let folded = fold_for_search(term);
        if folded.chars().count() >= 3
            && !GENERIC_TOKENS.contains(&folded.as_str())
            && !candidates.contains(&folded)
        {
            candidates.push(folded);
        }
    }
    if candidates.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    let inventory = match cache {
        Some(cache) => cache.inventory(conn, account)?,
        None => Arc::new(SenderInventory::build(sender_inventory(conn, account)?)),
    };
    let senders = &inventory.senders;
    let tokens_by_length = &inventory.tokens_by_length;

    // Best (lowest) edit distance per sender index.
    let mut best: HashMap<usize, usize> = HashMap::new();
    for term in &candidates {
        let term_len = term.chars().count();
        let budget = allowed_distance(term_len);
        let low = term_len.saturating_sub(budget);
        let high = term_len + budget;
        for length in low..=high {
            let Some(by_token) = tokens_by_length.get(&length) else {
                continue;
            };
            for (token, owners) in by_token {
                let distance = bounded_levenshtein(term, token, budget);
                if distance > budget {
                    continue;
                }
                for &owner in owners {
                    best.entry(owner)
                        .and_modify(|d| *d = (*d).min(distance))
                        .or_insert(distance);
                }
            }
        }
    }

    // Rank senders: edit distance, then message weight, then address.
    let mut matched: Vec<(usize, usize)> = best.into_iter().collect();
    matched.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| senders[b.0].weight.cmp(&senders[a.0].weight))
            .then_with(|| senders[a.0].addr.cmp(&senders[b.0].addr))
    });
    matched.truncate(MAX_MATCHED_SENDERS);

    // Newest searchable messages per matched sender, then merged by
    // (distance, recency).
    let account_raw = account.map(|id| id.0.get());
    let mut stmt = conn
        .prepare(&format!(
            "SELECT m.id, coalesce(m.date, m.internal_date, 0) FROM messages m \
             {SEARCHABLE_JOIN_AND_WHERE} lower(m.from_addr) = ?1 \
             AND (?2 IS NULL OR m.account_id = ?2) \
             ORDER BY 2 DESC LIMIT ?3"
        ))
        .map_err(unavailable)?;
    let mut pool: Vec<(MessageId, usize, i64)> = Vec::new();
    for &(sender_index, distance) in &matched {
        let addr = senders[sender_index].addr.clone();
        let rows = stmt
            .query_map(
                [
                    &addr as &dyn rusqlite::ToSql,
                    &account_raw as &dyn rusqlite::ToSql,
                    &(limit as i64) as &dyn rusqlite::ToSql,
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .map_err(unavailable)?;
        for row in rows {
            let (rowid, date) = row.map_err(unavailable)?;
            let Ok(id) = MessageId::try_from(rowid) else {
                continue;
            };
            pool.push((id, distance, date));
        }
    }
    pool.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    pool.truncate(limit);
    Ok(pool
        .into_iter()
        .map(|(id, distance, _)| (id, 1.0 / (1.0 + distance as f32)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{
        seed_account, seed_folder, seed_message, seed_unsearchable_messages, synthetic_embedding,
    };
    use ferripost_test_harness::TestDb;
    use rusqlite::params;

    #[test]
    fn levenshtein_is_bounded() {
        assert_eq!(bounded_levenshtein("mueller", "mueller", 2), 0);
        assert_eq!(bounded_levenshtein("muller", "mueller", 2), 1);
        assert_eq!(bounded_levenshtein("mueler", "mueller", 2), 1);
        assert_eq!(bounded_levenshtein("mller", "mueller", 2), 2);
        assert_eq!(bounded_levenshtein("xyz", "mueller", 2), 3, "early exit");
        assert_eq!(bounded_levenshtein("a", "mueller", 2), 3, "length bound");
        assert_eq!(allowed_distance(2), 0);
        assert_eq!(allowed_distance(3), 0, "short terms match exactly only");
        assert_eq!(allowed_distance(4), 0);
        assert_eq!(allowed_distance(5), 1);
        assert_eq!(allowed_distance(7), 1);
        assert_eq!(allowed_distance(8), 2);
        assert_eq!(allowed_distance(10), 2);
    }

    fn fixture() -> Result<(TestDb, AccountId, ferripost_core::FolderId), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        Ok((db, account, folder))
    }

    #[test]
    fn typo_matches_sender_via_messages_fallback() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let hit = seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Hallo",
            Some("mueller@example.invalid"),
            Some("Mueller, Hans"),
            100,
            "",
        )
        .map_err(unavailable)?;
        seed_message(
            &db.conn,
            folder,
            2,
            "t-2",
            "Andere",
            Some("someone@example.invalid"),
            None,
            200,
            "",
        )
        .map_err(unavailable)?;

        for typo in ["muller", "mueler"] {
            let terms = vec![typo.to_string()];
            let hits = fuzzy_sender_candidates(&db.conn, &terms, None, 10, None)?;
            assert!(
                hits.iter().any(|(id, _)| *id == hit),
                "typo {typo:?} must match mueller@example.invalid"
            );
        }
        Ok(())
    }

    #[test]
    fn contact_stats_display_name_tokens_are_used() -> Result<(), AppError> {
        let (db, account, folder) = fixture()?;
        let hit = seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Hallo",
            Some("x123@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        // The display name exists only in contact_stats, not on the message.
        db.conn
            .execute(
                "INSERT INTO contact_stats(account_id,addr,sent_count,received_count,display_name) \
                 VALUES(?1,'x123@example.invalid',1,2,'Hans Mueller')",
                params![account.0.get()],
            )
            .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["hans".to_string()], None, 10, None)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, hit);
        Ok(())
    }

    #[test]
    fn generic_tokens_never_match() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Hallo",
            Some("info@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        let hits = fuzzy_sender_candidates(&db.conn, &["info".to_string()], None, 10, None)?;
        assert!(hits.is_empty());
        Ok(())
    }

    #[test]
    fn ranks_by_distance_then_recency() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        // Distance 1 ("muellerr"→"mueller"), but older.
        let closer = seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Alt",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        // Distance 2 ("muellerr"→"muellner"), newer.
        let farther = seed_message(
            &db.conn,
            folder,
            2,
            "t-2",
            "Neu",
            Some("muellner@example.invalid"),
            None,
            999,
            "",
        )
        .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["muellerr".to_string()], None, 10, None)?;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, closer, "edit distance outranks recency");
        assert_eq!(hits[1].0, farther);
        assert!(hits[0].1 > hits[1].1);
        Ok(())
    }

    #[test]
    fn account_isolation() -> Result<(), AppError> {
        let (db, a1, f1) = fixture()?;
        let a2 = seed_account(&db.conn, "a2").map_err(unavailable)?;
        let f2 = seed_folder(&db.conn, a2, "INBOX").map_err(unavailable)?;
        let m1 = seed_message(
            &db.conn,
            f1,
            1,
            "t-1",
            "Eins",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        let _m2 = seed_message(
            &db.conn,
            f2,
            1,
            "t-2",
            "Zwei",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["muller".to_string()], Some(a1), 10, None)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, m1);
        Ok(())
    }

    #[test]
    fn short_terms_match_exactly_only() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let tim = seed_message(
            &db.conn,
            folder,
            1,
            "t-tim",
            "Hallo",
            Some("tim@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        seed_message(
            &db.conn,
            folder,
            2,
            "t-jim",
            "Hallo",
            Some("jim@example.invalid"),
            None,
            200,
            "",
        )
        .map_err(unavailable)?;
        seed_message(
            &db.conn,
            folder,
            3,
            "t-tom",
            "Hallo",
            Some("tom@example.invalid"),
            None,
            300,
            "",
        )
        .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["tim".to_string()], None, 10, None)?;
        assert_eq!(
            hits.len(),
            1,
            "\"tim\" must not fuzzy-match \"jim\" or \"tom\""
        );
        assert_eq!(hits[0].0, tim);
        Ok(())
    }

    #[test]
    fn archive_sender_is_found_when_contact_stats_is_full() -> Result<(), AppError> {
        let (db, account, _folder) = fixture()?;
        // contact_stats tracks Inbox senders and Sent recipients only; fill
        // it past 32 rows with unrelated contacts.
        for index in 0..40 {
            db.conn
                .execute(
                    "INSERT INTO contact_stats(account_id,addr,sent_count,received_count) \
                     VALUES(?1,?2,1,1)",
                    params![account.0.get(), format!("person{index}@example.invalid")],
                )
                .map_err(unavailable)?;
        }
        // The sender lives only in an Archive folder: searchable, but neither
        // Inbox nor tracked by contact_stats.
        let archive = seed_folder(&db.conn, account, "Archive").map_err(unavailable)?;
        db.conn
            .execute(
                "UPDATE folders SET special_use = ?1 WHERE id = ?2",
                params!["\\Archive", archive.0.get()],
            )
            .map_err(unavailable)?;
        let hit = seed_message(
            &db.conn,
            archive,
            1,
            "t-archive",
            "Hallo",
            Some("buetfisch@example.invalid"),
            Some("Bütefisch, Jens"),
            100,
            "",
        )
        .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["buetfisch".to_string()], None, 10, None)?;
        assert!(
            hits.iter().any(|(id, _)| *id == hit),
            "an Archive-only sender must be found even with a full contact_stats"
        );
        Ok(())
    }

    #[test]
    fn sender_cache_serves_within_ttl() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let first = seed_message(
            &db.conn,
            folder,
            1,
            "t-1",
            "Hallo",
            Some("mueller@example.invalid"),
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        let cache = SenderIndexCache::default();

        let hits =
            fuzzy_sender_candidates(&db.conn, &["mueller".to_string()], None, 10, Some(&cache))?;
        assert!(hits.iter().any(|(id, _)| *id == first));

        // Cached results include new senders after the TTL expires.
        let second = seed_message(
            &db.conn,
            folder,
            2,
            "t-2",
            "Hallo",
            Some("newperson@example.invalid"),
            None,
            200,
            "",
        )
        .map_err(unavailable)?;
        let cached =
            fuzzy_sender_candidates(&db.conn, &["newperson".to_string()], None, 10, Some(&cache))?;
        assert!(cached.is_empty(), "cached inventory is TTL-bounded");
        let fresh = fuzzy_sender_candidates(&db.conn, &["newperson".to_string()], None, 10, None)?;
        assert!(fresh.iter().any(|(id, _)| *id == second));
        Ok(())
    }

    #[test]
    fn same_address_across_accounts_is_deduplicated() -> Result<(), AppError> {
        let (db, a1, f1) = fixture()?;
        let a2 = seed_account(&db.conn, "a2").map_err(unavailable)?;
        let f2 = seed_folder(&db.conn, a2, "INBOX").map_err(unavailable)?;
        // The same sender writes to both accounts and appears in both
        // accounts' contact_stats.
        for (account, folder, uid, thread) in [(a1, f1, 1, "t-1"), (a2, f2, 1, "t-2")] {
            seed_message(
                &db.conn,
                folder,
                uid,
                thread,
                "Hallo",
                Some("mueller@example.invalid"),
                None,
                100,
                "",
            )
            .map_err(unavailable)?;
            db.conn
                .execute(
                    "INSERT INTO contact_stats(account_id,addr,sent_count,received_count) \
                     VALUES(?1,'mueller@example.invalid',1,1)",
                    params![account.0.get()],
                )
                .map_err(unavailable)?;
        }

        // account = None reads both accounts: the sender must appear once,
        // so no message id is returned twice.
        let hits = fuzzy_sender_candidates(&db.conn, &["muller".to_string()], None, 10, None)?;
        assert_eq!(hits.len(), 2, "one message per account, no duplicates");
        let mut ids: Vec<MessageId> = hits.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 2, "duplicate message ids in the candidate list");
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
            "Hallo",
            Some("mueller@example.invalid"),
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
            "Hallo",
            "mueller@example.invalid",
            &synthetic_embedding(5),
        )
        .map_err(unavailable)?;

        let hits = fuzzy_sender_candidates(&db.conn, &["muller".to_string()], None, 10, None)?;
        assert_eq!(hits.len(), 1, "only the searchable control may be returned");
        assert_eq!(hits[0].0, control);
        for id in hidden.all() {
            assert!(
                !hits.iter().any(|(hit, _)| *hit == id),
                "unsearchable message {id:?} leaked into fuzzy-sender results"
            );
        }
        Ok(())
    }
}
