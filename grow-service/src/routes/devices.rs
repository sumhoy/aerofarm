//! Pause switch (§4a), device status, sensor trust (§4b), water use.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::Utc;
use serde_json::{Value, json};
use uuid::Uuid;

use sqlx::{Connection, PgConnection};

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::checks;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::trust;
use crate::util::{Q, check_slug, q_str, q_ts};

async fn set_paused(c: &mut PgConnection, p: &Principal, device: &str, paused: bool) -> ApiResult<Response> {
    p.require("pause")?;
    check_slug("device_id", device)?;
    let mut tx = c.begin().await?;
    sqlx::query(
        "INSERT INTO device_flags (device_id, suggestions_paused, changed_at, changed_by) VALUES ($1,$2,now(),$3)
         ON CONFLICT (device_id) DO UPDATE SET suggestions_paused = EXCLUDED.suggestions_paused, changed_at = now(), changed_by = EXCLUDED.changed_by",
    )
    .bind(device)
    .bind(paused)
    .bind(&p.name)
    .execute(&mut *tx)
    .await?;
    let mut expired: Vec<Uuid> = Vec::new();
    if paused {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "UPDATE suggestions s SET status = 'expired' FROM (
               SELECT suggestion_id, status AS old FROM suggestions WHERE device_id = $1 AND status IN ('pending_approval','approved','sent') FOR UPDATE) o
             WHERE s.suggestion_id = o.suggestion_id RETURNING s.suggestion_id, o.old",
        )
        .bind(device)
        .fetch_all(&mut *tx)
        .await?;
        for (id, old) in rows {
            sqlx::query("INSERT INTO suggestion_events (suggestion_id, from_status, to_status, actor, detail) VALUES ($1,$2,'expired','ahoy','{\"reason\":\"paused\"}')")
                .bind(id)
                .bind(old)
                .execute(&mut *tx)
                .await?;
            expired.push(id);
        }
    }
    tx.commit().await?;
    ok_target(StatusCode::OK, json!({"device_id": device, "suggestions_paused": paused, "expired": expired}), device)
}

pub async fn pause(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(device): Path<String>) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    set_paused(&mut db, &p, &device, true).await
}

pub async fn resume(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(device): Path<String>) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    set_paused(&mut db, &p, &device, false).await
}

pub async fn status(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(device): Path<String>) -> ApiResult<Response> {
    p.require("read")?;
    let paused = checks::is_paused(&mut *st.pool.acquire().await?, &device).await?;
    let setpoints: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('setting', setting, 'value', value, 'ts_utc', ts_utc, 'source', source) FROM (
           SELECT DISTINCT ON (setting) * FROM setpoints WHERE device_id = $1 ORDER BY setting, ts_utc DESC) x",
    )
    .bind(&device)
    .fetch_all(&st.pool)
    .await?;
    let open: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(s) FROM suggestions s WHERE device_id = $1 AND status IN ('pending_approval','approved','sent') LIMIT 1",
    )
    .bind(&device)
    .fetch_optional(&st.pool)
    .await?;
    ok_target(
        StatusCode::OK,
        json!({"device_id": device, "suggestions_paused": paused, "setpoints": setpoints, "open_suggestion": open,
               "controller_send_enabled": st.cfg.controller_send, "actuation": "none (read and log only)"}),
        &device,
    )
}

/// Per-probe trust and the dosing flags the reservoir controller polls (§4b). Readable by aHoy, Botanist,
/// Trainer, models, and the device's own controller token. The service never doses or pauses anything
/// itself: the firmware must poll this, pause automatic dosing while a flag is false, and also pause if it
/// can't read this endpoint for more than 15 minutes.
pub async fn sensor_trust(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(device): Path<String>) -> ApiResult<Response> {
    if !(p.has("read") && p.device().is_none()) {
        p.require("sensor_trust_read")?;
        p.require_device(&device)?;
    }
    check_slug("device_id", &device)?;
    let now = Utc::now();
    let mut c = st.pool.acquire().await?;
    let mut probes = Vec::new();
    let mut flagged_ph = false;
    let mut flagged_ec = false;
    for probe in ["ph", "ec", "water_temp", "level"] {
        let last_cal: Option<Value> = sqlx::query_scalar(
            "SELECT to_jsonb(c) FROM calibration_events c WHERE device_id = $1 AND probe = $2 AND kind = 'calibration' ORDER BY ts_utc DESC LIMIT 1",
        )
        .bind(&device)
        .bind(probe)
        .fetch_optional(&mut *c)
        .await?;
        let last_check: Option<Value> = sqlx::query_scalar(
            "SELECT to_jsonb(c) FROM calibration_events c WHERE device_id = $1 AND probe = $2 AND kind = 'check' ORDER BY ts_utc DESC LIMIT 1",
        )
        .bind(&device)
        .bind(probe)
        .fetch_optional(&mut *c)
        .await?;
        let state = trust::probe_state(&mut c, &device, probe, now).await?;
        let drift_rule = trust::stale_days(probe).is_some();
        let flagged = state.is_some();
        match probe {
            "ph" => flagged_ph = flagged,
            "ec" => flagged_ec = flagged,
            _ => {}
        }
        probes.push(json!({
            "probe": probe,
            "drift_rule": drift_rule,
            "flagged": flagged,
            "state": if !drift_rule { "not_checked" } else if flagged { "suspect" } else { "ok" },
            "reason": state,
            "stale_after_days": trust::stale_days(probe),
            "check_tolerance": trust::tolerance_json(probe),
            "last_calibration": last_cal,
            "last_check": last_check,
        }));
    }
    ok_target(
        StatusCode::OK,
        json!({
            "device_id": device,
            "evaluated_at": now,
            "auto_ph_dosing_allowed": !flagged_ph,
            "auto_ec_dosing_allowed": !flagged_ec,
            "dosing": {
                "poll_every_s": trust::DOSING_POLL_S,
                "fail_safe_pause_after_s": trust::DOSING_FAIL_SAFE_S,
                "rule": "pause automatic pH dosing while auto_ph_dosing_allowed is false, and EC-based nutrient dosing while auto_ec_dosing_allowed is false; also pause both if this endpoint can't be read for more than fail_safe_pause_after_s. grow-service never doses or pauses anything itself.",
            },
            "probes": probes,
        }),
        &device,
    )
}

pub async fn water_use(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let device = q_str(&q, "device_id").ok_or_else(|| ApiError::invalid("`device_id` is required"))?;
    let since = q_ts(&q, "since")?.unwrap_or(Utc::now() - chrono::Duration::days(14));
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM daily_water_use w WHERE device_id = $1 AND day_utc >= ($2 AT TIME ZONE 'UTC')::date ORDER BY day_utc",
    )
    .bind(device)
    .bind(since)
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"device_id": device, "days": rows}))
}
