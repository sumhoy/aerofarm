//! Grow contexts (§1), model draft labels (§5), manual actions (§4), outcomes (§7a).

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use sqlx::Connection;

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::settings;
use crate::util::{Q, check_slug, new_id, parse_body, q_str, q_ts};

#[derive(Deserialize)]
struct ContextIn {
    device_id: String,
    zone_id: Option<String>,
    plant_id: Option<String>,
    species: String,
    cultivar: Option<String>,
    medium: Option<String>,
    pot_size_l: Option<f64>,
    started_at: DateTime<Utc>,
    notes: Option<String>,
}

pub async fn create_context(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("contexts_write")?;
    let b: ContextIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    if b.zone_id.is_none() && b.plant_id.is_none() {
        return Err(ApiError::invalid("one of zone_id / plant_id is required"));
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO grow_contexts (context_id, device_id, zone_id, plant_id, species, cultivar, medium, pot_size_l, started_at, notes)
         VALUES ($1,$2,$3,$4,lower(trim($5)),$6,$7,$8::float8::numeric(6,2),$9,$10)",
    )
    .bind(id)
    .bind(&b.device_id)
    .bind(&b.zone_id)
    .bind(&b.plant_id)
    .bind(&b.species)
    .bind(&b.cultivar)
    .bind(&b.medium)
    .bind(b.pot_size_l)
    .bind(b.started_at)
    .bind(&b.notes)
    .execute(&mut *db)
    .await?;
    ok_target(StatusCode::CREATED, json!({"context_id": id}), id)
}

pub async fn list_contexts(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(c) FROM grow_contexts c WHERE ($1::text IS NULL OR device_id = $1) ORDER BY started_at DESC LIMIT 500",
    )
    .bind(q_str(&q, "device_id"))
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"grow_contexts": rows}))
}

#[derive(Deserialize)]
struct DraftIn {
    frame_id: Uuid,
    context_id: Uuid,
    plant_id: Option<String>,
    model_version: String,
    growth_stage: Option<String>,
    answer: Value,
}

/// A model's draft label (source model_draft). Its id is what POST /v1/suggestions refers to.
pub async fn create_draft(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("label_draft")?;
    let b: DraftIn = parse_body(&body)?;
    if p.model_version.as_deref() != Some(b.model_version.as_str()) {
        return Err(ApiError::forbidden("model_version must match the token's bound model version")
            .with_params(json!({"reason": "model_version_mismatch"})));
    }
    if !b.answer.is_object() {
        return Err(ApiError::invalid("`answer` must be a §5 Answer object"));
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO labels (label_id, frame_id, plant_id, context_id, source, model_version, growth_stage, answer)
         VALUES ($1,$2,$3,$4,'model_draft',$5,$6,$7)",
    )
    .bind(id)
    .bind(b.frame_id)
    .bind(&b.plant_id)
    .bind(b.context_id)
    .bind(&b.model_version)
    .bind(&b.growth_stage)
    .bind(&b.answer)
    .execute(&mut *db)
    .await?;
    ok_target(StatusCode::CREATED, json!({"label_id": id}), id)
}

#[derive(Deserialize)]
struct ActionIn {
    ts_utc: DateTime<Utc>,
    device_id: String,
    zone_id: Option<String>,
    plant_id: Option<String>,
    action_type: String,
    #[serde(default)]
    params: Option<Value>,
    reason: Option<String>,
    label_id: Option<Uuid>,
}

/// aHoy logs something done by hand. A change to an allow-list setting also records the new setpoint
/// (source 'manual') and ends any open suggestion for that setting as not_applied / superseded_by_manual.
pub async fn create_action(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("actions_write")?;
    let b: ActionIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    let params = b.params.clone().unwrap_or(json!({}));
    let id = new_id();
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO actions (action_id, ts_utc, device_id, zone_id, plant_id, actor, action_type, params, reason, label_id)
         VALUES ($1,$2,$3,$4,$5,'human',$6,$7,$8,$9)",
    )
    .bind(id)
    .bind(b.ts_utc)
    .bind(&b.device_id)
    .bind(&b.zone_id)
    .bind(&b.plant_id)
    .bind(&b.action_type)
    .bind(&params)
    .bind(&b.reason)
    .bind(b.label_id)
    .execute(&mut *tx)
    .await?;
    let changed = settings::settings_from_action(&b.action_type, &params);
    let mut superseded = Vec::new();
    for (setting, value) in &changed {
        sqlx::query(
            "INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,$2,$3,$4,'manual')
             ON CONFLICT (device_id, setting, ts_utc) DO UPDATE SET value = EXCLUDED.value, source = 'manual'",
        )
        .bind(&b.device_id)
        .bind(setting)
        .bind(b.ts_utc)
        .bind(value)
        .execute(&mut *tx)
        .await?;
        let ids: Vec<(Uuid, String)> = sqlx::query_as(
            "UPDATE suggestions s SET status = 'not_applied', not_applied_reason = 'superseded_by_manual',
                    decided_at = COALESCE(decided_at, now())
             FROM (SELECT suggestion_id, status AS old FROM suggestions
                   WHERE device_id = $1 AND setting = $2 AND status IN ('pending_approval','approved','sent') FOR UPDATE) o
             WHERE s.suggestion_id = o.suggestion_id RETURNING s.suggestion_id, o.old",
        )
        .bind(&b.device_id)
        .bind(setting)
        .fetch_all(&mut *tx)
        .await?;
        for (sid, old) in ids {
            sqlx::query(
                "INSERT INTO suggestion_events (suggestion_id, from_status, to_status, actor, detail) VALUES ($1,$2,'not_applied','ahoy',$3)",
            )
            .bind(sid)
            .bind(&old)
            .bind(json!({"reason": "superseded_by_manual", "action_id": id}))
            .execute(&mut *tx)
            .await?;
            superseded.push(sid);
        }
    }
    tx.commit().await?;
    ok_target(
        StatusCode::CREATED,
        json!({"action_id": id, "settings_changed": changed.iter().map(|(s, v)| json!({"setting": s, "value": v})).collect::<Vec<_>>(),
               "superseded_suggestions": superseded}),
        id,
    )
}

pub async fn list_actions(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let since = q_ts(&q, "since")?.unwrap_or(Utc::now() - chrono::Duration::days(7));
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM actions a WHERE ($1::text IS NULL OR device_id = $1) AND ts_utc >= $2 ORDER BY ts_utc DESC LIMIT 1000",
    )
    .bind(q_str(&q, "device_id"))
    .bind(since)
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"actions": rows}))
}

#[derive(Deserialize)]
struct OutcomeIn {
    label_id: Uuid,
    action_id: Option<Uuid>,
    followed: String,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    before_frame_id: Uuid,
    after_frame_id: Uuid,
    health_before: String,
    health_after: String,
    #[serde(default)]
    issues_resolved: i16,
    #[serde(default)]
    issues_new: i16,
    in_range_pct: Option<f64>,
    growth_score: Option<i16>,
    scored_by: String,
    reward: f64,
    notes: Option<String>,
}

pub async fn create_outcome(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("outcomes_write")?;
    let b: OutcomeIn = parse_body(&body)?;
    let id = new_id();
    sqlx::query(
        "INSERT INTO outcomes (outcome_id, label_id, action_id, followed, window_start, window_end, before_frame_id, after_frame_id,
           health_before, health_after, issues_resolved, issues_new, in_range_pct, growth_score, scored_by, reward, notes)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
    )
    .bind(id)
    .bind(b.label_id)
    .bind(b.action_id)
    .bind(&b.followed)
    .bind(b.window_start)
    .bind(b.window_end)
    .bind(b.before_frame_id)
    .bind(b.after_frame_id)
    .bind(&b.health_before)
    .bind(&b.health_after)
    .bind(b.issues_resolved)
    .bind(b.issues_new)
    .bind(b.in_range_pct)
    .bind(b.growth_score)
    .bind(&b.scored_by)
    .bind(b.reward)
    .bind(&b.notes)
    .execute(&mut *db)
    .await?;
    ok_target(StatusCode::CREATED, json!({"outcome_id": id}), id)
}
