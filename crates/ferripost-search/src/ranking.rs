//! Reciprocal Rank Fusion over the three channels and two-stage thread
//! deduplication.

use ferripost_core::{AppError, MessageId, SearchHit};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

use crate::searchable::SEARCHABLE_JOIN_AND_WHERE;
use crate::unavailable;

/// RRF constant: rank 1 contributes `weight / (60 + 1)`.
pub const RRF_K: f32 = 60.0;
/// Channel weights tuned on the ranking fixtures: exact fulltext
/// matches must not be diluted by the broad semantic candidate list.
pub const FTS_WEIGHT: f32 = 1.3;
pub const VECTOR_WEIGHT: f32 = 1.0;
pub const SENDER_WEIGHT: f32 = 1.1;

/// One ranked channel list feeding the fusion. `hits` is in rank order,
/// best first; duplicates within a list are counted once.
pub struct ChannelList {
    pub weight: f32,
    pub hits: Vec<MessageId>,
}

/// Reciprocal Rank Fusion combines ranked lists without forcing BM25 and
/// vector distances onto a supposedly common scale. Returns `(message,
/// score)` sorted descending by fused score; ties break by best rank, then
/// message id.
pub fn reciprocal_rank_fusion(lists: &[ChannelList]) -> Vec<(MessageId, f32)> {
    struct Fused {
        score: f32,
        best_rank: usize,
    }
    let mut fused: HashMap<MessageId, Fused> = HashMap::new();
    for list in lists {
        let mut seen = HashSet::new();
        for (index, id) in list.hits.iter().enumerate() {
            if !seen.insert(id) {
                continue;
            }
            let rank = index + 1;
            let entry = fused.entry(*id).or_insert(Fused {
                score: 0.0,
                best_rank: rank,
            });
            entry.score += list.weight / (RRF_K + rank as f32);
            entry.best_rank = entry.best_rank.min(rank);
        }
    }
    let mut ranked: Vec<(MessageId, f32, usize)> = fused
        .into_iter()
        .map(|(id, fused)| (id, fused.score, fused.best_rank))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked
        .into_iter()
        .map(|(id, score, _)| (id, score))
        .collect()
}

/// Stage 2 of the search: collapse the fused message ranking to one hit per
/// thread. Threads keep the position of their highest-scoring message
/// (`ranked` must be sorted descending by score), but the returned
/// representative is the NEWEST matching message of the thread — users search
/// for "the mail from Friday", so an older long message winning BM25 must not
/// mask it. Unsearchable candidates (drafts, Drafts/Junk/Spam/Trash folders)
/// are dropped here as a second line of defense, so they can never represent
/// a thread even if a channel leaked them. At most `limit` threads are
/// returned.
pub fn dedupe_by_thread(
    conn: &Connection,
    ranked: &[(MessageId, f32)],
    limit: usize,
) -> Result<Vec<SearchHit>, AppError> {
    if ranked.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    // Stage 2a: resolve only thread keys and dates for the candidates,
    // applying the shared searchable filter.
    let mut meta: HashMap<MessageId, (String, i64)> = HashMap::new();
    for chunk in ranked.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT m.id, m.thread_key, coalesce(m.date, m.internal_date, 0) \
             FROM messages m {SEARCHABLE_JOIN_AND_WHERE} m.id IN ({placeholders})"
        );
        let ids: Vec<i64> = chunk.iter().map(|(id, _)| id.0.get()).collect();
        let mut stmt = conn.prepare(&sql).map_err(unavailable)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(unavailable)?;
        for row in rows {
            let (rowid, thread_key, date) = row.map_err(unavailable)?;
            let Ok(id) = MessageId::try_from(rowid) else {
                continue;
            };
            meta.insert(id, (thread_key, date));
        }
    }

    // Stage 2b: group by thread in rank order; the first sighting carries the
    // thread's best score, the newest date carries the representative.
    let mut order: Vec<String> = Vec::new();
    let mut best_score: HashMap<String, f32> = HashMap::new();
    let mut representative: HashMap<String, (MessageId, i64)> = HashMap::new();
    for (id, score) in ranked {
        let Some((thread_key, date)) = meta.get(id) else {
            // Stale candidate without a backing message: skip.
            continue;
        };
        match representative.get_mut(thread_key) {
            None => {
                order.push(thread_key.clone());
                best_score.insert(thread_key.clone(), *score);
                representative.insert(thread_key.clone(), (*id, *date));
            }
            Some((rep_id, rep_date)) => {
                if *date > *rep_date {
                    *rep_id = *id;
                    *rep_date = *date;
                }
            }
        }
    }

    Ok(order
        .into_iter()
        .take(limit)
        .filter_map(|thread_key| {
            let (id, _) = representative.get(&thread_key)?;
            let score = best_score.get(&thread_key)?;
            Some(SearchHit {
                message: *id,
                score: *score,
                by_words: false,
                by_meaning: false,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{seed_account, seed_folder, seed_message};
    use ferripost_core::AccountId;
    use ferripost_test_harness::TestDb;
    use std::num::NonZeroI64;

    fn id(raw: i64) -> MessageId {
        MessageId(NonZeroI64::new(raw).expect("positive test id"))
    }

    #[test]
    fn rrf_combines_weighted_ranks() {
        let lists = vec![
            ChannelList {
                weight: FTS_WEIGHT,
                hits: vec![id(1), id(2)],
            },
            ChannelList {
                weight: VECTOR_WEIGHT,
                hits: vec![id(2), id(1)],
            },
            ChannelList {
                weight: SENDER_WEIGHT,
                hits: vec![id(1)],
            },
        ];
        let fused = reciprocal_rank_fusion(&lists);
        // Message 1: 1.3/61 + 1.0/62 + 1.1/61; message 2: 1.3/62 + 1.0/61.
        let score1 = FTS_WEIGHT / 61.0 + VECTOR_WEIGHT / 62.0 + SENDER_WEIGHT / 61.0;
        let score2 = FTS_WEIGHT / 62.0 + VECTOR_WEIGHT / 61.0;
        assert_eq!(fused.len(), 2);
        assert_eq!(fused[0].0, id(1));
        assert!((fused[0].1 - score1).abs() < 1e-6);
        assert_eq!(fused[1].0, id(2));
        assert!((fused[1].1 - score2).abs() < 1e-6);
        assert!(fused[0].1 > fused[1].1, "multi-channel message wins");
    }

    #[test]
    fn rrf_deduplicates_within_a_list() {
        let lists = vec![ChannelList {
            weight: 1.0,
            hits: vec![id(1), id(1), id(2)],
        }];
        let fused = reciprocal_rank_fusion(&lists);
        assert_eq!(fused.len(), 2);
        // id(1) counts once at rank 1, not twice.
        assert!((fused[0].1 - 1.0 / 61.0).abs() < 1e-6);
    }

    fn fixture() -> Result<(TestDb, AccountId, ferripost_core::FolderId), AppError> {
        let db = TestDb::open_in_memory().map_err(|_| AppError::Unavailable)?;
        let account = seed_account(&db.conn, "a").map_err(unavailable)?;
        let folder = seed_folder(&db.conn, account, "INBOX").map_err(unavailable)?;
        Ok((db, account, folder))
    }

    #[test]
    fn thread_dedupe_keeps_best_rank_and_newest_message() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let old = seed_message(
            &db.conn,
            folder,
            1,
            "thread-1",
            "garten alpha",
            None,
            None,
            100,
            "",
        )
        .map_err(unavailable)?;
        let new = seed_message(
            &db.conn,
            folder,
            2,
            "thread-1",
            "garten bravo",
            None,
            None,
            200,
            "",
        )
        .map_err(unavailable)?;
        let other = seed_message(
            &db.conn,
            folder,
            3,
            "thread-2",
            "garten delta",
            None,
            None,
            150,
            "",
        )
        .map_err(unavailable)?;

        // Ranked by score: old first (best thread score), then other, then new.
        let ranked = vec![(old, 0.9_f32), (other, 0.8_f32), (new, 0.7_f32)];
        let hits = dedupe_by_thread(&db.conn, &ranked, 10)?;
        assert_eq!(hits.len(), 2, "one hit per thread");
        // Thread 1 keeps its best score (0.9 from the old message)…
        assert_eq!(hits[0].score, 0.9);
        // …but displays the NEWEST matching message of the thread.
        assert_eq!(hits[0].message, new);
        assert_eq!(hits[1].message, other);
        assert_eq!(hits[1].score, 0.8);

        // Limit applies to threads, not messages.
        let hits = dedupe_by_thread(&db.conn, &ranked, 1)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, new);
        Ok(())
    }

    #[test]
    fn thread_dedupe_skips_stale_candidates() -> Result<(), AppError> {
        let (db, _account, folder) = fixture()?;
        let live = seed_message(
            &db.conn, folder, 1, "thread-1", "garten", None, None, 100, "",
        )
        .map_err(unavailable)?;
        let ranked = vec![(id(999_999), 0.9_f32), (live, 0.8_f32)];
        let hits = dedupe_by_thread(&db.conn, &ranked, 10)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message, live);
        Ok(())
    }

    #[test]
    fn thread_dedupe_excludes_unsearchable_messages() -> Result<(), AppError> {
        let (db, account, folder) = fixture()?;
        let live = seed_message(
            &db.conn, folder, 1, "thread-1", "garten", None, None, 100, "",
        )
        .map_err(unavailable)?;
        // A newer message in the SAME thread, but in a Trash folder matched
        // by special_use only — it outranks `live` yet must never represent
        // the thread.
        let trash = seed_folder(&db.conn, account, "[Gmail]/Trash").map_err(unavailable)?;
        db.conn
            .execute(
                "UPDATE folders SET special_use = ?1 WHERE id = ?2",
                rusqlite::params!["\\Trash", trash.0.get()],
            )
            .map_err(unavailable)?;
        let trashed = seed_message(
            &db.conn, trash, 2, "thread-1", "garten", None, None, 200, "",
        )
        .map_err(unavailable)?;
        // A whole thread that lives only in a Junk folder must disappear.
        let junk = seed_folder(&db.conn, account, "[Gmail]/Junk").map_err(unavailable)?;
        db.conn
            .execute(
                "UPDATE folders SET special_use = ?1 WHERE id = ?2",
                rusqlite::params!["\\Junk", junk.0.get()],
            )
            .map_err(unavailable)?;
        let junked = seed_message(&db.conn, junk, 3, "thread-2", "garten", None, None, 300, "")
            .map_err(unavailable)?;

        let ranked = vec![(trashed, 0.9_f32), (live, 0.8_f32), (junked, 0.7_f32)];
        let hits = dedupe_by_thread(&db.conn, &ranked, 10)?;
        assert_eq!(hits.len(), 1, "unsearchable threads must not surface");
        assert_eq!(hits[0].message, live);
        assert_eq!(hits[0].score, 0.8);
        Ok(())
    }
}
