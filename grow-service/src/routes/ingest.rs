//! HTTP push ingest for readings, frame metadata, mist/wall events and controller setpoint readback, plus the
//! matching reads. Ingest tokens act only for their own device.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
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
use crate::error::{ApiError, ApiResult, ok, ok_target, reply};
use crate::settings;
use crate::trust;
use crate::util::{Q, check_sha256, check_slug, floor_minute, new_id, parse_body, q_bool, q_limit, q_str, q_ts, utc_day};

#[derive(Deserialize)]
pub struct ReadingIn {
    ts_utc: DateTime<Utc>,
    temp_c: Option<f64>,
    rh_pct: Option<f64>,
    light_lux: Option<f64>,
    light_ppfd: Option<f64>,
    ec_ms_cm: Option<f64>,
    ph: Option<f64>,
    water_temp_c: Option<f64>,
    mist_pressure_bar: Option<f64>,
    reservoir_level_pct: Option<f64>,
    reservoir_level_l: Option<f64>,
    /// A failed read: stored as a row of NULLs with quality 'sensor_error'.
    #[serde(default)]
    sensor_error: bool,
}

#[derive(Deserialize)]
struct ReadingsIn {
    device_id: String,
    readings: Vec<ReadingIn>,
}

fn mean<'a>(rs: &[&'a ReadingIn], f: impl Fn(&'a ReadingIn) -> Option<f64>) -> Option<f64> {
    let v: Vec<f64> = rs.iter().filter_map(|r| f(r)).filter(|x| x.is_finite()).collect();
    if v.is_empty() { None } else { Some(v.iter().sum::<f64>() / v.len() as f64) }
}

pub async fn readings(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("ingest")?;
    let b: ReadingsIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    p.require_device(&b.device_id)?;
    if b.readings.is_empty() || b.readings.len() > 10_000 {
        return Err(ApiError::invalid("`readings` must have 1..=10000 items"));
    }
    // one row per device per minute: mean of the samples in that minute
    let mut by_min: BTreeMap<DateTime<Utc>, Vec<&ReadingIn>> = BTreeMap::new();
    for r in &b.readings {
        by_min.entry(floor_minute(r.ts_utc)).or_default().push(r);
    }
    let mut tx = db.begin().await?;
    let (mut inserted, mut range_suspect) = (0u64, 0u64);
    for (ts, rs) in &by_min {
        let good: Vec<&ReadingIn> = rs.iter().copied().filter(|r| !r.sensor_error).collect();
        let n = rs.len() as i16;
        let res = if good.is_empty() {
            sqlx::query(
                "INSERT INTO sensor_readings (device_id, ts_utc, n_samples, quality, quality_reason) VALUES ($1,$2,$3,'sensor_error','sensor_error')
                 ON CONFLICT (device_id, ts_utc) DO NOTHING",
            )
            .bind(&b.device_id)
            .bind(ts)
            .bind(n)
            .execute(&mut *tx)
            .await?
        } else {
            let temp = mean(&good, |r| r.temp_c);
            let rh = mean(&good, |r| r.rh_pct);
            let lux = mean(&good, |r| r.light_lux);
            let lvl_pct = mean(&good, |r| r.reservoir_level_pct);
            let lvl_l = mean(&good, |r| r.reservoir_level_l);
            let out_of_range = temp.is_some_and(|t| !(-10.0..=60.0).contains(&t))
                || rh.is_some_and(|h| !(0.0..=100.0).contains(&h))
                || lux.is_some_and(|l| l < 0.0)
                || lvl_pct.is_some_and(|l| !(0.0..=100.0).contains(&l))
                || lvl_l.is_some_and(|l| l < 0.0);
            if out_of_range {
                range_suspect += 1;
            }
            sqlx::query(
                "INSERT INTO sensor_readings (device_id, ts_utc, temp_c, rh_pct, light_lux, light_ppfd, ec_ms_cm, ph, water_temp_c,
                   mist_pressure_bar, reservoir_level_pct, reservoir_level_l, n_samples, quality, quality_reason)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)
                 ON CONFLICT (device_id, ts_utc) DO NOTHING",
            )
            .bind(&b.device_id)
            .bind(ts)
            .bind(temp)
            .bind(rh)
            .bind(lux)
            .bind(mean(&good, |r| r.light_ppfd))
            .bind(mean(&good, |r| r.ec_ms_cm))
            .bind(mean(&good, |r| r.ph))
            .bind(mean(&good, |r| r.water_temp_c))
            .bind(mean(&good, |r| r.mist_pressure_bar))
            .bind(lvl_pct)
            .bind(lvl_l)
            .bind(n)
            .bind(if out_of_range { "suspect" } else { "ok" })
            .bind(if out_of_range { Some("range") } else { None })
            .execute(&mut *tx)
            .await?
        };
        inserted += res.rows_affected();
    }
    tx.commit().await?;
    let first = *by_min.keys().next().expect("non-empty");
    let last = *by_min.keys().next_back().expect("non-empty");
    let drift = trust::reflag(&mut db, &b.device_id, first, Some(last)).await?;
    let alerts = trust::raise_alerts(&mut db, &b.device_id, &drift).await?;
    let drift_suspect: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sensor_readings WHERE device_id = $1 AND ts_utc BETWEEN $2 AND $3 AND (ph_quality = 'suspect' OR ec_quality = 'suspect')",
    )
    .bind(&b.device_id)
    .bind(first)
    .bind(last)
    .fetch_one(&mut *db)
    .await?;
    ok_target(
        StatusCode::CREATED,
        json!({"minutes": by_min.len(), "inserted": inserted, "duplicates": by_min.len() as u64 - inserted,
               "range_suspect": range_suspect, "drift_suspect": drift_suspect, "drift_reasons": drift, "alerts_raised": alerts}),
        &b.device_id,
    )
}

#[derive(Deserialize)]
struct FrameIn {
    device_id: String,
    ts_utc: DateTime<Utc>,
    path: String,
    sha256: String,
    setup_id: Option<String>,
}

pub async fn frames(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("ingest")?;
    let b: FrameIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    p.require_device(&b.device_id)?;
    check_sha256("sha256", &b.sha256)?;
    if b.path.starts_with('/') || b.path.contains("..") || !b.path.ends_with(".jpg") {
        return Err(ApiError::invalid("`path` must be relative to DATA_ROOT, without `..`, ending in .jpg"));
    }
    let id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO frames (frame_id, device_id, ts_utc, path, sha256, setup_id) VALUES ($1,$2,$3,$4,$5,$6)
         ON CONFLICT DO NOTHING RETURNING frame_id",
    )
    .bind(new_id())
    .bind(&b.device_id)
    .bind(b.ts_utc)
    .bind(&b.path)
    .bind(&b.sha256)
    .bind(&b.setup_id)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(id) = id {
        return ok_target(StatusCode::CREATED, json!({"frame_id": id, "created": true}), id);
    }
    let existing: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT frame_id, path, sha256 FROM frames WHERE (device_id = $1 AND ts_utc = $2) OR path = $3 LIMIT 1",
    )
    .bind(&b.device_id)
    .bind(b.ts_utc)
    .bind(&b.path)
    .fetch_optional(&mut *db)
    .await?;
    match existing {
        Some((id, path, sha)) if path == b.path && sha == b.sha256 => ok_target(StatusCode::OK, json!({"frame_id": id, "created": false}), id),
        Some((id, _, _)) => Err(ApiError::conflict("frame_conflict", "a different frame already exists for this device/time or path").with_target(id)),
        None => Err(ApiError::internal("frame insert conflicted but no row found")),
    }
}

#[derive(Deserialize)]
struct MistEventIn {
    kind: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    #[serde(default)]
    detail: Option<Value>,
}
#[derive(Deserialize)]
struct MistEventsIn {
    device_id: String,
    events: Vec<MistEventIn>,
}

pub async fn mist_events(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("ingest")?;
    let b: MistEventsIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    p.require_device(&b.device_id)?;
    if b.events.is_empty() || b.events.len() > 5000 {
        return Err(ApiError::invalid("`events` must have 1..=5000 items"));
    }
    let mut tx = db.begin().await?;
    for e in &b.events {
        if !matches!(e.kind.as_str(), "mist_pulse" | "pump_run" | "backup_timer_pulse" | "fault") {
            return Err(ApiError::invalid(format!("unknown mist event kind `{}`", e.kind)));
        }
        sqlx::query("INSERT INTO mist_events (event_id, device_id, kind, started_at, ended_at, detail) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(new_id())
            .bind(&b.device_id)
            .bind(&e.kind)
            .bind(e.started_at)
            .bind(e.ended_at)
            .bind(e.detail.clone().unwrap_or(json!({})))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    ok_target(StatusCode::CREATED, json!({"inserted": b.events.len()}), &b.device_id)
}

#[derive(Deserialize)]
struct WallEventIn {
    ts_utc: DateTime<Utc>,
    state: String,
    mode: Option<String>,
}
#[derive(Deserialize)]
struct WallEventsIn {
    device_id: String,
    events: Vec<WallEventIn>,
}

pub async fn wall_events(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("ingest")?;
    let b: WallEventsIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    p.require_device(&b.device_id)?;
    let mut tx = db.begin().await?;
    let mut n = 0;
    for e in &b.events {
        n += sqlx::query("INSERT INTO wall_events (device_id, ts_utc, state, mode) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(&b.device_id)
            .bind(e.ts_utc)
            .bind(&e.state)
            .bind(&e.mode)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    }
    tx.commit().await?;
    ok_target(StatusCode::CREATED, json!({"inserted": n}), &b.device_id)
}

#[derive(Deserialize)]
struct SetpointIn {
    setting: String,
    value: f64,
    ts_utc: Option<DateTime<Utc>>,
}
#[derive(Deserialize)]
struct SetpointsIn {
    device_id: String,
    setpoints: Vec<SetpointIn>,
}

/// Controller READBACK of its current setpoints (what the controller reports). Nothing is written to it.
pub async fn setpoints(Extension(p): Extension<Principal>, Extension(tx): Extension<Tx>, body: Bytes) -> ApiResult<Response> {
    let mut db = tx.lock().await;
    p.require("setpoints_ingest")?;
    let b: SetpointsIn = parse_body(&body)?;
    check_slug("device_id", &b.device_id)?;
    p.require_device(&b.device_id)?;
    let mut tx = db.begin().await?;
    for s in &b.setpoints {
        if !settings::is_allowed(&s.setting) {
            return Err(ApiError::invalid(format!("`{}` is not a tracked setting", s.setting)));
        }
        sqlx::query(
            "INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,$2,COALESCE($3, now()),$4,'controller_readback')
             ON CONFLICT (device_id, setting, ts_utc) DO UPDATE SET value = EXCLUDED.value, source = EXCLUDED.source",
        )
        .bind(&b.device_id)
        .bind(&s.setting)
        .bind(s.ts_utc)
        .bind(s.value)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    ok_target(StatusCode::CREATED, json!({"stored": b.setpoints.len()}), &b.device_id)
}

pub async fn list_readings(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let device = q_str(&q, "device_id").ok_or_else(|| ApiError::invalid("`device_id` is required"))?;
    let until = q_ts(&q, "until")?.unwrap_or_else(Utc::now);
    let since = q_ts(&q, "since")?.unwrap_or(until - chrono::Duration::minutes(60));
    let limit = q_limit(&q, 1440, 10_000)?;
    // trainable=true: what training exports use (view training_readings): rows with a range/sensor error are
    // dropped, and a flagged pH or EC probe drops only that value.
    let trainable = q_bool(&q, "trainable")?.unwrap_or(false);
    let table = if trainable { "training_readings" } else { "sensor_readings" };
    let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(r) FROM {table} r WHERE device_id = $1 AND ts_utc >= $2 AND ts_utc <= $3 ORDER BY ts_utc LIMIT $4"
    )))
    .bind(device)
    .bind(since)
    .bind(until)
    .bind(limit)
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"device_id": device, "since": since, "until": until, "trainable_only": trainable, "readings": rows}))
}

fn frame_json(st: &AppState, mut f: Value) -> Value {
    let device = f["device_id"].as_str().unwrap_or("").to_owned();
    let ts = f["ts_utc"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
    let split = ts.map(|t| st.splits.split_of(&device, utc_day(t))).unwrap_or_else(|| "unassigned".into());
    f["picks_allowed"] = json!(split != "test");
    f["split"] = json!(split);
    f
}

pub async fn list_frames(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let device = q_str(&q, "device_id").ok_or_else(|| ApiError::invalid("`device_id` is required"))?;
    let until = q_ts(&q, "until")?.unwrap_or_else(Utc::now);
    let since = q_ts(&q, "since")?.unwrap_or(until - chrono::Duration::hours(24));
    let limit = q_limit(&q, 200, 2000)?;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(f) FROM frames f WHERE device_id = $1 AND ts_utc >= $2 AND ts_utc <= $3 ORDER BY ts_utc LIMIT $4",
    )
    .bind(device)
    .bind(since)
    .bind(until)
    .bind(limit)
    .fetch_all(&st.pool)
    .await?;
    let rows: Vec<Value> = rows.into_iter().map(|f| frame_json(&st, f)).collect();
    ok(json!({"frames": rows}))
}

pub async fn get_frame(State(st): State<AppState>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Response> {
    p.require("read")?;
    let id: Uuid = id.parse().map_err(|_| ApiError::invalid("frame_id must be a UUID"))?;
    let f: Option<Value> = sqlx::query_scalar("SELECT to_jsonb(f) FROM frames f WHERE frame_id = $1").bind(id).fetch_optional(&st.pool).await?;
    let f = f.ok_or_else(|| ApiError::not_found("frame").with_target(id))?;
    ok_target(StatusCode::OK, frame_json(&st, f), id)
}

pub async fn list_mist_events(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let device = q_str(&q, "device_id").ok_or_else(|| ApiError::invalid("`device_id` is required"))?;
    let since = q_ts(&q, "since")?.unwrap_or(Utc::now() - chrono::Duration::hours(1));
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(m) FROM mist_events m WHERE device_id = $1 AND started_at >= $2 ORDER BY started_at LIMIT 5000",
    )
    .bind(device)
    .bind(since)
    .fetch_all(&st.pool)
    .await?;
    ok(json!({"events": rows}))
}

pub async fn list_splits(State(st): State<AppState>, Extension(p): Extension<Principal>, Query(q): Query<Q>) -> ApiResult<Response> {
    p.require("read")?;
    let rows: Vec<Value> = st
        .splits
        .all(q_str(&q, "device_id"))
        .into_iter()
        .map(|(d, day, s)| json!({"device_id": d, "day_utc": day, "split": s}))
        .collect();
    Ok(reply(
        StatusCode::OK,
        json!({"file": st.splits.path().display().to_string(), "file_present": st.splits.file_present(), "assignments": rows}),
    ))
}
