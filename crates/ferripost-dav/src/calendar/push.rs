//! Push side of calendar sync: upload pending local ops (`cal_pending_ops`)
//! to the CalDAV server with versioned edits and crash-safe conflict /
//! exhaustion handling.
//!
//! Versioned edits: the uploaded payload is the op's own stored ICS
//! (its edit revision, hashed). On success, pending protection is cleared
//! ONLY when the op's current stored revision still matches the uploaded one
//! — a newer local edit that coalesced during the delayed PUT stays pending.
//! On conflict or attempt exhaustion the local ICS snapshot and the remote
//! outcome are persisted in ONE SQLite transaction before pending protection
//! is released, so a local create never loses its only copy.

use rusqlite::{Connection, OptionalExtension};

use crate::dav::client::DavError;
use crate::itip::record_schedule_status;

use super::repo::{self, CalAccountRow, CalendarRow, PendingOpRow};
use super::sync::{CalendarServer, SyncFailure, object_url};

const PERMANENT_STATUS: [u16; 4] = [403, 405, 409, 415];

/// Sending the change again would fail the same way.
fn is_permanent(error: &DavError) -> bool {
    match error {
        DavError::Unsupported(_) => true,
        error => error
            .status()
            .is_some_and(|status| PERMANENT_STATUS.contains(&status)),
    }
}

/// Outcome of pushing a single op.
pub enum PushOutcome {
    Pushed,
    Conflict { reason: &'static str },
    Dead { reason: &'static str },
}

/// Fetch the server version of a resource without applying it. Returns
/// `None` when the resource no longer exists there.
async fn fetch_server_version(
    server: &impl CalendarServer,
    cal: &CalendarRow,
    href: &str,
) -> Result<Option<(String, Option<String>)>, SyncFailure> {
    let url = object_url(cal, href)?;
    match server.read(&url).await {
        Ok((text, etag)) => Ok(Some((text, etag))),
        Err(DavError::Http { status, .. }) if status == 404 || status == 410 => Ok(None),
        Err(e) => Err(SyncFailure::Dav(e)),
    }
}

/// Push one pending op to the server.
pub async fn push_op(
    db: &Connection,
    server: &impl CalendarServer,
    _account: &CalAccountRow,
    op: &PendingOpRow,
    cal: &CalendarRow,
    now_ms: i64,
) -> Result<PushOutcome, SyncFailure> {
    let obj = match op.object_id {
        Some(id) => repo::get_object(db, id)?,
        None => None,
    };
    let url = object_url(cal, &op.href)?;

    if op.kind == "delete" {
        match server.remove(&url, op.base_etag.as_deref()).await {
            Ok(_) => {
                let tx = db.unchecked_transaction()?;
                if let Some(o) = &obj {
                    repo::delete_object(&tx, o.id)?;
                }
                repo::delete_pending_op(&tx, op.id)?;
                tx.commit()?;
                return Ok(PushOutcome::Pushed);
            }
            Err(DavError::Http { status, .. }) if status == 404 || status == 410 => {
                let tx = db.unchecked_transaction()?;
                if let Some(o) = &obj {
                    repo::delete_object(&tx, o.id)?;
                }
                repo::delete_pending_op(&tx, op.id)?;
                tx.commit()?;
                return Ok(PushOutcome::Pushed);
            }
            Err(DavError::Http { status: 412, .. }) => {
                // Server state changed: adopt remote + record conflict in ONE
                // transaction; the local ICS snapshot stays in the op row.
                let remote = fetch_server_version(server, cal, &op.href).await?;
                let tx = db.unchecked_transaction()?;
                match &remote {
                    Some((text, etag)) => {
                        repo::upsert_object(
                            &tx,
                            &repo::UpsertObjectInput {
                                calendar_id: cal.id,
                                href: &op.href,
                                etag: etag.as_deref(),
                                ics: text,
                                pending_op: None,
                            },
                        )?;
                    }
                    None => {
                        if let Some(o) = &obj {
                            repo::delete_object(&tx, o.id)?;
                        }
                    }
                }
                repo::mark_op_dead(
                    &tx,
                    op.id,
                    if remote.is_some() {
                        "conflict"
                    } else {
                        "deleted-on-server"
                    },
                    "Server-Version geändert",
                    op.ics.as_deref(),
                )?;
                tx.commit()?;
                return Ok(PushOutcome::Conflict {
                    reason: if remote.is_some() {
                        "conflict"
                    } else {
                        "deleted-on-server"
                    },
                });
            }
            Err(e) => return Err(SyncFailure::Dav(e)),
        }
    }

    // The payload to upload is the op's OWN stored ICS (its edit revision),
    // not the (possibly newer) cal_objects row.
    let Some(upload_payload) = op
        .ics
        .clone()
        .or_else(|| obj.as_ref().map(|o| o.ics.clone()))
    else {
        repo::delete_pending_op(db, op.id)?;
        return Ok(PushOutcome::Pushed);
    };
    let uploaded_hash = repo::ics_revision_hash(&upload_payload);

    let Some(obj) = obj else {
        // Object was removed locally in the meantime; the op's stored ICS
        // snapshot remains as the recoverable copy.
        repo::delete_pending_op(db, op.id)?;
        return Ok(PushOutcome::Pushed);
    };

    let result = server
        .write(
            &url,
            &upload_payload,
            if op.kind == "update" {
                op.base_etag.as_deref()
            } else {
                None
            },
            op.kind == "create",
        )
        .await;

    match result {
        Ok(written) => {
            let (final_etag, stored) = (written.etag, written.ics);
            let href = written.href.unwrap_or_else(|| op.href.clone());
            let tx = db.unchecked_transaction()?;
            if href != op.href {
                // An attempt whose answer got lost had made the event, and a
                // sync since then may have fetched it.
                let fetched: Option<(i64, bool)> = tx
                    .query_row(
                        "SELECT id, pending_op IS NOT NULL FROM cal_objects
                         WHERE calendar_id = ?1 AND href = ?2 AND id != ?3",
                        rusqlite::params![cal.id, href, obj.id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                match fetched {
                    // The user went on with that copy. What was sent now is on
                    // the server, so theirs is the one to keep.
                    Some((_, true)) => {
                        repo::delete_pending_op(&tx, op.id)?;
                        repo::delete_object(&tx, obj.id)?;
                        tx.commit()?;
                        return Ok(PushOutcome::Pushed);
                    }
                    Some((id, false)) => repo::delete_object(&tx, id)?,
                    None => {}
                }
                tx.execute(
                    "UPDATE cal_objects SET href = ?1 WHERE id = ?2",
                    rusqlite::params![href, obj.id],
                )?;
            }
            // Re-read the op's CURRENT stored revision: did a newer local
            // edit coalesce while the PUT was in flight?
            let current_ics: Option<String> = tx
                .query_row(
                    "SELECT ics FROM cal_pending_ops WHERE id = ?1",
                    [op.id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let still_current = current_ics
                .as_deref()
                .is_some_and(|cur| repo::ics_revision_hash(cur) == uploaded_hash);
            if still_current {
                // The uploaded revision is still the latest: acknowledge it.
                repo::upsert_object(
                    &tx,
                    &repo::UpsertObjectInput {
                        calendar_id: cal.id,
                        href: &href,
                        etag: final_etag.as_deref(),
                        ics: stored.as_deref().unwrap_or(&upload_payload),
                        pending_op: None,
                    },
                )?;
                if let Some(stored) = &stored {
                    record_schedule_status(&tx, stored, now_ms)?;
                }
                super::failed_creates::clear_cal_create_failed(&tx, obj.id)?;
                repo::delete_pending_op(&tx, op.id)?;
            } else {
                // A newer edit coalesced during the PUT: keep it pending for
                // the next push. Record the server's new ETag as the base for
                // the next attempt; pending protection stays in place.
                // The event exists on the server now, so what is left is an
                // update of it.
                tx.execute(
                    "UPDATE cal_objects SET etag = ?1,
                       pending_op = CASE pending_op WHEN 'create' THEN 'update' ELSE pending_op END
                     WHERE id = ?2",
                    rusqlite::params![final_etag, obj.id],
                )?;
                tx.execute(
                    "UPDATE cal_pending_ops SET base_etag = ?1, href = ?2,
                       kind = CASE kind WHEN 'create' THEN 'update' ELSE kind END
                     WHERE id = ?3",
                    rusqlite::params![final_etag, href, op.id],
                )?;
            }
            tx.commit()?;
            Ok(PushOutcome::Pushed)
        }
        Err(DavError::Http { status: 412, .. }) => {
            // Conflict: persist the local ICS snapshot AND the remote state
            // in ONE transaction before releasing pending protection.
            let remote = fetch_server_version(server, cal, &op.href).await?;
            let tx = db.unchecked_transaction()?;
            match &remote {
                Some((text, etag)) => {
                    repo::upsert_object(
                        &tx,
                        &repo::UpsertObjectInput {
                            calendar_id: cal.id,
                            href: &op.href,
                            etag: etag.as_deref(),
                            ics: text,
                            pending_op: None,
                        },
                    )?;
                }
                None => {
                    repo::delete_object(&tx, obj.id)?;
                }
            }
            repo::mark_op_dead(
                &tx,
                op.id,
                if remote.is_some() {
                    "conflict"
                } else {
                    "deleted-on-server"
                },
                if op.kind == "create" {
                    "Ressource existiert bereits"
                } else {
                    "If-Match fehlgeschlagen"
                },
                Some(&upload_payload),
            )?;
            tx.commit()?;
            Ok(PushOutcome::Conflict {
                reason: if remote.is_some() {
                    "conflict"
                } else {
                    "deleted-on-server"
                },
            })
        }
        Err(error) if is_permanent(&error) => {
            // Permanent failure: persist the local ICS snapshot in the dead
            // op row BEFORE releasing pending protection (one transaction).
            // A local create keeps its object row and is marked in
            // `cal_failed_creates` so subsequent syncs do not re-fetch its
            // nonexistent href or delete the user's only local copy.
            let tx = db.unchecked_transaction()?;
            let reason = match error.status() {
                Some(status) => format!("HTTP {status}"),
                None => error.to_string(),
            };
            repo::mark_op_dead(&tx, op.id, "forbidden", &reason, Some(&upload_payload))?;
            tx.execute(
                "UPDATE cal_objects SET etag = NULL, pending_op = NULL WHERE id = ?1",
                [obj.id],
            )?;
            if op.kind == "create" {
                super::failed_creates::mark_cal_create_failed(&tx, obj.id, &reason, now_ms)?;
            }
            tx.execute("UPDATE calendars SET ctag = NULL WHERE id = ?1", [cal.id])?;
            tx.commit()?;
            Ok(PushOutcome::Dead {
                reason: "forbidden",
            })
        }
        Err(DavError::PartlyDone { etag, source }) => {
            // The rest goes on top of what the server has now. Without this
            // the next attempt would take our own steps for a conflict.
            db.execute(
                "UPDATE cal_pending_ops SET base_etag = ?1 WHERE id = ?2 AND kind = 'update'",
                rusqlite::params![etag, op.id],
            )?;
            Err(SyncFailure::Dav(*source))
        }
        Err(e) => Err(SyncFailure::Dav(e)),
    }
}

/// Upload all pending local changes for an account. Network/auth errors
/// abort without burning attempts. On attempt exhaustion the local ICS
/// snapshot is persisted in the dead op row in the SAME transaction that
/// releases pending protection — an exhausted create never loses its copy.
pub async fn push_pending_ops(
    db: &Connection,
    server: &impl CalendarServer,
    account: &CalAccountRow,
    now_ms: i64,
) -> Result<usize, SyncFailure> {
    let ops = repo::list_pending_ops(db, account.id, now_ms)?;
    let mut pushed = 0;
    for op in &ops {
        let Some(cal) = repo::get_calendar(db, op.calendar_id)? else {
            repo::delete_pending_op(db, op.id)?;
            continue;
        };
        match push_op(db, server, account, op, &cal, now_ms).await {
            Ok(PushOutcome::Pushed) => pushed += 1,
            Ok(PushOutcome::Conflict { .. }) | Ok(PushOutcome::Dead { .. }) => pushed += 1,
            Err(SyncFailure::Dav(e)) if e.stops_sync() => return Err(e.into()),
            Err(e) => {
                // Burn an attempt; mark dead after MAX_CAL_OP_ATTEMPTS.
                let attempts = op.attempts + 1;
                let msg = e.to_string();
                if attempts >= repo::MAX_CAL_OP_ATTEMPTS {
                    let tx = db.unchecked_transaction()?;
                    // Persist the recoverable local ICS snapshot FIRST.
                    repo::mark_op_dead(&tx, op.id, "attempts", &msg, op.ics.as_deref())?;
                    if let Some(obj_id) = op.object_id
                        && let Ok(Some(o)) = repo::get_object(&tx, obj_id)
                    {
                        // Release pending protection but NEVER delete a local
                        // create's object row — mark it in `cal_failed_creates`
                        // so subsequent syncs neither re-fetch its nonexistent
                        // href nor wipe the user's only local copy.
                        tx.execute(
                            "UPDATE cal_objects SET etag = NULL, pending_op = NULL WHERE id = ?1",
                            [o.id],
                        )?;
                        if op.kind == "create" {
                            super::failed_creates::mark_cal_create_failed(&tx, o.id, &msg, now_ms)?;
                        }
                    }
                    tx.execute("UPDATE calendars SET ctag = NULL WHERE id = ?1", [cal.id])?;
                    tx.commit()?;
                } else {
                    repo::increment_op_attempts(db, op.id, attempts, &msg)?;
                }
            }
        }
    }
    Ok(pushed)
}
