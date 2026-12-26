//! §4b shadow runs: a shadow model's would-be suggestions, checked like real ones and never shown or sent.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::checks::{self, CheckReq, Mode};
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::settings;
use crate::shadow as sh;
use crate::util::{Q, check_sha256, check_slug, new_id, parse_body, q_bool, q_limit, q_str, q_ts, utc_day};

#[derive(Deserialize)]
struct ShadowIn {
    device_id: String,
    zone_id: Option<String>,
    frame_id: Uuid,
    prompt_sha256: String,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    model_version: String,
    answer: Value,
    /// Optional; when absent it is taken from answer.recommendation (one setting, or no_change).
    setting: Option<String>,
    proposed_value: Option<f64>,
    model_reason: Option<String>,
}

pub async fn create(State(st): State<AppState>, Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("shadow")?;
    let not_shadow = || {
        ApiError::forbidden("only a token bound to a model version in shadow may post shadow suggestions")
            .with_params(json!({"reason": "not_shadow_model", "model_version": p.model_version}))
    };
    let Some(bound) = p.model_version.clone() else { return Err(not_shadow()) };
    let is_shadow: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM model_versions WHERE model_version = $1 AND status = 'shadow')")
        .bind(&bound)
        .fetch_one(&mut *db)
        .await?;
    if !is_shadow {
        return Err(not_shadow());
    }
    let b: ShadowIn = parse_body(&body)?;
    if b.model_version != bound {
        return Err(ApiError::forbidden("model_version must match the token's bound model version")
            .with_params(json!({"reason": "model_version_mismatch"})));
    }
    check_slug("device_id", &b.device_id)?;
    check_sha256("prompt_sha256", &b.prompt_sha256)?;
    if !b.answer.is_object() {
        return Err(ApiError::invalid("`answer` must be a §5 Answer object"));
    }
    let frame = sqlx::query("SELECT device_id, ts_utc FROM frames WHERE frame_id = $1")
        .bind(b.frame_id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| ApiError::invalid("frame_id not found"))?;
    let frame_dev: String = frame.get("device_id");
    let frame_ts: DateTime<Utc> = frame.get("ts_utc");
    if frame_dev != b.device_id {
        return Err(ApiError::invalid("frame belongs to another device"));
    }
    let split = st.splits.split_of(&frame_dev, utc_day(frame_ts));

    let target = match (&b.setting, b.proposed_value) {
        (Some(s), Some(v)) => Some((s.clone(), v)),
        (Some(_), None) | (None, Some(_)) => return Err(ApiError::invalid("give both setting and proposed_value, or neither")),
        (None, None) => settings::setting_from_answer(&b.answer),
    };
    let stage = b.answer.get("growth_stage").and_then(Value::as_str);
    let (would, check) = match &target {
        None => ("no_change", None),
        Some((s, v)) => {
            let c = checks::run(
                &mut db,
                &CheckReq { device_id: &b.device_id, zone_id: b.zone_id.as_deref(), setting: s, proposed: *v, stage, exclude: None, mode: Mode::Shadow },
            )
            .await?;
            (if c.passed() { "pending_approval" } else { "rejected_by_limits" }, Some(c))
        }
    };
    let reason = b.model_reason.clone().or_else(|| {
        b.answer.pointer("/recommendation/rationale").and_then(Value::as_str).map(str::to_owned)
    });
    let id = new_id();
    let r = sqlx::query(
        "INSERT INTO shadow_suggestions (shadow_id, model_version, device_id, zone_id, frame_id, prompt_sha256, window_start, window_end,
            answer, setting, current_value, proposed_value, model_reason, limit_id, would_status, limit_violation, check_detail, split)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)",
    )
    .bind(id)
    .bind(&bound)
    .bind(&b.device_id)
    .bind(&b.zone_id)
    .bind(b.frame_id)
    .bind(&b.prompt_sha256)
    .bind(b.window_start)
    .bind(b.window_end)
    .bind(&b.answer)
    .bind(target.as_ref().map(|t| t.0.clone()))
    .bind(check.as_ref().and_then(|c| c.current_value))
    .bind(target.as_ref().map(|t| t.1))
    .bind(&reason)
    .bind(check.as_ref().and_then(|c| c.limit_id))
    .bind(would)
    .bind(check.as_ref().and_then(|c| c.violation))
    .bind(check.as_ref().map(|c| c.detail()).unwrap_or(json!({})))
    .bind(&split)
    .execute(&mut *db)
    .await;
    if let Err(sqlx::Error::Database(db)) = &r
        && db.code().as_deref() == Some("23505")
    {
        return Err(ApiError::conflict("duplicate", "this model version already has a shadow suggestion for this frame and zone"));
    }
    r?;
    let row: Option<Value> = sqlx::query_scalar("SELECT to_jsonb(s) FROM shadow_suggestions s WHERE shadow_id = $1")
        .bind(id)
        .fetch_optional(&mut *db)
        .await?;
    ok_target(StatusCode::CREATED, json!({"shadow_suggestion": row, "shown_to_ahoy": false, "sent": false}), id)
}

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("shadow_read")?;
    let trainable = q_bool(&q, "trainable")?.unwrap_or(false);
    let limit = q_limit(&q, 500, 5000)?;
    // the test filter is applied at read time from the current split file, not from the write-time snapshot
    let (test_devs, test_days) = if trainable { st.splits.test_days() } else { (vec![], vec![]) };
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(s) FROM shadow_suggestions s JOIN frames f USING (frame_id)
         WHERE ($1::text IS NULL OR s.model_version = $1) AND ($2::timestamptz IS NULL OR s.created_at >= $2)
           AND ($3::text IS NULL OR s.device_id = $3)
           AND (NOT $4 OR (s.split <> 'test' AND NOT EXISTS (
                 SELECT 1 FROM unnest($5::text[], $6::date[]) AS t(dev, day)
                 WHERE t.dev = f.device_id AND t.day = (f.ts_utc AT TIME ZONE 'UTC')::date)))
         ORDER BY s.created_at DESC LIMIT $7",
    )
    .bind(q_str(&q, "model_version"))
    .bind(q_ts(&q, "since")?)
    .bind(q_str(&q, "device_id"))
    .bind(trainable)
    .bind(&test_devs)
    .bind(&test_days)
    .bind(limit)
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"trainable_only": trainable, "shadow_suggestions": rows}))
}

pub async fn report(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("shadow_read")?;
    let v = q_str(&q, "model_version").ok_or_else(|| ApiError::invalid("`model_version` is required"))?;
    let mut c = st.pool.begin().await?;
    let r = sh::report(&mut c, v).await?;
    c.commit().await?;
    let mut r = r.ok_or_else(|| ApiError::not_found("model version").with_target(v))?;
    let missing: Vec<&str> = crate::evals::missing_scores(&r).into_iter().map(|(who, _)| who).collect();
    r["promotion_gate"] = json!({
        "min_hours": st.cfg.shadow_min_hours,
        "min_shadow_answers": st.cfg.shadow_min_count,
        "answers_counted": "every shadow answer, including no_change",
        "score_not_worse_than": if r["active"].is_null() { "base" } else { "active" },
        "scores_required": "the candidate and the side it is compared with must both have an outcome score; a missing score refuses the promote line",
        "missing_scores": missing,
        "base_model": "comparison only: a promote line for a base model is refused, and the database refuses an active base",
        "only_promotable": "a non-base version in shadow whose evals.jsonl training row has candidate=true",
    });
    ok_target(StatusCode::OK, r, v)
}
