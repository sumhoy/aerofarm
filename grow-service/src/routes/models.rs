//! §4b model registry. Grow Model Trainer registers versions; status changes come only from evals.jsonl
//! lines (candidate / promote / reject / rollback). aHoy has an emergency rollback.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde::Deserialize;
use serde_json::{Value, json};

use sqlx::{Connection, PgConnection};

use crate::AppState;
use crate::auth::Principal;
use crate::db::Tx;
use crate::error::{ApiError, ApiResult, ok, ok_target};
use crate::evals;
use crate::util::{Q, check_sha256, parse_body, q_str};

#[derive(Deserialize)]
struct RegisterIn {
    model_version: String,
    kind: String,
    adapter_path: String,
    /// Required unless `base` is true.
    dataset_sha256: Option<String>,
    /// Required unless `base` is true (a base has no training run).
    train_run_id: Option<String>,
    /// The un-tuned base model of this kind: goes straight to shadow, so the first promotion of the kind has
    /// a shadow run to be compared with.
    #[serde(default)]
    base: bool,
}

async fn version_json(c: &mut PgConnection, v: &str) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT to_jsonb(m) FROM model_versions m WHERE model_version = $1").bind(v).fetch_optional(&mut *c).await
}

pub async fn register(State(st): State<AppState>, Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("model_register")?;
    let b: RegisterIn = parse_body(&body)?;
    if !matches!(b.kind.as_str(), "qwen_vl" | "yolo" | "patchtst") {
        return Err(ApiError::invalid("`kind` must be qwen_vl, yolo or patchtst"));
    }
    if b.model_version.trim().is_empty() || b.model_version.len() > 120 || b.model_version.contains('/') {
        return Err(ApiError::invalid("`model_version` must be 1..=120 characters without '/'"));
    }
    let (run_id, dataset, status) = if b.base {
        if let Some(d) = &b.dataset_sha256 {
            check_sha256("dataset_sha256", d)?;
        }
        (b.train_run_id.clone().unwrap_or_else(|| format!("base:{}", b.model_version)), b.dataset_sha256.clone(), "shadow")
    } else {
        let run = b.train_run_id.clone().ok_or_else(|| ApiError::invalid("`train_run_id` is required (unless base is true)"))?;
        let d = b.dataset_sha256.clone().ok_or_else(|| ApiError::invalid("`dataset_sha256` is required (unless base is true)"))?;
        check_sha256("dataset_sha256", &d)?;
        if run == "baseline" {
            return Err(ApiError::invalid("the baseline row is not a model"));
        }
        let lines = evals::read_lines(&st.cfg.evals_path);
        if evals::training_row(&lines, &run).is_none() {
            return Err(ApiError::conflict(
                "run_not_in_evals",
                format!("train_run_id `{run}` has no training row in {}", st.cfg.evals_path.display()),
            ));
        }
        (run, Some(d), "candidate")
    };
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO model_versions (model_version, kind, adapter_path, dataset_sha256, train_run_id, status, registered_by, is_base, shadow_since)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8, CASE WHEN $6 = 'shadow' THEN now() END)",
    )
    .bind(&b.model_version)
    .bind(&b.kind)
    .bind(&b.adapter_path)
    .bind(&dataset)
    .bind(&run_id)
    .bind(status)
    .bind(&p.name)
    .bind(b.base)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO model_events (event_id, model_version, from_status, to_status, actor, source, result, detail)
         VALUES ($1,$2,NULL,$3,'trainer','api','applied',$4)",
    )
    .bind(crate::util::new_id())
    .bind(&b.model_version)
    .bind(status)
    .bind(json!({"train_run_id": run_id, "adapter_path": b.adapter_path, "base": b.base}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let applied = evals::sync(&st, &mut db).await?;
    let row = version_json(&mut db, &b.model_version).await?;
    ok_target(StatusCode::CREATED, json!({"model_version": row, "sync": applied}), &b.model_version)
}

pub async fn list(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    if p.device().is_some() {
        return Err(ApiError::forbidden("device tokens can't read the model registry"));
    }
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(m) FROM model_versions m WHERE ($1::text IS NULL OR kind = $1) AND ($2::text IS NULL OR status = $2)
         ORDER BY registered_at DESC",
    )
    .bind(q_str(&q, "kind"))
    .bind(q_str(&q, "status"))
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"model_versions": rows}))
}

pub async fn events(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(v): Path<String>) -> ApiResult<Response> {
    p.require("read")?;
    if p.device().is_some() {
        return Err(ApiError::forbidden("device tokens can't read the model registry"));
    }
    version_json(&mut *st.pool.acquire().await?, &v).await?.ok_or_else(|| ApiError::not_found("model version").with_target(&v))?;
    let rows: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(e) FROM model_events e WHERE model_version = $1 ORDER BY ts_utc")
        .bind(&v)
        .fetch_all(&st.pool)
        .await?;
    ok_target(StatusCode::OK, json!({"events": rows}), &v)
}

pub async fn sync(State(st): State<AppState>, Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("model_sync")?;
    let applied = evals::sync(&st, &mut db).await?;
    ok(json!({"evals_path": st.cfg.evals_path.display().to_string(), "results": applied}))
}

#[derive(Deserialize)]
struct RollbackIn {
    reason: String,
}

/// aHoy's emergency switch: the active model of `kind` → rolled_back, its previous active comes back.
pub async fn rollback(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, Path(kind): Path<String>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("rollback")?;
    if !matches!(kind.as_str(), "qwen_vl" | "yolo" | "patchtst") {
        return Err(ApiError::invalid("kind must be qwen_vl, yolo or patchtst"));
    }
    let b: RollbackIn = parse_body(&body)?;
    if b.reason.trim().is_empty() {
        return Err(ApiError::invalid("`reason` is required"));
    }
    match evals::rollback(&mut db, &kind, "ahoy", "api", None, &b.reason).await? {
        Ok(r) => ok_target(StatusCode::OK, r, &kind),
        Err(msg) => Err(ApiError::conflict("nothing_to_roll_back", msg).with_target(&kind)),
    }
}
