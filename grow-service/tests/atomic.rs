//! aHoy's "every activity logged": a mutating request's database writes and its activity_log row commit in
//! one transaction. If the log row can't be written, the change is rolled back and the caller gets 500.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::*;
use serde_json::{Value, json};

/// Test-only fault: a NOT VALID CHECK constraint that rejects activity_log rows whose request mentions
/// `marker` (as device_id, reason or species). It stands in for any failure of the log insert. Only rows
/// for this test's random marker are affected, so parallel tests are not.
async fn break_log_for(c: &Ctx, marker: &str) -> String {
    let name = format!("test_fail_{}", marker.replace('-', "_"));
    let sql = format!(
        "ALTER TABLE activity_log ADD CONSTRAINT {name} CHECK (
           request->>'device_id' IS DISTINCT FROM '{marker}' AND request->>'reason' IS DISTINCT FROM '{marker}'
           AND request->>'species' IS DISTINCT FROM '{marker}') NOT VALID"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&c.pool).await.unwrap();
    name
}

async fn fix_log(c: &Ctx, name: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE activity_log DROP CONSTRAINT {name}"))).execute(&c.pool).await.unwrap();
}

async fn count(c: &Ctx, sql: &str, bind: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).bind(bind).fetch_one(&c.pool).await.unwrap()
}

fn assert_log_failed(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "activity_log_failed", "{body}");
}

#[tokio::test]
async fn failed_log_write_rolls_back_the_change() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    let d = s.device.clone();
    let ing = c.token(&format!("ingest:{d}"), None).await;
    c.setpoint(&d, "mist_off_s", 240.0).await;
    c.readings(&d, 24.0, 21.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
    let sid = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    let marker = uniq("mk");
    let species = uniq("crop");

    let name = break_log_for(&c, &d).await;
    let name2 = break_log_for(&c, &marker).await;
    let name3 = break_log_for(&c, &species).await;

    // ingest: readings (+ drift flagging + alerts) are not stored
    let ts = Utc::now() - Duration::hours(3);
    let (st, body) = c.call(Method::POST, "/v1/ingest/readings", Some(&ing), Some(json!({"device_id": d, "readings": [{"ts_utc": ts, "temp_c": 22.0, "ph": 6.0}]}))).await;
    assert_log_failed(st, &body);
    assert_eq!(count(&c, "SELECT count(*) FROM sensor_readings WHERE device_id = $1 AND ts_utc < now() - interval '2 hours'", &d).await, 0);
    assert_eq!(count(&c, "SELECT count(*) FROM alerts WHERE device_id = $1", &d).await, 0);
    // the failed attempt itself is recorded without its body
    let fb: Value = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM activity_log a WHERE route = '/v1/ingest/readings' AND target_id = $1 ORDER BY log_id DESC LIMIT 1",
    )
    .bind(&d)
    .fetch_one(&c.pool)
    .await
    .unwrap();
    assert_eq!(fb["status_code"], 500, "{fb}");
    assert_eq!(fb["outcome"], "error");
    assert_eq!(fb["detail"]["code"], "activity_log_failed");
    assert_eq!(fb["detail"]["handler_status"], 201);
    assert!(fb["request"].get("readings").is_none());

    // manual action: no action row, no manual setpoint, the open suggestion is NOT superseded
    let (st, body) = c
        .call(Method::POST, "/v1/actions", Some(&ahoy), Some(json!({"ts_utc": Utc::now(), "device_id": d, "action_type": "misting_change", "params": {"on_s": 3.5, "off_s": 210}})))
        .await;
    assert_log_failed(st, &body);
    assert_eq!(count(&c, "SELECT count(*) FROM actions WHERE device_id = $1 AND actor = 'human'", &d).await, 0);
    assert_eq!(count(&c, "SELECT count(*) FROM setpoints WHERE device_id = $1 AND source = 'manual'", &d).await, 0);

    // approve: stays pending_approval, no event
    let (st, body) = c.call(Method::POST, &format!("/v1/suggestions/{sid}/approve"), Some(&ahoy), Some(json!({"reason": marker}))).await;
    assert_log_failed(st, &body);
    let status: String = sqlx::query_scalar("SELECT status FROM suggestions WHERE suggestion_id = $1::uuid").bind(&sid).fetch_one(&c.pool).await.unwrap();
    assert_eq!(status, "pending_approval");
    assert_eq!(count(&c, "SELECT count(*) FROM suggestion_events WHERE suggestion_id = $1::uuid AND to_status = 'approved'", &sid).await, 0);

    // limits edit: no new version
    let (st, body) = c
        .call(Method::PUT, "/v1/limits", Some(&ahoy), Some(json!({"species": species, "growth_stage": "any", "setting": "ph_target",
            "min_value": 5.5, "max_value": 6.5, "max_step": 0.2, "cooldown_min": 60, "apply_tolerance": 0.05})))
        .await;
    assert_log_failed(st, &body);
    assert_eq!(count(&c, "SELECT count(*) FROM limits WHERE species = $1", &species).await, 0);

    // calibration: not stored
    let (st, body) = c
        .call(Method::POST, "/v1/calibrations", Some(&ahoy), Some(json!({"device_id": d, "probe": "ph", "kind": "calibration", "ts_utc": Utc::now(), "reference_values": {}})))
        .await;
    assert_log_failed(st, &body);
    assert_eq!(count(&c, "SELECT count(*) FROM calibration_events WHERE device_id = $1", &d).await, 0);

    fix_log(&c, &name).await;
    fix_log(&c, &name2).await;
    fix_log(&c, &name3).await;

    // with logging working again, the same approve goes through and is logged in the same commit
    let r = c.ok(Method::POST, &format!("/v1/suggestions/{sid}/approve"), &ahoy, Some(json!({"reason": marker}))).await;
    assert_eq!(r["suggestion"]["status"], "approved");
    let log: Value = sqlx::query_scalar("SELECT to_jsonb(a) FROM activity_log a WHERE route = '/v1/suggestions/{id}/approve' AND target_id = $1 AND status_code = 200")
        .bind(&sid)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(log["outcome"], "ok");
    assert_eq!(log["request"]["reason"], json!(marker));
}

#[tokio::test]
async fn refused_and_invalid_mutations_roll_back_and_are_still_logged() {
    let c = setup().await;
    let d = uniq("dev");
    let ing = c.token(&format!("ingest:{d}"), None).await;
    // 400 after a first insert in the same request: nothing kept
    let (st, _) = c
        .call(Method::POST, "/v1/ingest/mist-events", Some(&ing), Some(json!({"device_id": d, "events": [
            {"kind": "mist_pulse", "started_at": Utc::now() - Duration::minutes(2)},
            {"kind": "not_a_kind", "started_at": Utc::now() - Duration::minutes(1)}]})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(count(&c, "SELECT count(*) FROM mist_events WHERE device_id = $1", &d).await, 0);
    let n = count(&c, "SELECT count(*) FROM activity_log WHERE route = '/v1/ingest/mist-events' AND request->>'device_id' = $1 AND status_code = 400 AND outcome = 'invalid'", &d).await;
    assert_eq!(n, 1);
    // 403 (wrong device) is logged as refused_scope
    let other = uniq("dev");
    let (st, _) = c.call(Method::POST, "/v1/ingest/readings", Some(&ing), Some(json!({"device_id": other, "readings": [{"ts_utc": Utc::now(), "temp_c": 20.0}]}))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let n = count(&c, "SELECT count(*) FROM activity_log WHERE route = '/v1/ingest/readings' AND request->>'device_id' = $1 AND outcome = 'refused_scope'", &other).await;
    assert_eq!(n, 1);
    // and a successful mutation keeps both its data and its log row
    c.ok(Method::POST, "/v1/ingest/mist-events", &ing, Some(json!({"device_id": d, "events": [{"kind": "mist_pulse", "started_at": Utc::now()}]}))).await;
    assert_eq!(count(&c, "SELECT count(*) FROM mist_events WHERE device_id = $1", &d).await, 1);
    let n = count(&c, "SELECT count(*) FROM activity_log WHERE route = '/v1/ingest/mist-events' AND request->>'device_id' = $1 AND status_code = 201", &d).await;
    assert_eq!(n, 1);
}
