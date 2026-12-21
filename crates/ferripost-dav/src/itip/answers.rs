//! RSVP answers with a 10-second undo window (persisted, startup resume).
//!
//! Schema: `cal_invite_state` from migration 050 (keyed by `invitation_id`
//! → `invitations(id)`, columns `pending_partstat`, `pending_until`,
//! `pending_opts`, `error`, `silent`, `auto_applied`) plus `proposal` from
//! migration 055. Verified-only REPLY enforcement: automatic PARTSTAT flips
//! require `sender_domain_verified == true`.

use rusqlite::{Connection, OptionalExtension, params};

use super::Partstat;

pub const UNDO_WINDOW_MS: i64 = 10_000;

/// A row of `cal_invite_state` (migrations 050 + 055).
#[derive(Debug, Clone)]
pub struct PendingAnswer {
    pub invitation_id: i64,
    pub pending_partstat: Option<String>,
    pub pending_until: Option<i64>,
    /// JSON: `{ comment?, calendarId?, silent? }`.
    pub pending_opts: Option<String>,
    pub error: Option<String>,
    pub silent: bool,
    pub auto_applied: bool,
    pub proposal: Option<String>,
}

/// A pending answer joined with its invitation's UID / recurrence-id (the
/// durable identity used by `cal_occurrence_reply`).
#[derive(Debug, Clone)]
pub struct ExpiredAnswer {
    pub invitation_id: i64,
    pub uid: String,
    pub recurrence_id: String,
    pub partstat: String,
    pub silent: bool,
    pub pending_opts: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("answer not found")]
    NotFound,
    #[error("undo window expired")]
    Expired,
    #[error("no pending answer to undo")]
    NoPending,
}

fn row_to_answer(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingAnswer> {
    Ok(PendingAnswer {
        invitation_id: row.get("invitation_id")?,
        pending_partstat: row.get("pending_partstat")?,
        pending_until: row.get("pending_until")?,
        pending_opts: row.get("pending_opts")?,
        error: row.get("error")?,
        silent: row.get::<_, i64>("silent")? != 0,
        auto_applied: row.get::<_, i64>("auto_applied")? != 0,
        proposal: row.get("proposal")?,
    })
}

const ANSWER_COLS: &str = "invitation_id, pending_partstat, pending_until, pending_opts, \
    error, silent, auto_applied, proposal";

/// Record a pending answer (within the undo window) on an existing
/// `cal_invite_state` row (or create one). The answer is applied
/// optimistically by the caller; the pending fields allow undo until
/// `pending_until`. Non-pending state (`silent`, `auto_applied`, `error`,
/// `proposal`) is preserved.
pub fn record_pending_answer(
    db: &Connection,
    invitation_id: i64,
    partstat: Partstat,
    opts_json: Option<&str>,
    now_ms: i64,
) -> Result<(), AnswerError> {
    let pending_until = now_ms + UNDO_WINDOW_MS;
    db.execute(
        "INSERT INTO cal_invite_state (invitation_id, pending_partstat, pending_until, pending_opts)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(invitation_id) DO UPDATE SET
           pending_partstat = excluded.pending_partstat,
           pending_until = excluded.pending_until,
           pending_opts = excluded.pending_opts,
           error = NULL",
        params![invitation_id, partstat.as_str(), pending_until, opts_json],
    )?;
    Ok(())
}

/// Undo a pending answer (within the window). Clears ONLY the pending
/// fields; non-pending state (`silent`, `auto_applied`, `error`, `proposal`)
/// is preserved. Returns the previous row so the caller can restore the
/// prior calendar state.
pub fn undo_pending_answer(
    db: &Connection,
    invitation_id: i64,
    now_ms: i64,
) -> Result<PendingAnswer, AnswerError> {
    let row = db
        .query_row(
            &format!("SELECT {ANSWER_COLS} FROM cal_invite_state WHERE invitation_id = ?1"),
            [invitation_id],
            row_to_answer,
        )
        .optional()?
        .ok_or(AnswerError::NotFound)?;
    let Some(until) = row.pending_until else {
        return Err(AnswerError::NoPending);
    };
    if now_ms > until {
        return Err(AnswerError::Expired);
    }
    db.execute(
        "UPDATE cal_invite_state SET pending_partstat = NULL, pending_until = NULL, \
         pending_opts = NULL WHERE invitation_id = ?1",
        [invitation_id],
    )?;
    Ok(row)
}

/// Resume answers whose undo window expired while the app was closed.
///
/// In ONE transaction: read the expired pending answers (joined with their
/// invitation's UID/recurrence-id), transfer each to the durable
/// `cal_occurrence_reply` ledger, then clear the pending fields. Non-pending
/// state on `cal_invite_state` is preserved. Returns the transferred answers
/// so the caller can perform the remaining durable work (calendar write,
/// REPLY mail) with the guarantee that the answer itself is already durable.
pub fn resume_expired_answers(
    db: &Connection,
    now_ms: i64,
) -> Result<Vec<ExpiredAnswer>, AnswerError> {
    let tx = db.unchecked_transaction()?;
    let rows: Vec<ExpiredAnswer> = {
        let mut stmt = tx.prepare(
            "SELECT s.invitation_id, i.uid, COALESCE(i.recurrence_id, ''), \
                    s.pending_partstat, s.silent, s.pending_opts
             FROM cal_invite_state s
             JOIN invitations i ON i.id = s.invitation_id
             WHERE s.pending_until IS NOT NULL AND s.pending_until <= ?1 \
               AND s.pending_partstat IS NOT NULL",
        )?;
        stmt.query_map([now_ms], |row| {
            Ok(ExpiredAnswer {
                invitation_id: row.get(0)?,
                uid: row.get(1)?,
                recurrence_id: row.get(2)?,
                partstat: row.get(3)?,
                silent: row.get::<_, i64>(4)? != 0,
                pending_opts: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    for row in &rows {
        // Transfer to the durable ledger (migration 056).
        tx.execute(
            "INSERT INTO cal_occurrence_reply (uid, recurrence_id, partstat, silent, answered_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(uid, recurrence_id) DO UPDATE SET
               partstat = excluded.partstat, silent = excluded.silent,
               answered_at = excluded.answered_at",
            params![
                row.uid,
                row.recurrence_id,
                row.partstat,
                row.silent as i64,
                now_ms
            ],
        )?;
        // Clear pending fields; preserve non-pending state.
        tx.execute(
            "UPDATE cal_invite_state SET pending_partstat = NULL, pending_until = NULL, \
             pending_opts = NULL WHERE invitation_id = ?1",
            [row.invitation_id],
        )?;
    }
    tx.commit()?;
    Ok(rows)
}

/// All currently-pending answers (undo still possible).
pub fn list_pending_answers(
    db: &Connection,
    now_ms: i64,
) -> Result<Vec<PendingAnswer>, AnswerError> {
    let mut stmt = db.prepare(&format!(
        "SELECT {ANSWER_COLS} FROM cal_invite_state \
         WHERE pending_until IS NOT NULL AND pending_until > ?1 ORDER BY pending_until"
    ))?;
    let rows: Vec<PendingAnswer> = stmt
        .query_map([now_ms], row_to_answer)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Record a delivery error on the held answer (shown on the card).
pub fn record_answer_error(
    db: &Connection,
    invitation_id: i64,
    error: &str,
) -> Result<(), AnswerError> {
    let msg: String = error.chars().take(500).collect();
    db.execute(
        "UPDATE cal_invite_state SET error = ?1 WHERE invitation_id = ?2",
        params![msg, invitation_id],
    )?;
    Ok(())
}

/// Whether an incoming REPLY may be applied automatically.
///
/// Security requirement: requires `sender_domain_verified == true`
/// (aligned DMARC/DKIM from a trusted `authserv-id`) AND the sender address
/// matching the ATTENDEE whose PARTSTAT would change. Unverified replies are
/// flagged for user confirmation instead of silently flipping PARTSTAT.
pub fn may_auto_apply_reply(
    sender_email: &str,
    attendee_email: &str,
    sender_domain_verified: bool,
) -> ReplyApplication {
    if !sender_domain_verified {
        return ReplyApplication::NeedsConfirmation;
    }
    if !sender_email.eq_ignore_ascii_case(attendee_email) {
        return ReplyApplication::NeedsConfirmation;
    }
    ReplyApplication::AutoApply
}

/// Whether an incoming organizer REQUEST may be applied automatically.
pub fn may_auto_apply_request(
    sender_email: &str,
    organizer_email: &str,
    sender_domain_verified: bool,
) -> ReplyApplication {
    if !sender_domain_verified {
        return ReplyApplication::NeedsConfirmation;
    }
    if !sender_email.eq_ignore_ascii_case(organizer_email) {
        return ReplyApplication::NeedsConfirmation;
    }
    ReplyApplication::AutoApply
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyApplication {
    AutoApply,
    NeedsConfirmation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_reply_from_attendee_auto_applies() {
        assert_eq!(
            may_auto_apply_reply("bob@example.com", "bob@example.com", true),
            ReplyApplication::AutoApply
        );
    }

    #[test]
    fn unverified_reply_needs_confirmation() {
        assert_eq!(
            may_auto_apply_reply("bob@example.com", "bob@example.com", false),
            ReplyApplication::NeedsConfirmation
        );
    }

    #[test]
    fn verified_reply_from_wrong_sender_needs_confirmation() {
        assert_eq!(
            may_auto_apply_reply("mallory@evil.com", "bob@example.com", true),
            ReplyApplication::NeedsConfirmation
        );
    }

    #[test]
    fn verified_request_from_organizer_auto_applies() {
        assert_eq!(
            may_auto_apply_request("alice@example.com", "alice@example.com", true),
            ReplyApplication::AutoApply
        );
        assert_eq!(
            may_auto_apply_request("alice@example.com", "alice@example.com", false),
            ReplyApplication::NeedsConfirmation
        );
        assert_eq!(
            may_auto_apply_request("mallory@evil.com", "alice@example.com", true),
            ReplyApplication::NeedsConfirmation
        );
    }
}
