//! Tokens and scopes, the append-only activity log (refused calls included), rate limits, ingest binding.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::json;

#[tokio::test]
async fn scopes_model_cannot_approve_or_read_activity() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    let id = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    let model_principal: String = sqlx::query_scalar("SELECT principal FROM api_tokens WHERE token_sha256 = $1")
        .bind(grow_service::auth::hash_token(&t))
        .fetch_one(&c.pool)
        .await
        .unwrap();

    // model can't approve, reject, edit limits, ack alerts, read activity, roll back
    for (m, uri, body) in [
        (Method::POST, format!("/v1/suggestions/{id}/approve"), Some(json!({"reason": "self-approve"}))),
        (Method::POST, format!("/v1/suggestions/{id}/reject"), None),
        (Method::PUT, "/v1/limits".to_owned(), Some(json!({"species": "lettuce", "growth_stage": "any", "setting": "mist_off_s", "min_value": 60, "max_value": 900, "max_step": 300, "cooldown_min": 0, "apply_tolerance": 0}))),
        (Method::GET, "/v1/activity".to_owned(), None),
        (Method::GET, "/v1/alerts".to_owned(), None),
        (Method::POST, "/v1/model-versions/qwen_vl/rollback".to_owned(), Some(json!({"reason": "x"}))),
    ] {
        let (st, e) = c.call(m.clone(), &uri, Some(&t), body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri}: {e}");
        assert_eq!(e["error"]["code"], "forbidden");
    }
    let row: serde_json::Value = sqlx::query_scalar("SELECT to_jsonb(s) FROM suggestions s WHERE suggestion_id = $1::uuid")
        .bind(&id)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(row["status"], "pending_approval");

    // every refused call is in the log, as refused_scope, with the request body (secrets redacted)
    let refused: i64 = sqlx::query_scalar("SELECT count(*) FROM activity_log WHERE principal = $1 AND outcome = 'refused_scope'")
        .bind(&model_principal)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(refused, 6);
    let approve_log: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM activity_log a WHERE principal = $1 AND route = '/v1/suggestions/{id}/approve'",
    )
    .bind(&model_principal)
    .fetch_one(&c.pool)
    .await
    .unwrap();
    assert_eq!(approve_log["status_code"], 403);
    assert_eq!(approve_log["request"]["reason"], "self-approve");
    assert_eq!(approve_log["channel"], "api");

    // botanist may edit limits but not approve
    let bot = c.token("botanist", None).await;
    let (st, _) = c.call(Method::POST, &format!("/v1/suggestions/{id}/approve"), Some(&bot), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // trainer can't approve or roll back either
    let tr = c.token("trainer", None).await;
    let (st, _) = c.call(Method::POST, &format!("/v1/suggestions/{id}/approve"), Some(&tr), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // models only see their own suggestions
    let (_v2, t2) = (String::new(), c.token(&format!("model:{}", uniq("yolo")), None).await);
    let l = c.ok(Method::GET, "/v1/suggestions", &t2, None).await;
    assert_eq!(l["suggestions"].as_array().unwrap().len(), 0);
    let l = c.ok(Method::GET, &format!("/v1/suggestions?device_id={}", s.device), &t, None).await;
    assert_eq!(l["suggestions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn non_active_model_tokens_cannot_suggest() {
    let c = setup().await;
    let (v, _t) = c.active_qwen().await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    // unbound model token
    let unbound = c.token(&format!("model:{}", uniq("m")), None).await;
    let (st, e) = c.suggest(&unbound, &v, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(e["error"]["params"]["reason"], "not_active_model");
    // token bound to a candidate (not active) version
    let cand = uniq("cand");
    sqlx::query("INSERT INTO model_versions (model_version, kind, adapter_path, dataset_sha256, train_run_id, status, registered_by) VALUES ($1,'qwen_vl','/x',$2,$1,'shadow','trainer')")
        .bind(&cand)
        .bind(sha(&cand))
        .execute(&c.pool)
        .await
        .unwrap();
    let ct = c.token(&format!("model:{}", uniq("m")), Some(&cand)).await;
    let (st, e) = c.suggest(&ct, &cand, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(e["error"]["params"]["reason"], "not_active_model");
    // ingest token can't suggest
    let ing = c.token(&format!("ingest:{}", s.device), None).await;
    let (st, _) = c.suggest(&ing, &v, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn activity_log_is_append_only_and_logs_anonymous_and_unknown_routes() {
    let c = setup().await;
    // no token -> 401, logged as anonymous / refused_scope
    let (st, _) = c.call(Method::GET, "/v1/limits?species=lettuce&probe=anon-test-1", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let row: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM activity_log a WHERE principal = 'anonymous' AND request->>'query' LIKE '%anon-test-1%'",
    )
    .fetch_one(&c.pool)
    .await
    .unwrap();
    assert_eq!(row["outcome"], "refused_scope");
    assert_eq!(row["route"], "/v1/limits");
    // bad token -> same
    let (st, _) = c.call(Method::GET, "/v1/limits", Some("grw_nope"), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = c.call(Method::POST, "/v1/suggestions", None, Some(json!({"token": "secret-ish"}))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let redacted: serde_json::Value = sqlx::query_scalar(
        "SELECT request FROM activity_log WHERE principal = 'anonymous' AND route = '/v1/suggestions' ORDER BY log_id DESC LIMIT 1",
    )
    .fetch_one(&c.pool)
    .await
    .unwrap();
    assert_eq!(redacted["token"], "[redacted]");
    // unknown route with a valid token -> 404, logged
    let ahoy = c.token("ahoy", None).await;
    let (st, _) = c.call(Method::GET, "/v1/nope-route-test", Some(&ahoy), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM activity_log WHERE route = 'unmatched' AND principal = 'ahoy' AND status_code = 404")
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert!(n >= 1);

    // reads are logged too
    let tr = c.token(&format!("ingest:{}", uniq("d")), None).await;
    let _ = c.call(Method::GET, "/v1/limits", Some(&tr), None).await;

    // UPDATE, DELETE and TRUNCATE are rejected by the trigger
    for sql in [
        "UPDATE activity_log SET outcome = 'ok' WHERE principal = 'anonymous'",
        "DELETE FROM activity_log WHERE principal = 'anonymous'",
        "TRUNCATE activity_log",
    ] {
        let e = sqlx::query(sql).execute(&c.pool).await.expect_err(sql);
        assert!(e.to_string().contains("append-only"), "{sql}: {e}");
    }

    // activity endpoint: newest first, cursor paging
    let p1 = c.ok(Method::GET, "/v1/activity?limit=2&principal=anonymous", &ahoy, None).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 2);
    let cur = p1["next_cursor"].as_str().unwrap();
    let p2 = c.ok(Method::GET, &format!("/v1/activity?limit=2&principal=anonymous&cursor={cur}"), &ahoy, None).await;
    let a = p1["items"][1]["log_id"].as_str().unwrap();
    let b = p2["items"][0]["log_id"].as_str().unwrap();
    assert!(b < a, "page 2 is older than page 1");
}

#[tokio::test]
async fn rate_limits() {
    // per device per day
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let s = c.seed("lettuce").await;
    for _ in 0..10 {
        let (st, _) = c.suggest(&t, &v, &s, "pump_run_s", 1.0).await; // stored as rejected_by_limits, still counts
        assert_eq!(st, StatusCode::CREATED);
    }
    let (st, e) = c.suggest(&t, &v, &s, "pump_run_s", 1.0).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{e}");
    assert_eq!(e["error"]["code"], "rate_limited");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM activity_log WHERE outcome = 'refused_rate' AND target_id = $1")
        .bind(&s.device)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);

    // 60 requests per minute per model token
    let m = c.token(&format!("model:{}", uniq("rl")), None).await;
    for i in 0..60 {
        let (st, _) = c.call(Method::GET, "/v1/limits?species=lettuce", Some(&m), None).await;
        assert_eq!(st, StatusCode::OK, "request {i}");
    }
    let (st, e) = c.call(Method::GET, "/v1/limits?species=lettuce", Some(&m), None).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(e["error"]["params"]["retry_after_s"].as_u64().unwrap() >= 1);
    // humans aren't rate limited this way
    let ahoy = c.token("ahoy", None).await;
    for _ in 0..70 {
        let (st, _) = c.call(Method::GET, "/v1/limits?species=lettuce", Some(&ahoy), None).await;
        assert_eq!(st, StatusCode::OK);
    }
}

#[tokio::test]
async fn ingest_tokens_are_bound_to_their_device() {
    let c = setup().await;
    let d = uniq("dev");
    let other = uniq("dev");
    let ing = c.token(&format!("ingest:{d}"), None).await;
    let body = json!({"device_id": other, "readings": [{"ts_utc": chrono::Utc::now(), "temp_c": 24.0}]});
    let (st, e) = c.call(Method::POST, "/v1/ingest/readings", Some(&ing), Some(body)).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    let body = json!({"device_id": d, "readings": [
        {"ts_utc": "2026-10-06T05:00:10Z", "temp_c": 24.0, "rh_pct": 60},
        {"ts_utc": "2026-10-06T05:00:40Z", "temp_c": 26.0, "rh_pct": 62},
        {"ts_utc": "2026-10-06T05:01:00Z", "temp_c": 70.0},
        {"ts_utc": "2026-10-06T05:02:00Z", "sensor_error": true}]});
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(body.clone())).await;
    assert_eq!(r["minutes"], 3);
    assert_eq!(r["inserted"], 3);
    assert_eq!(r["range_suspect"], 1);
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(body)).await;
    assert_eq!(r["duplicates"], 3);
    let rows: Vec<(f64, i16, String)> = sqlx::query_as(
        "SELECT COALESCE(temp_c, -1)::float8, n_samples, quality FROM sensor_readings WHERE device_id = $1 ORDER BY ts_utc",
    )
    .bind(&d)
    .fetch_all(&c.pool)
    .await
    .unwrap();
    assert_eq!(rows[0], (25.0, 2, "ok".into()));
    assert_eq!(rows[1].2, "suspect");
    assert_eq!(rows[2].2, "sensor_error");

    // frames: metadata only, idempotent
    let f = json!({"device_id": d, "ts_utc": "2026-10-06T05:00:00Z", "path": format!("frames/{d}/2026/10/06/{d}_20261006T050000Z.jpg"), "sha256": sha("img")});
    let (st, a) = c.call(Method::POST, "/v1/ingest/frames", Some(&ing), Some(f.clone())).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, b) = c.call(Method::POST, "/v1/ingest/frames", Some(&ing), Some(f)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(a["frame_id"], b["frame_id"]);
    // ingest token can't read data
    let (st, _) = c.call(Method::GET, &format!("/v1/readings?device_id={d}"), Some(&ing), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
