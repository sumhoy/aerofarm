//! Alerts (§4a): aHoy lists and acks; models raise info/warn; only the server raises critical.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::util::{Q, check_slug, new_id, parse_body, q_bool, q_str};

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("alerts_read")?;
    let open = q_bool(&q, "open")?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM alerts a WHERE ($1::bool IS NULL OR (acked_at IS NULL) = $1) AND ($2::text IS NULL OR device_id = $2)
           AND ($3::text IS NULL OR kind = $3)
         ORDER BY created_at DESC LIMIT 500",
    )
    .bind(open)
    .bind(q_str(&q, "device_id"))
    .bind(q_str(&q, "kind"))
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"alerts": rows}))
}

#[derive(Deserialize)]
struct AlertIn {
    device_id: String,
    zone_id: Option<String>,
    kind: String,
    severity: String,
    message: String,
    frame_id: Option<Uuid>,
}

pub async fn create(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("alert_raise")?;
    let b: AlertIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    if !matches!(b.severity.as_str(), "info" | "warn") {
        return Err(ApiError::forbidden("models may raise info or warn alerts only").with_params(json!({"reason": "severity"})));
    }
    if !matches!(b.kind.as_str(), "growth_issue" | "root_check" | "other") {
        return Err(ApiError::invalid("models may raise growth_issue, root_check or other"));
    }
    if b.message.trim().is_empty() || b.message.len() > 1000 {
        return Err(ApiError::invalid("`message` must be 1..=1000 characters"));
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO alerts (alert_id, device_id, zone_id, raised_by, kind, severity, message, frame_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(id)
    .bind(&b.device_id)
    .bind(&b.zone_id)
    .bind(&p.name)
    .bind(&b.kind)
    .bind(&b.severity)
    .bind(&b.message)
    .bind(b.frame_id)
    .execute(&mut *db)
    .await?;
    ok_target(StatusCode::CREATED, json!({"alert_id": id}), id)
}

#[derive(Deserialize, Default)]
struct AckIn {
    note: Option<String>,
}

pub async fn ack(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(id): Path<String>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("alerts_ack")?;
    let id: Uuid = id.parse().map_err(|_| ApiError::invalid("id must be a UUID"))?;
    let b: AckIn = if body.is_empty() { AckIn::default() } else { parse_body(&body)? };
    let row: Option<Value> = sqlx::query_scalar(
        "UPDATE alerts SET acked_by = 'ahoy', acked_at = now(), ack_note = $2 WHERE alert_id = $1 AND acked_at IS NULL RETURNING to_jsonb(alerts)",
    )
    .bind(id)
    .bind(&b.note)
    .fetch_optional(&mut *db)
    .await?;
    match row {
        Some(r) => ok_target(StatusCode::OK, r, id),
        None => Err(ApiError::conflict("invalid_state", "alert not found or already acked").with_target(id)),
    }
}
