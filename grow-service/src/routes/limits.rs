//! GET /v1/limits (display) and PUT /v1/limits (aHoy or Botanist; inserts version + 1).

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use serde_json::{Value, json};

use sqlx::Connection;

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::settings;
use crate::util::{Q, new_id, parse_body, q_str};

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(l) FROM (
           SELECT DISTINCT ON (species, growth_stage, setting) * FROM limits
           WHERE ($1::text IS NULL OR species = $1)
           ORDER BY species, growth_stage, setting, version DESC) l
         ORDER BY species, setting, growth_stage",
    )
    .bind(q_str(&q, "species"))
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"limits": rows}))
}

#[derive(Deserialize)]
struct LimitIn {
    species: String,
    growth_stage: String,
    setting: String,
    min_value: f64,
    max_value: f64,
    max_step: f64,
    cooldown_min: i32,
    apply_tolerance: f64,
    #[serde(default)]
    guards: Option<Value>,
    #[serde(default = "yes")]
    enabled: bool,
}
fn yes() -> bool {
    true
}

pub async fn put(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("limits_edit")?;
    let who = p.human().ok_or_else(|| ApiError::forbidden("only aHoy or Botanist edit limits"))?;
    let b: LimitIn = parse_body(&body)?;
    if !settings::is_allowed(&b.setting) {
        return Err(ApiError::invalid(format!("`{}` can't be added to the allow-list", b.setting)));
    }
    let guards = b.guards.unwrap_or(json!([]));
    if !guards.is_array() {
        return Err(ApiError::invalid("`guards` must be an array"));
    }
    let mut tx = db.begin().await?;
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version), 0) + 1 FROM limits WHERE species = $1 AND growth_stage = $2 AND setting = $3",
    )
    .bind(&b.species)
    .bind(&b.growth_stage)
    .bind(&b.setting)
    .fetch_one(&mut *tx)
    .await?;
    let id = new_id();
    sqlx::query(
        "INSERT INTO limits (limit_id, species, growth_stage, setting, min_value, max_value, max_step, cooldown_min, apply_tolerance,
                             guards, enabled, version, set_by)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(&b.species)
    .bind(&b.growth_stage)
    .bind(&b.setting)
    .bind(b.min_value)
    .bind(b.max_value)
    .bind(b.max_step)
    .bind(b.cooldown_min)
    .bind(b.apply_tolerance)
    .bind(&guards)
    .bind(b.enabled)
    .bind(version)
    .bind(who)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    ok_target(StatusCode::CREATED, json!({"limit_id": id, "version": version}), id)
}
