//! Shared helpers for the integration tests (real Postgres: TEST_DATABASE_URL, default grow_test on the
//! private sampai-pg cluster). Every test uses its own random device ids, run ids and temp files.
#![allow(dead_code)]

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use grow_service::{AppState, Config, app, auth, migrate};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

pub struct Ctx {
    pub app: Router,
    pub pool: PgPool,
    pub st: AppState,
    pub dir: PathBuf,
}

pub struct Seed {
    pub device: String,
    pub context_id: Uuid,
    pub frame_id: Uuid,
    pub label_id: Uuid,
}

pub fn db_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("postgres:///grow_test?host={home}/.local/share/sampai-pg/run&port=5433")
    })
}

pub fn uniq(prefix: &str) -> String {
    format!("{prefix}-{}", &Uuid::now_v7().simple().to_string()[20..])
}

pub fn sha(s: &str) -> String {
    grow_service::util::sha256_hex(s.as_bytes())
}

pub async fn setup() -> Ctx {
    setup_with(|c| c).await
}

pub async fn setup_with(f: impl FnOnce(Config) -> Config) -> Ctx {
    let _ = tracing_subscriber::fmt().with_env_filter("grow_service=warn").with_test_writer().try_init();
    let pool = PgPool::connect(&db_url()).await.expect("connect to grow_test");
    migrate(&pool).await.expect("migrate");
    let dir = std::env::temp_dir().join(uniq("grow-test"));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = f(Config {
        evals_path: dir.join("evals.jsonl"),
        split_file: dir.join("split_assignments.jsonl"),
        evals_poll_s: 0,
        ..Config::default()
    });
    let st = AppState::new(pool.clone(), cfg);
    Ctx { app: app(st.clone()), pool, st, dir }
}

impl Ctx {
    pub async fn token(&self, principal: &str, model_version: Option<&str>) -> String {
        auth::create_token(&self.pool, principal, model_version, Some("test")).await.expect("token").1
    }

    pub async fn call(&self, method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let req = match body {
            Some(b) => req.header("content-type", "application/json").body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub async fn ok(&self, method: Method, uri: &str, token: &str, body: Option<Value>) -> Value {
        let (s, b) = self.call(method.clone(), uri, Some(token), body).await;
        assert!(s.is_success(), "{method} {uri} -> {s}: {b}");
        b
    }

    /// A device with an active lettuce grow context, one frame and one model draft label.
    pub async fn seed(&self, species: &str) -> Seed {
        let device = uniq("dev");
        let context_id = Uuid::now_v7();
        sqlx::query("INSERT INTO grow_contexts (context_id, device_id, zone_id, species, started_at) VALUES ($1,$2,$3,$4, now() - interval '10 days')")
            .bind(context_id)
            .bind(&device)
            .bind(format!("{device}-z01"))
            .bind(species)
            .execute(&self.pool)
            .await
            .unwrap();
        let frame_id = self.frame(&device, chrono::Utc::now() - chrono::Duration::minutes(5)).await;
        let label_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO labels (label_id, frame_id, context_id, source, model_version, growth_stage, answer)
             VALUES ($1,$2,$3,'model_draft','test-draft','veg','{\"health\":\"mild_stress\",\"growth_stage\":\"veg\"}')",
        )
        .bind(label_id)
        .bind(frame_id)
        .bind(context_id)
        .execute(&self.pool)
        .await
        .unwrap();
        Seed { device, context_id, frame_id, label_id }
    }

    pub async fn frame(&self, device: &str, ts: chrono::DateTime<chrono::Utc>) -> Uuid {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO frames (frame_id, device_id, ts_utc, path, sha256) VALUES ($1,$2,$3,$4,$5)")
            .bind(id)
            .bind(device)
            .bind(ts)
            .bind(format!("frames/{device}/{id}.jpg"))
            .bind(sha(&id.to_string()))
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    pub async fn setpoint(&self, device: &str, setting: &str, value: f64) {
        sqlx::query("INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,$2, now() - interval '1 day', $3, 'controller_readback')")
            .bind(device)
            .bind(setting)
            .bind(value)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// 30 minutes of ok readings ending now (no pH/EC values).
    pub async fn readings(&self, device: &str, temp_c: f64, water_temp_c: f64) {
        self.readings_q(device, temp_c, water_temp_c, "ok").await
    }

    pub async fn readings_q(&self, device: &str, temp_c: f64, water_temp_c: f64, quality: &str) {
        sqlx::query(
            "INSERT INTO sensor_readings (device_id, ts_utc, temp_c, rh_pct, water_temp_c, quality, quality_reason)
             SELECT $1, date_trunc('minute', now()) - make_interval(mins => g), $2, 65, $3, $4, CASE WHEN $4 = 'ok' THEN NULL ELSE 'range' END
             FROM generate_series(0, 29) g ON CONFLICT DO NOTHING",
        )
        .bind(device)
        .bind(temp_c)
        .bind(water_temp_c)
        .bind(quality)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// An already-applied suggestion (from → to) `hours_ago`, as the controller would have confirmed it.
    pub async fn applied(&self, s: &Seed, setting: &str, from: f64, to: f64, hours_ago: i32) -> Uuid {
        let sid = Uuid::now_v7();
        let aid = Uuid::now_v7();
        let (atype, params) = grow_service::settings::action_for_setting(setting, to);
        let mut tx = self.pool.begin().await.unwrap();
        sqlx::query("INSERT INTO actions (action_id, ts_utc, device_id, actor, action_type, params) VALUES ($1, now() - make_interval(hours => $2), $3, 'automation', $4, $5)")
            .bind(aid)
            .bind(hours_ago)
            .bind(&s.device)
            .bind(atype)
            .bind(&params)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO suggestions (suggestion_id, device_id, batch_id, created_at, model_version, label_id, frame_id, prompt_sha256,
               window_start, window_end, setting, current_value, proposed_value, model_reason, status, decided_by, decided_at,
               sent_at, applied_at, applied_value, action_id)
             VALUES ($1,$2,$3, now() - make_interval(hours => $4), 'old-model', $5, $6, $7, now(), now(), $8, $9, $10, 'test',
                     'applied', 'ahoy', now(), now(), now() - make_interval(hours => $4), $10, $11)",
        )
        .bind(sid)
        .bind(&s.device)
        .bind(Uuid::now_v7())
        .bind(hours_ago)
        .bind(s.label_id)
        .bind(s.frame_id)
        .bind(sha("p"))
        .bind(setting)
        .bind(from)
        .bind(to)
        .bind(aid)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE actions SET suggestion_id = $2 WHERE action_id = $1").bind(aid).bind(sid).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        sid
    }

    /// Give every shadow row of `version` a compared score (the promotion gate needs a candidate/base score).
    pub async fn shadow_score(&self, version: &str, score: f64) {
        sqlx::query("UPDATE shadow_suggestions SET compared_at = now(), agreement = 'agree', row_score = $2 WHERE model_version = $1")
            .bind(version)
            .bind(score)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// Give the active `version` a scored real suggestion 60 h ago (inside a 73 h shadow period, older than
    /// the 48 h comparison delay): followed by aHoy, outcome reward `reward`.
    pub async fn active_score(&self, version: &str, reward: f64) {
        let s = self.seed("lettuce").await;
        let sid = self.applied(&s, "mist_off_s", 240.0, 210.0, 59).await;
        sqlx::query("UPDATE suggestions SET model_version = $2, created_at = now() - interval '60 hours' WHERE suggestion_id = $1")
            .bind(sid)
            .bind(version)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,'mist_off_s', now() - interval '61 hours', 240, 'controller_readback')")
            .bind(&s.device)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO outcomes (outcome_id, label_id, followed, window_start, window_end, before_frame_id, after_frame_id, health_before, health_after, scored_by, reward)
             VALUES ($1,$2,'yes', now() - interval '59 hours', now() - interval '11 hours', $3, $3, 'mild_stress', 'healthy', 'ahoy', $4)",
        )
        .bind(Uuid::now_v7())
        .bind(s.label_id)
        .bind(s.frame_id)
        .bind(reward)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Make sure a qwen_vl version owned by this test binary is the active one; returns (version, model token).
    pub async fn active_qwen(&self) -> (String, String) {
        let v = format!("qwen-test-active-{}", std::process::id());
        let mut tx = self.pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(4242)").execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO model_versions (model_version, kind, adapter_path, dataset_sha256, train_run_id, status, registered_by)
             VALUES ($1, 'qwen_vl', '/tmp/x', $2, $1, 'candidate', 'trainer') ON CONFLICT DO NOTHING",
        )
        .bind(&v)
        .bind(sha(&v))
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE model_versions SET status = 'retired' WHERE kind = 'qwen_vl' AND status = 'active' AND model_version <> $1")
            .bind(&v)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE model_versions SET status = 'active', active_since = now() WHERE model_version = $1").bind(&v).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let t = self.token(&format!("model:{}", uniq("qwen")), Some(&v)).await;
        (v, t)
    }

    pub fn suggestion_body(&self, version: &str, s: &Seed, setting: &str, value: f64) -> Value {
        json!({
            "device_id": s.device, "setting": setting, "proposed_value": value, "model_reason": "roots look dry",
            "label_id": s.label_id, "frame_id": s.frame_id, "prompt_sha256": sha("prompt"),
            "window_start": "2026-10-06T05:00:00Z", "window_end": "2026-10-06T06:00:00Z",
            "model_version": version, "batch_id": Uuid::now_v7(),
        })
    }

    pub async fn suggest(&self, token: &str, version: &str, s: &Seed, setting: &str, value: f64) -> (StatusCode, Value) {
        self.call(Method::POST, "/v1/suggestions", Some(token), Some(self.suggestion_body(version, s, setting, value))).await
    }

    pub fn write_evals(&self, lines: &[Value]) {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&self.st.cfg.evals_path, text).unwrap();
    }

    pub fn append_evals(&self, line: Value) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.st.cfg.evals_path).unwrap();
        writeln!(f, "{line}").unwrap();
    }

    pub async fn last_log(&self, principal: &str) -> Value {
        sqlx::query_scalar("SELECT to_jsonb(a) FROM activity_log a WHERE principal = $1 ORDER BY log_id DESC LIMIT 1")
            .bind(principal)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

// ---- model registry helpers (evals.jsonl lines, registration, shadow evidence) ----

pub fn train_row(run_id: &str, candidate: bool) -> Value {
    json!({"run_id": run_id, "finished_utc": "2026-10-06T00:00:00Z", "adapter": format!("{run_id}@2026-10-06"), "base_model": "qwen2.5-vl-3b",
           "test_n": 30, "stage_acc": 0.6, "health_acc": 0.8, "issue_f1": null, "valid_json_rate": 1.0, "candidate": candidate, "promoted": false})
}

pub fn decision(run_id: &str, event: &str) -> Value {
    json!({"run_id": run_id, "event": event, "decided_utc": chrono::Utc::now(), "shadow_days": 3, "shadow_summary": "ok", "nonce": Uuid::now_v7()})
}

pub async fn status(c: &Ctx, v: &str) -> String {
    sqlx::query_scalar("SELECT status FROM model_versions WHERE model_version = $1").bind(v).fetch_one(&c.pool).await.unwrap()
}

pub async fn register(c: &Ctx, tr: &str, kind: &str, v: &str, run: &str) -> (StatusCode, Value) {
    c.call(
        Method::POST,
        "/v1/model-versions",
        Some(tr),
        Some(json!({"model_version": v, "kind": kind, "adapter_path": format!("/990ep/ml/adapters/{v}"), "dataset_sha256": sha(v), "train_run_id": run})),
    )
    .await
}

pub async fn register_base(c: &Ctx, tr: &str, kind: &str, v: &str) -> Value {
    c.ok(Method::POST, "/v1/model-versions", tr, Some(json!({"model_version": v, "kind": kind, "adapter_path": "/990ep/ml/base/qwen2.5-vl-3b", "base": true}))).await
}

/// Make a shadow version look like it has enough evidence: 72 h + 50 shadow rows.
pub async fn mature(c: &Ctx, v: &str) {
    sqlx::query("UPDATE model_versions SET shadow_since = now() - interval '73 hours' WHERE model_version = $1").bind(v).execute(&c.pool).await.unwrap();
    let dev = uniq("dev");
    let frame = c.frame(&dev, chrono::Utc::now() - chrono::Duration::hours(1)).await;
    for i in 0..50 {
        sqlx::query(
            "INSERT INTO shadow_suggestions (shadow_id, model_version, device_id, zone_id, frame_id, prompt_sha256, window_start, window_end, answer, would_status, split)
             VALUES ($1,$2,$3,$4,$5,$6, now(), now(), '{}', 'no_change', 'train')",
        )
        .bind(Uuid::now_v7())
        .bind(v)
        .bind(&dev)
        .bind(format!("z{i}"))
        .bind(frame)
        .bind(sha("p"))
        .execute(&c.pool)
        .await
        .unwrap();
    }
}
