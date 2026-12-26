//! GET /v1/activity (aHoy): activity_log newest first, cursor paging (cursor = last log_id of the page).

use axum::extract::{Query, State};
use axum::response::Response;
use axum::Extension;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::Principal;
use crate::error::{ApiResult, ok};
use crate::util::{Q, q_limit, q_str, q_ts, q_uuid};

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("activity_read")?;
    let limit = q_limit(&q, 100, 100)?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM activity_log a
         WHERE ($1::timestamptz IS NULL OR ts_utc >= $1) AND ($2::timestamptz IS NULL OR ts_utc < $2)
           AND ($3::text IS NULL OR principal = $3) AND ($4::text IS NULL OR outcome = $4) AND ($5::text IS NULL OR route = $5)
           AND ($6::uuid IS NULL OR log_id < $6) AND ($7::text IS NULL OR target_id = $7)
         ORDER BY log_id DESC LIMIT $8",
    )
    .bind(q_ts(&q, "since")?)
    .bind(q_ts(&q, "until")?)
    .bind(q_str(&q, "principal"))
    .bind(q_str(&q, "outcome"))
    .bind(q_str(&q, "route"))
    .bind(q_uuid(&q, "cursor")?)
    .bind(q_str(&q, "target_id"))
    .bind(limit)
    .fetch_all(&st.pool)
    .await?;
    let next = if rows.len() as i64 == limit { rows.last().and_then(|r| r["log_id"].as_str()).map(str::to_owned) } else { None };
    ok(json!({"items": rows, "next_cursor": next}))
}
