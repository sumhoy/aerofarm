//! Background work: expire suggestions past their approval deadline, re-read evals.jsonl, run the 48 h shadow
//! comparison. Nothing here talks to a controller. Each job runs in one transaction together with its
//! `activity_log` row (principal `server`, channel `internal`).

use std::time::Duration;

use serde_json::json;
use sqlx::{Connection, PgConnection};

use crate::activity::log_internal;
use crate::{AppState, evals, shadow};

/// pending_approval past approval_deadline → expired. Returns how many. Runs in the caller's transaction
/// (a savepoint) or its own.
pub async fn expire_due(c: &mut PgConnection) -> Result<u64, sqlx::Error> {
    let mut tx = c.begin().await?;
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "UPDATE suggestions SET status = 'expired' WHERE status = 'pending_approval' AND approval_deadline < now() RETURNING suggestion_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    for id in &ids {
        sqlx::query(
            "INSERT INTO suggestion_events (suggestion_id, from_status, to_status, actor, detail) VALUES ($1,'pending_approval','expired','server','{\"reason\":\"approval_deadline\"}')",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    if !ids.is_empty() {
        log_internal(&mut *tx, "expire_suggestions", None, &json!({"expired": ids})).await?;
    }
    tx.commit().await?;
    Ok(ids.len() as u64)
}

/// The 48 h shadow comparison in its own transaction, logged when it compared anything.
pub async fn compare_shadow(c: &mut PgConnection) -> Result<usize, sqlx::Error> {
    let mut tx = c.begin().await?;
    let n = shadow::compare_due(&mut tx).await?;
    if n > 0 {
        log_internal(&mut *tx, "shadow_compare", None, &json!({"compared": n})).await?;
    }
    tx.commit().await?;
    Ok(n)
}

async fn tick_once(st: &AppState, tick: u64) -> Result<(), sqlx::Error> {
    let mut c = st.pool.acquire().await?;
    if let Err(e) = expire_due(&mut c).await {
        tracing::warn!(error = %e, "expire task failed");
    }
    if st.cfg.evals_poll_s > 0
        && tick.is_multiple_of(st.cfg.evals_poll_s.max(10) / 10)
        && let Err(e) = evals::sync(st, &mut c).await
    {
        tracing::warn!(error = %e, "evals sync failed");
    }
    if tick.is_multiple_of(60) {
        match compare_shadow(&mut c).await {
            Ok(n) if n > 0 => tracing::info!(n, "shadow rows compared"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "shadow compare failed"),
        }
    }
    Ok(())
}

pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        let mut tick: u64 = 0;
        loop {
            if let Err(e) = tick_once(&st, tick).await {
                tracing::warn!(error = %e, "background tick failed");
            }
            tick = tick.wrapping_add(1);
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
}
