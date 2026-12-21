//! The AI stage loop: bounded extractive-summary housekeeping that respects
//! `privacy.localOnly` and `pgp.aiPolicy`, scheduled through the two-lane
//! resource gate so background work never jumps in front of the user.
//! Review 4 fixes: the extractive summary runs OUTSIDE the global write
//! transaction (P2 #19) and the loop is supervised (P1-14).

use std::sync::Arc;

use ferripost_core::{AppError, Lane, TwoLanePriorityGate};
use tokio_util::sync::CancellationToken;

use super::super::services::LiveAppServices;
use super::{
    AI_BATCH_LIMIT, AI_HOUSEKEEPING_INTERVAL, SUPERVISE_MIN_BACKOFF, setting_flag, supervise,
};

/// One housekeeping pass: summarizes up to [`AI_BATCH_LIMIT`] unsummarized
/// messages. The extractive summary is computed OUTSIDE the write
/// transaction (P2 #19) — only the final `UPDATE` runs inside `db.write`.
async fn ai_housekeeping_pass(
    services: &Arc<LiveAppServices>,
    gate: &Arc<TwoLanePriorityGate>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let local_only = setting_flag(services, "privacy.localOnly");
    let policy = services
        .db()
        .read(|conn| Ok(ferripost_ai::triage::pgp_ai_policy(conn)))
        .unwrap_or(ferripost_core::AiPolicy::Off);
    if local_only || policy == ferripost_core::AiPolicy::Off {
        return Ok(());
    }
    let ids = services
        .db()
        .read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id FROM messages WHERE ai_summary IS NULL ORDER BY date DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map([AI_BATCH_LIMIT], |row| row.get::<_, i64>(0))?;
            rows.collect::<Result<Vec<_>, _>>()
        })
        .map_err(|_| AppError::Unavailable)?;
    for id in ids {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let Ok(_permit) = gate.acquire_lane(Lane::Background, cancel).await else {
            break;
        };
        // P2 #19: load input and compute the summary OUTSIDE db.write.
        let summary = services
            .db()
            .read(|conn| {
                let input = ferripost_ai::triage::load_input(conn, id)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                Ok(ferripost_ai::triage::extractive_summary(
                    input.subject.as_deref(),
                    Some(&input.body),
                ))
            })
            .map_err(|_| AppError::Unavailable)?;
        // Only the final UPDATE runs inside the write transaction.
        services
            .db()
            .write(|tx| {
                tx.execute(
                    "UPDATE messages SET ai_summary = ?1 WHERE id = ?2",
                    rusqlite::params![summary, id],
                )?;
                Ok(())
            })
            .map_err(|_| AppError::Unavailable)?;
    }
    Ok(())
}

/// The AI stage loop. Supervised (P1-14): a transient error backs off and
/// re-enters.
pub(crate) async fn run_ai_loop(services: Arc<LiveAppServices>, cancel: CancellationToken) {
    let gate = Arc::new(TwoLanePriorityGate::new(
        ferripost_ai::resource_gate::LOCAL_LLM_POLICY,
    ));
    let mut backoff = SUPERVISE_MIN_BACKOFF;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let result = ai_housekeeping_pass(&services, &gate, &cancel).await;
        if !supervise(&cancel, &mut backoff, "ai", result).await {
            return;
        }
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(AI_HOUSEKEEPING_INTERVAL) => {}
        }
    }
}
