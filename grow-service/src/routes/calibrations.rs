//! §4b probe calibrations and checks. Logging one re-applies the drift rules to that device's readings.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::trust;
use crate::util::{Q, check_slug, new_id, parse_body, q_str};

#[derive(Deserialize)]
struct CalibrationIn {
    device_id: String,
    probe: String,
    kind: String,
    ts_utc: DateTime<Utc>,
    reference_values: Value,
    measured_before: Option<f64>,
    measured_after: Option<f64>,
    offset_value: Option<f64>,
    slope: Option<f64>,
    notes: Option<String>,
}

pub async fn create(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("calibrations_write")?;
    let who = p.human().ok_or_else(|| ApiError::forbidden("calibrations are logged by aHoy or Botanist"))?;
    let b: CalibrationIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    if !matches!(b.probe.as_str(), "ph" | "ec" | "water_temp" | "level") {
        return Err(ApiError::invalid("`probe` must be ph, ec, water_temp or level"));
    }
    if !b.reference_values.is_object() {
        return Err(ApiError::invalid("`reference_values` must be an object, e.g. {\"buffers\": [4.0, 7.0]} or {\"ref\": 1.413}"));
    }
    if b.ts_utc > Utc::now() + chrono::Duration::minutes(5) {
        return Err(ApiError::invalid("`ts_utc` is in the future"));
    }
    let passed = match b.kind.as_str() {
        "calibration" => None,
        "check" => {
            let reference = b.reference_values.get("ref").and_then(Value::as_f64)
                .ok_or_else(|| ApiError::invalid("a check needs reference_values.ref"))?;
            let measured = b.measured_before.ok_or_else(|| ApiError::invalid("a check needs measured_before (the probe reading)"))?;
            trust::check_passed(&b.probe, reference, measured)
        }
        _ => return Err(ApiError::invalid("`kind` must be calibration or check")),
    };
    let id = new_id();
    sqlx::query(
        "INSERT INTO calibration_events (calibration_id, device_id, probe, kind, ts_utc, reference_values, measured_before, measured_after,
            offset_value, slope, passed, performed_by, notes)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(&b.device_id)
    .bind(&b.probe)
    .bind(&b.kind)
    .bind(b.ts_utc)
    .bind(&b.reference_values)
    .bind(b.measured_before)
    .bind(b.measured_after)
    .bind(b.offset_value)
    .bind(b.slope)
    .bind(passed)
    .bind(who)
    .bind(&b.notes)
    .execute(&mut *db)
    .await?;
    // re-apply drift rules from this event onward
    let reasons = trust::reflag(&mut db, &b.device_id, b.ts_utc, None).await?;
    let alerts = trust::raise_alerts(&mut db, &b.device_id, &reasons).await?;
    ok_target(
        StatusCode::CREATED,
        json!({"calibration_id": id, "passed": passed, "drift_reasons_after": reasons, "alerts_raised": alerts}),
        id,
    )
}

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(c) FROM calibration_events c WHERE ($1::text IS NULL OR device_id = $1) AND ($2::text IS NULL OR probe = $2)
         ORDER BY ts_utc DESC LIMIT 500",
    )
    .bind(q_str(&q, "device_id"))
    .bind(q_str(&q, "probe"))
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"calibrations": rows}))
}
