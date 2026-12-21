//! Lazy K-way merge over the covering index `idx_msg_folder_effdate_thread`

//!
//! Per-folder cursors read keyset batches and advance only as needed for
//! `offset + limit` — a `limit = 1` query never materializes a whole folder.

use rusqlite::{Connection, params};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::Result;

/// One index row: `(effective_date, thread_key)` in descending order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderKeyRow {
    eff_date: i64,
    thread_key: String,
}

/// Max-heap ordering: larger `eff_date` first, then larger `thread_key`
/// (SQLite BINARY collation = UTF-8 byte order) first. This matches
/// `ORDER BY coalesce(date, internal_date, 0) DESC, thread_key DESC`.
impl Ord for FolderKeyRow {
    fn cmp(&self, other: &Self) -> Ordering {
        self.eff_date
            .cmp(&other.eff_date)
            .then_with(|| sqlite_binary_cmp(&self.thread_key, &other.thread_key))
    }
}

impl PartialOrd for FolderKeyRow {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compare two strings by UTF-8 bytes, matching SQLite's BINARY collation.
fn sqlite_binary_cmp(a: &str, b: &str) -> Ordering {
    a.as_bytes().cmp(b.as_bytes())
}

/// A heap entry: the current head row of one folder cursor plus the folder
/// index it belongs to.
#[derive(Debug)]
struct HeapEntry {
    row: FolderKeyRow,
    folder_index: usize,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.row == other.row && self.folder_index == other.folder_index
    }
}
impl Eq for HeapEntry {}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse folder_index so ties break deterministically (lower folder
        // index wins), then compare the row itself (max-heap).
        self.row
            .cmp(&other.row)
            .then_with(|| other.folder_index.cmp(&self.folder_index))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Rows per keyset batch a folder cursor pulls from the covering index.
const CURSOR_BATCH: usize = 128;

/// Lazy per-folder cursor over `(eff_date, thread_key)` rows. Reads keyset
/// batches (`WHERE (eff_date, thread_key) < last` in DESC order) and only
/// when the current batch is drained — the whole folder is never
/// materialized. Rows identical to the keyset pivot (same date AND same
/// thread key within one folder) are skipped by the pivot; that is safe
/// because the merge dedupes thread keys globally anyway.
struct FolderCursor {
    folder_id: i64,
    batch: Vec<FolderKeyRow>,
    pos: usize,
    last: Option<FolderKeyRow>,
    exhausted: bool,
}

impl FolderCursor {
    fn new(folder_id: i64) -> Self {
        Self {
            folder_id,
            batch: Vec::new(),
            pos: 0,
            last: None,
            exhausted: false,
        }
    }

    /// Next row in DESC order, refilling the keyset batch only when drained.
    fn next(&mut self, db: &Connection) -> Result<Option<FolderKeyRow>> {
        loop {
            if self.pos < self.batch.len() {
                let row = self.batch[self.pos].clone();
                self.pos += 1;
                self.last = Some(row.clone());
                return Ok(Some(row));
            }
            if self.exhausted {
                return Ok(None);
            }
            self.fill(db)?;
        }
    }

    fn fill(&mut self, db: &Connection) -> Result<()> {
        let (last_date, last_key): (Option<i64>, Option<String>) = match &self.last {
            Some(row) => (Some(row.eff_date), Some(row.thread_key.clone())),
            None => (None, None),
        };
        let mut stmt = db.prepare(
            "SELECT coalesce(date, internal_date, 0) AS eff_date, thread_key
             FROM messages
             WHERE folder_id = ?1
               AND (?2 IS NULL OR coalesce(date, internal_date, 0) < ?2
                    OR (coalesce(date, internal_date, 0) = ?2 AND thread_key < ?3))
             ORDER BY coalesce(date, internal_date, 0) DESC, thread_key DESC
             LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(
                params![self.folder_id, last_date, last_key, CURSOR_BATCH as i64],
                |r| {
                    Ok(FolderKeyRow {
                        eff_date: r.get(0)?,
                        thread_key: r.get(1)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.len() < CURSOR_BATCH {
            self.exhausted = true;
        }
        self.batch = rows;
        self.pos = 0;
        Ok(())
    }
}

/// Lazy exact date-ordered K-way descending merge across folder cursors.
/// Yields each distinct thread key once, in descending `(eff_date,
/// thread_key)` order, advancing cursors only as needed.
pub(crate) struct ThreadKeyMerge<'a> {
    db: &'a Connection,
    cursors: Vec<FolderCursor>,
    heap: BinaryHeap<HeapEntry>,
    seen: std::collections::HashSet<String>,
    /// Index rows fed into the merge (batch prefetch excluded).
    scanned: usize,
    finished: bool,
}

impl<'a> ThreadKeyMerge<'a> {
    pub(crate) fn new(db: &'a Connection, folder_ids: &[i64]) -> Result<Self> {
        let mut merge = Self {
            db,
            cursors: folder_ids.iter().map(|id| FolderCursor::new(*id)).collect(),
            heap: BinaryHeap::new(),
            seen: std::collections::HashSet::new(),
            scanned: 0,
            finished: false,
        };
        for idx in 0..merge.cursors.len() {
            merge.advance_cursor(idx)?;
        }
        Ok(merge)
    }

    fn advance_cursor(&mut self, idx: usize) -> Result<()> {
        if let Some(row) = self.cursors[idx].next(self.db)? {
            self.scanned += 1;
            self.heap.push(HeapEntry {
                row,
                folder_index: idx,
            });
        }
        Ok(())
    }

    /// Next distinct thread key, or `None` when the merge is exhausted.
    pub(crate) fn next_key(&mut self) -> Result<Option<String>> {
        if self.finished {
            return Ok(None);
        }
        loop {
            let Some(top) = self.heap.pop() else {
                self.finished = true;
                return Ok(None);
            };
            self.advance_cursor(top.folder_index)?;
            if self.seen.insert(top.row.thread_key.clone()) {
                return Ok(Some(top.row.thread_key));
            }
        }
    }

    /// Index rows fed into the merge so far (batch prefetch excluded).
    pub(crate) fn scanned(&self) -> usize {
        self.scanned
    }
}

/// Exact date-ordered K-way descending merge across the selected folder
/// cursors. Returns up to `limit` distinct thread keys in descending
/// `(eff_date, thread_key)` order, plus the number of index rows fed into
/// the merge. Cursors advance lazily — only as many rows as needed.
pub fn select_top_thread_keys(
    db: &Connection,
    folder_ids: &[i64],
    limit: usize,
) -> Result<(Vec<String>, usize)> {
    if folder_ids.is_empty() || limit == 0 {
        return Ok((Vec::new(), 0));
    }
    let mut merge = ThreadKeyMerge::new(db, folder_ids)?;
    let mut picked: Vec<String> = Vec::with_capacity(limit);
    while picked.len() < limit {
        match merge.next_key()? {
            Some(key) => picked.push(key),
            None => break,
        }
    }
    Ok((picked, merge.scanned()))
}
