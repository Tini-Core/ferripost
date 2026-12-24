//! How the key and certificate stores write common values into their tables.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferripost_core::AccountId;
use rusqlite::Row;

pub(crate) fn to_ms(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn from_ms(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// The account a key belongs to, if any.
pub(crate) fn account(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<AccountId>> {
    let id: Option<i64> = row.get(column)?;
    Ok(id.and_then(|id| AccountId::try_from(id).ok()))
}

/// A list of texts kept as JSON.
pub(crate) fn strings(row: &Row<'_>, column: usize) -> rusqlite::Result<Vec<String>> {
    let json: String = row.get(column)?;
    Ok(serde_json::from_str(&json).unwrap_or_default())
}
