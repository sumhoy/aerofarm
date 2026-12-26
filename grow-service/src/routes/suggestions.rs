//! §4a suggestions: create (active qwen_vl model only), list, approve/reject with re-check, send (disabled),
//! controller ack (records a readback; nothing is ever sent from here).

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use sqlx::{Connection, PgConnection};

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::checks::{self, CheckReq, Mode};
use crate::error::{ApiError, ApiResult, LogInfo, Outcome, logged, ok, ok_target};
use crate::settings;
use crate::tasks::expire_due;
use crate::util::{Q, check_sha256, check_slug, new_id, parse_body, q_str, q_ts, q_uuid};

#[derive(Deserialize)]
struct SuggestionIn {
    device_id: String,
    zone_id: Option<String>,
    setting: String,
    proposed_value: f64,
    model_reason: String,
    label_id: Uuid,
    frame_id: Uuid,
    prompt_sha256: String,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    model_version: String,
    batch_id: Uuid,
}

/// The token must be bound to the currently active qwen_vl version (§4b).
async fn require_active_qwen(c: &mut PgConnection, p: &Principal) -> ApiResult<String> {
    p.require("suggest")?;
    let not_active = || {
        ApiError::forbidden("only the active qwen_vl model may post suggestions; shadow models use /v1/shadow/suggestions")
            .with_params(json!({"reason": "not_active_model", "model_version": p.model_version}))
    };
    let Some(v) = &p.model_version else { return Err(not_active()) };
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM model_versions WHERE model_version = $1 AND kind = 'qwen_vl' AND status = 'active')",
    )
    .bind(v)
    .fetch_one(&mut *c)
    .await?;
    if active { Ok(v.clone()) } else { Err(not_active()) }
}

async fn insert_event(
    ex: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    from: Option<&str>,
    to: &str,
    actor: &str,
    detail: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO suggestion_events (suggestion_id, from_status, to_status, actor, detail) VALUES ($1,$2,$3,$4,$5)")
        .bind(id)
        .bind(from)
        .bind(to)
        .bind(actor)
        .bind(detail)
        .execute(ex)
        .await
        .map(|_| ())
}

async fn suggestion_json(c: &mut PgConnection, id: Uuid) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT to_jsonb(s) FROM suggestions s WHERE suggestion_id = $1").bind(id).fetch_optional(&mut *c).await
}

pub async fn create(State(st): State<AppState>, Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    let bound = require_active_qwen(&mut db, &p).await?;
    let b: SuggestionIn = parse_body(&body)?;
    if b.model_version != bound {
        return Err(ApiError::forbidden("model_version must match the token's bound model version")
            .with_params(json!({"reason": "model_version_mismatch"})));
    }
    check_slug("device_id", &b.device_id)?;
    check_sha256("prompt_sha256", &b.prompt_sha256)?;
    if b.model_reason.trim().is_empty() || b.model_reason.len() > 500 {
        return Err(ApiError::invalid("`model_reason` must be 1..=500 characters"));
    }
    if !b.proposed_value.is_finite() {
        return Err(ApiError::invalid("`proposed_value` must be a number"));
    }
    // rate limit: N suggestions per device per UTC day
    let today: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM suggestions WHERE device_id = $1 AND created_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'",
    )
    .bind(&b.device_id)
    .fetch_one(&mut *db)
    .await?;
    if today >= st.cfg.suggestions_per_device_day {
        let secs_to_midnight = {
            let now = Utc::now();
            let next = (now.date_naive() + chrono::Duration::days(1)).and_hms_opt(0, 0, 0).expect("midnight").and_utc();
            (next - now).num_seconds().max(1) as u64
        };
        return Err(ApiError::rate(secs_to_midnight, format!("{} suggestions already today for {}", today, b.device_id))
            .with_target(&b.device_id));
    }
    // label must be a model draft for this frame; its stage picks the limits row
    let label = sqlx::query("SELECT frame_id, growth_stage, answer->>'growth_stage' AS answer_stage FROM labels WHERE label_id = $1")
        .bind(b.label_id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| ApiError::invalid("label_id not found"))?;
    let label_frame: Uuid = label.get("frame_id");
    if label_frame != b.frame_id {
        return Err(ApiError::invalid("label_id belongs to a different frame"));
    }
    let stage: Option<String> = label.get::<Option<String>, _>("growth_stage").or(label.get("answer_stage"));

    let check = checks::run(
        &mut db,
        &CheckReq {
            device_id: &b.device_id,
            zone_id: b.zone_id.as_deref(),
            setting: &b.setting,
            proposed: b.proposed_value,
            stage: stage.as_deref(),
            exclude: None,
            mode: Mode::Create,
        },
    )
    .await?;

    let id = new_id();
    let status = if check.passed() { "pending_approval" } else { "rejected_by_limits" };
    let mut tx = db.begin().await?;
    let ins = sqlx::query(
        "INSERT INTO suggestions (suggestion_id, device_id, zone_id, batch_id, model_version, label_id, frame_id, prompt_sha256,
            window_start, window_end, setting, current_value, proposed_value, model_reason, limit_id, limit_violation, check_detail,
            status, approval_deadline)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,
                 CASE WHEN $18 = 'pending_approval' THEN now() + interval '6 hours' END)",
    )
    .bind(id)
    .bind(&b.device_id)
    .bind(&b.zone_id)
    .bind(b.batch_id)
    .bind(&b.model_version)
    .bind(b.label_id)
    .bind(b.frame_id)
    .bind(&b.prompt_sha256)
    .bind(b.window_start)
    .bind(b.window_end)
    .bind(&b.setting)
    .bind(check.current_value)
    .bind(b.proposed_value)
    .bind(&b.model_reason)
    .bind(check.limit_id)
    .bind(check.violation)
    .bind(check.detail())
    .bind(status)
    .execute(&mut *tx)
    .await;
    if let Err(sqlx::Error::Database(db)) = &ins
        && db.code().as_deref() == Some("23505")
    {
        // raced with another open suggestion: record as another_open
        tx.rollback().await?;
        return Err(ApiError::conflict("another_open", "this device already has an open suggestion"));
    }
    ins?;
    insert_event(&mut *tx, id, None, status, "model", &json!({"check": check.detail()})).await?;
    if check.root_check {
        sqlx::query(
            "INSERT INTO alerts (alert_id, device_id, zone_id, raised_by, kind, severity, message, frame_id, suggestion_id, detail)
             VALUES ($1,$2,$3,'server','root_check','warn',$4,$5,$6,$7)",
        )
        .bind(new_id())
        .bind(&b.device_id)
        .bind(&b.zone_id)
        .bind("A second 'more water' mist change within 48 h was blocked. Please check the roots, nozzles and pressure instead of shortening the interval again.")
        .bind(b.frame_id)
        .bind(id)
        .bind(json!({"guard": check.failed_guard}))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let row = suggestion_json(&mut db, id).await?.unwrap_or(Value::Null);
    let outcome = if check.passed() { Outcome::Ok } else { Outcome::RefusedLimits };
    Ok(logged(
        StatusCode::CREATED,
        json!({"suggestion": row, "check": check.detail(), "root_check_alert": check.root_check}),
        LogInfo { outcome: Some(outcome), target_id: Some(id.to_string()), detail: json!({"status": status, "violation": check.violation, "note": check.note}), ..Default::default() },
    ))
}

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    if p.device().is_some() {
        return Err(ApiError::forbidden("device tokens can't list suggestions"));
    }
    let mut c = st.pool.acquire().await?;
    expire_due(&mut c).await?;
    // models see only their own suggestions
    let own_version = if p.is_model() { Some(p.model_version.clone().unwrap_or_default()) } else { None };
    let status = q_str(&q, "status");
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(s) FROM suggestions s
         WHERE ($1::text IS NULL OR status = $1) AND ($2::uuid IS NULL OR batch_id = $2) AND ($3::timestamptz IS NULL OR created_at >= $3)
           AND ($4::text IS NULL OR device_id = $4) AND ($5::text IS NULL OR model_version = $5)
         ORDER BY created_at DESC LIMIT 500",
    )
    .bind(status)
    .bind(q_uuid(&q, "batch_id")?)
    .bind(q_ts(&q, "since")?)
    .bind(q_str(&q, "device_id"))
    .bind(own_version)
    .fetch_all(&mut *c)
    .await?;
    // pending ones: add the frame, the limits row, a fresh guard evaluation, and the sensor window summary
    let mut out = Vec::with_capacity(rows.len());
    for mut s in rows {
        if s["status"] == "pending_approval" {
            let id: Uuid = s["suggestion_id"].as_str().and_then(|x| x.parse().ok()).unwrap_or_default();
            if let Ok(extra) = pending_detail(&mut c, id, &s).await {
                s["review"] = extra;
            }
        }
        out.push(s);
    }
    ok(json!({"suggestions": out}))
}

async fn pending_detail(c: &mut PgConnection, id: Uuid, s: &Value) -> Result<Value, sqlx::Error> {
    let frame: Option<Value> = sqlx::query_scalar("SELECT to_jsonb(f) FROM frames f JOIN suggestions s USING (frame_id) WHERE s.suggestion_id = $1")
        .bind(id)
        .fetch_optional(&mut *c)
        .await?;
    let limit: Option<Value> = sqlx::query_scalar("SELECT to_jsonb(l) FROM limits l JOIN suggestions s USING (limit_id) WHERE s.suggestion_id = $1")
        .bind(id)
        .fetch_optional(&mut *c)
        .await?;
    let window: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('n_readings', count(*), 'n_ok', count(*) FILTER (WHERE quality = 'ok'),
           'temp_c_mean', avg(temp_c) FILTER (WHERE quality = 'ok'), 'temp_c_max', max(temp_c) FILTER (WHERE quality = 'ok'),
           'rh_pct_mean', avg(rh_pct) FILTER (WHERE quality = 'ok'), 'water_temp_c_max', max(water_temp_c) FILTER (WHERE quality = 'ok'),
           'ec_ms_cm_mean', avg(ec_ms_cm) FILTER (WHERE quality = 'ok' AND ec_quality = 'ok'),
           'ph_mean', avg(ph) FILTER (WHERE quality = 'ok' AND ph_quality = 'ok'),
           'n_ph_flagged', count(*) FILTER (WHERE ph_quality = 'suspect'), 'n_ec_flagged', count(*) FILTER (WHERE ec_quality = 'suspect'))
         FROM sensor_readings r JOIN suggestions s ON r.device_id = s.device_id AND r.ts_utc BETWEEN s.window_start AND s.window_end
         WHERE s.suggestion_id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *c)
    .await?;
    let device = s["device_id"].as_str().unwrap_or("");
    let setting = s["setting"].as_str().unwrap_or("");
    let proposed = s["proposed_value"].as_f64().unwrap_or(f64::NAN);
    let stage: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(l.growth_stage, l.answer->>'growth_stage') FROM labels l JOIN suggestions s USING (label_id) WHERE s.suggestion_id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *c)
    .await?
    .flatten();
    let now = checks::run(
        &mut *c,
        &CheckReq { device_id: device, zone_id: s["zone_id"].as_str(), setting, proposed, stage: stage.as_deref(), exclude: Some(id), mode: Mode::Shadow },
    )
    .await?;
    Ok(json!({"frame": frame, "limit": limit, "sensor_window": window, "check_now": now.detail()}))
}

fn parse_id(id: &str) -> ApiResult<Uuid> {
    id.parse().map_err(|_| ApiError::invalid("id must be a UUID"))
}

pub async fn get_one(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Response> {
    p.require("read")?;
    let id = parse_id(&id)?;
    let s = suggestion_json(&mut *st.pool.acquire().await?, id).await?.ok_or_else(|| ApiError::not_found("suggestion").with_target(id))?;
    if p.is_model() && s["model_version"].as_str() != p.model_version.as_deref() {
        return Err(ApiError::not_found("suggestion").with_target(id));
    }
    ok_target(StatusCode::OK, s, id)
}

pub async fn events(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Response> {
    p.require("read")?;
    let id = parse_id(&id)?;
    if p.is_model() {
        let mine: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM suggestions WHERE suggestion_id = $1 AND model_version = $2)")
            .bind(id)
            .bind(&p.model_version)
            .fetch_one(&st.pool)
            .await?;
        if !mine {
            return Err(ApiError::not_found("suggestion").with_target(id));
        }
    }
    let rows: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(e) FROM suggestion_events e WHERE suggestion_id = $1 ORDER BY ts_utc")
        .bind(id)
        .fetch_all(&st.pool)
        .await?;
    ok_target(StatusCode::OK, json!({"events": rows}), id)
}

#[derive(Deserialize, Default)]
struct DecisionIn {
    reason: Option<String>,
}

pub async fn approve(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(id): Path<String>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("approve")?;
    let id = parse_id(&id)?;
    let d: DecisionIn = if body.is_empty() { DecisionIn::default() } else { parse_body(&body)? };
    expire_due(&mut db).await?;
    let s = sqlx::query(
        "SELECT s.status, s.device_id, s.zone_id, s.setting, s.proposed_value::float8 AS proposed,
                COALESCE(l.growth_stage, l.answer->>'growth_stage') AS stage
         FROM suggestions s JOIN labels l USING (label_id) WHERE s.suggestion_id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| ApiError::not_found("suggestion").with_target(id))?;
    let status: String = s.get("status");
    if status != "pending_approval" {
        // keep_writes: an expiry done just above stays recorded
        return Err(ApiError::conflict("invalid_state", format!("suggestion is {status}, not pending_approval")).with_target(id).keep_writes());
    }
    let device: String = s.get("device_id");
    let zone: Option<String> = s.get("zone_id");
    let setting: String = s.get("setting");
    let stage: Option<String> = s.get("stage");
    let check = checks::run(
        &mut db,
        &CheckReq {
            device_id: &device,
            zone_id: zone.as_deref(),
            setting: &setting,
            proposed: s.get("proposed"),
            stage: stage.as_deref(),
            exclude: Some(id),
            mode: Mode::Recheck,
        },
    )
    .await?;
    let mut tx = db.begin().await?;
    if !check.passed() {
        let n = sqlx::query(
            "UPDATE suggestions SET status = 'rejected_by_limits', limit_violation = $2, check_detail = $3, approval_deadline = NULL
             WHERE suggestion_id = $1 AND status = 'pending_approval'",
        )
        .bind(id)
        .bind(check.violation)
        .bind(check.detail())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 1 {
            insert_event(&mut *tx, id, Some("pending_approval"), "rejected_by_limits", "server", &json!({"at": "approve", "check": check.detail()})).await?;
        }
        tx.commit().await?;
        return Err(ApiError::limits("limits re-checked at approval and one failed", check.conflict_params()).with_target(id).keep_writes());
    }
    let n = sqlx::query(
        "UPDATE suggestions SET status = 'approved', decided_by = 'ahoy', decided_at = now(), decision_reason = $2, check_detail = $3
         WHERE suggestion_id = $1 AND status = 'pending_approval'",
    )
    .bind(id)
    .bind(&d.reason)
    .bind(check.detail())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n != 1 {
        tx.rollback().await?;
        return Err(ApiError::conflict("invalid_state", "suggestion changed while approving").with_target(id));
    }
    insert_event(&mut *tx, id, Some("pending_approval"), "approved", "ahoy", &json!({"reason": d.reason, "check": check.detail()})).await?;
    tx.commit().await?;
    let row = suggestion_json(&mut db, id).await?;
    ok_target(
        StatusCode::OK,
        json!({"suggestion": row, "note": "approved; it stays approved: this service never sends anything to a controller"}),
        id,
    )
}

pub async fn reject(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(id): Path<String>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("approve")?;
    let id = parse_id(&id)?;
    let d: DecisionIn = if body.is_empty() { DecisionIn::default() } else { parse_body(&body)? };
    let mut tx = db.begin().await?;
    let n = sqlx::query(
        "UPDATE suggestions SET status = 'rejected', decided_by = 'ahoy', decided_at = now(), decision_reason = $2
         WHERE suggestion_id = $1 AND status = 'pending_approval'",
    )
    .bind(id)
    .bind(&d.reason)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n != 1 {
        tx.rollback().await?;
        let exists = suggestion_json(&mut db, id).await?.is_some();
        return Err(if exists {
            ApiError::conflict("invalid_state", "only a pending_approval suggestion can be rejected").with_target(id)
        } else {
            ApiError::not_found("suggestion").with_target(id)
        });
    }
    insert_event(&mut *tx, id, Some("pending_approval"), "rejected", "ahoy", &json!({"reason": d.reason})).await?;
    tx.commit().await?;
    ok_target(StatusCode::OK, json!({"suggestion": suggestion_json(&mut db, id).await?}), id)
}

/// The `approved → sent` step. Deliberately not implemented: with GROW_CONTROLLER_SEND off (default) it says
/// so; with it on it still refuses, because no controller integration exists. The suggestion stays approved.
pub async fn send(State(st): State<AppState>, Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(id): Path<String>) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("approve")?;
    let id = parse_id(&id)?;
    suggestion_json(&mut db, id).await?.ok_or_else(|| ApiError::not_found("suggestion").with_target(id))?;
    let msg = if st.cfg.controller_send {
        "sending disabled: GROW_CONTROLLER_SEND is on, but no controller integration is implemented"
    } else {
        "sending disabled (GROW_CONTROLLER_SEND is off)"
    };
    Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "sending_disabled", msg).with_target(id))
}

#[derive(Deserialize)]
struct AckIn {
    suggestion_id: Uuid,
    applied_value: Option<f64>,
    ok: bool,
    reason: Option<String>,
}

/// Controller confirmation for a `sent` suggestion. Since nothing is ever sent, this answers 409 today; it
/// exists so the controller side can be built later.
pub async fn controller_ack(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(device_id): Path<String>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("controller_ack")?;
    p.require_device(&device_id)?;
    let b: AckIn = parse_body(&body)?;
    let s = sqlx::query(
        "SELECT s.status, s.setting, s.device_id, s.proposed_value::float8 AS proposed, l.apply_tolerance::float8 AS tol
         FROM suggestions s LEFT JOIN limits l USING (limit_id) WHERE s.suggestion_id = $1",
    )
    .bind(b.suggestion_id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| ApiError::not_found("suggestion").with_target(b.suggestion_id))?;
    let dev: String = s.get("device_id");
    if dev != device_id {
        return Err(ApiError::forbidden("suggestion belongs to another device").with_target(b.suggestion_id));
    }
    let status: String = s.get("status");
    if status != "sent" {
        return Err(ApiError::conflict("invalid_state", format!("suggestion is {status}, not sent")).with_target(b.suggestion_id));
    }
    let setting: String = s.get("setting");
    let proposed: f64 = s.get("proposed");
    let tol: f64 = s.get::<Option<f64>, _>("tol").unwrap_or(0.0);
    let mut tx = db.begin().await?;
    let within = b.applied_value.is_some_and(|v| (v - proposed).abs() <= tol + settings::EPS);
    if b.ok && within {
        let v = b.applied_value.unwrap_or(proposed);
        let (atype, params) = settings::action_for_setting(&setting, v);
        let action_id = new_id();
        sqlx::query(
            "INSERT INTO actions (action_id, ts_utc, device_id, actor, action_type, params, reason, suggestion_id)
             VALUES ($1, now(), $2, 'automation', $3, $4, 'suggestion applied (controller readback)', $5)",
        )
        .bind(action_id)
        .bind(&device_id)
        .bind(atype)
        .bind(&params)
        .bind(b.suggestion_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,$2,now(),$3,'controller_readback') ON CONFLICT DO NOTHING")
            .bind(&device_id)
            .bind(&setting)
            .bind(v)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE suggestions SET status = 'applied', applied_at = now(), applied_value = $2, action_id = $3 WHERE suggestion_id = $1")
            .bind(b.suggestion_id)
            .bind(v)
            .bind(action_id)
            .execute(&mut *tx)
            .await?;
        insert_event(&mut *tx, b.suggestion_id, Some("sent"), "applied", "controller", &json!({"applied_value": v})).await?;
    } else {
        let reason = if !b.ok { "controller_refused" } else { "readback_out_of_tolerance" };
        sqlx::query("UPDATE suggestions SET status = 'not_applied', not_applied_reason = $2, applied_value = $3 WHERE suggestion_id = $1")
            .bind(b.suggestion_id)
            .bind(reason)
            .bind(b.applied_value)
            .execute(&mut *tx)
            .await?;
        insert_event(&mut *tx, b.suggestion_id, Some("sent"), "not_applied", "controller", &json!({"reason": reason, "controller_reason": b.reason})).await?;
    }
    tx.commit().await?;
    ok_target(StatusCode::OK, json!({"suggestion": suggestion_json(&mut db, b.suggestion_id).await?}), b.suggestion_id)
}
