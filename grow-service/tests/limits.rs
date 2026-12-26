//! §4a limit checker: order of checks, mist guards, history guard + root_check alert, re-check on approve,
//! pause switch, send disabled, manual supersede, expiry.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};

fn violation(b: &Value) -> Option<&str> {
    b["suggestion"]["limit_violation"].as_str()
}

#[tokio::test]
async fn check_order_first_failure_is_recorded() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;

    // not_allowed beats everything (pump run is never in the allow-list)
    let s = c.seed("lettuce").await;
    let (st, b) = c.suggest(&t, &v, &s, "pump_run_s", 10.0).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(b["suggestion"]["status"], "rejected_by_limits");
    assert_eq!(violation(&b), Some("not_allowed"));

    // species without limits (basil) -> not_allowed
    let sb = c.seed("basil").await;
    c.setpoint(&sb.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &sb, "ec_target_ms_cm", 1.4).await;
    assert_eq!(violation(&b), Some("not_allowed"));

    // disabled (paused) beats current_unknown and out_of_range
    let s = c.seed("lettuce").await;
    let ahoy = c.token("ahoy", None).await;
    c.ok(Method::POST, &format!("/v1/devices/{}/suggestions/pause", s.device), &ahoy, None).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 9.0).await;
    assert_eq!(violation(&b), Some("disabled"));

    // current_unknown beats out_of_range
    let s = c.seed("lettuce").await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 9.0).await;
    assert_eq!(violation(&b), Some("current_unknown"));

    // out_of_range beats step_too_large
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.9).await;
    assert_eq!(violation(&b), Some("out_of_range"));

    // step_too_large beats cooldown
    c.applied(&s, "ec_target_ms_cm", 1.2, 1.3, 1).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.5).await;
    assert_eq!(violation(&b), Some("step_too_large"));

    // cooldown beats guard_failed (no readings at all would fail any guard)
    let s2 = c.seed("lettuce").await;
    c.setpoint(&s2.device, "mist_off_s", 240.0).await;
    c.applied(&s2, "mist_off_s", 270.0, 240.0, 2).await;
    let (_, b) = c.suggest(&t, &v, &s2, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("cooldown"));

    // guard_failed beats another_open
    let s3 = c.seed("lettuce").await;
    c.setpoint(&s3.device, "mist_off_s", 240.0).await;
    c.setpoint(&s3.device, "ec_target_ms_cm", 1.3).await;
    c.readings(&s3.device, 25.0, 22.0).await;
    let (_, b) = c.suggest(&t, &v, &s3, "ec_target_ms_cm", 1.4).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
    sqlx::query("UPDATE sensor_readings SET temp_c = 30 WHERE device_id = $1").bind(&s3.device).execute(&c.pool).await.unwrap();
    let (_, b) = c.suggest(&t, &v, &s3, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("guard_failed"), "{b}");

    // another_open when everything else passes
    let (_, b) = c.suggest(&t, &v, &s3, "mist_off_s", 210.0).await;
    assert_eq!(violation(&b), Some("another_open"), "{b}");

    // the refused ones are logged as refused_limits
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM activity_log WHERE route = '/v1/suggestions' AND outcome = 'refused_limits' AND target_id IN (SELECT suggestion_id::text FROM suggestions WHERE device_id = $1)")
        .bind(&s3.device)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(n, 2);
}

#[tokio::test]
async fn mist_guards() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;

    // mist_off_s increase blocked by canopy > 28 °C
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    c.readings(&s.device, 28.5, 22.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));
    assert_eq!(b["check"]["failed_guard"]["guard"]["metric"], "temp_c");
    assert_eq!(b["check"]["failed_guard"]["measured"], json!(28.5));
    // ...but a decrease (more water) is not blocked by the heat guard
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 210.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");

    // mist_off_s increase blocked by water > 24 °C
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    c.readings(&s.device, 25.0, 24.5).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));
    assert_eq!(b["check"]["failed_guard"]["guard"]["metric"], "water_temp_c");

    // no readings -> blocked (unknown isn't safe)
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));
    assert!(b["check"]["failed_guard"]["measured"].is_null());

    // only suspect readings -> blocked too
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    c.readings_q(&s.device, 22.0, 20.0, "suspect").await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));

    // cool and fine -> passes
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    c.readings(&s.device, 24.0, 21.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");

    // mist_on_s: the heat guards apply to a DECREASE (drier)
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_on_s", 3.5).await;
    c.readings(&s.device, 29.0, 22.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_on_s", 3.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));
    let (_, b) = c.suggest(&t, &v, &s, "mist_on_s", 4.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
    // and range/step still apply to mist settings
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_on_s", 4.5).await;
    c.readings(&s.device, 24.0, 21.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_on_s", 5.5).await;
    assert_eq!(violation(&b), Some("out_of_range"));
    let (_, b) = c.suggest(&t, &v, &s, "mist_on_s", 3.0).await;
    assert_eq!(violation(&b), Some("step_too_large"));
}

#[tokio::test]
async fn history_guard_blocks_second_shortening_and_opens_root_check() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 210.0).await;
    c.setpoint(&s.device, "mist_on_s", 3.5).await;
    c.readings(&s.device, 24.0, 21.0).await;
    // a shortening (240 -> 210) was applied 30 h ago: outside the 24 h cooldown, inside the 48 h lookback
    c.applied(&s, "mist_off_s", 240.0, 210.0, 30).await;

    // more water again via mist_on_s increase -> blocked by history guard
    let (_, b) = c.suggest(&t, &v, &s, "mist_on_s", 4.0).await;
    assert_eq!(violation(&b), Some("guard_failed"), "{b}");
    assert_eq!(b["check"]["failed_guard"]["guard"]["kind"], "history");
    assert_eq!(b["root_check_alert"], true);
    let sid = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    let alert: Value = sqlx::query_scalar("SELECT to_jsonb(a) FROM alerts a WHERE suggestion_id = $1::uuid")
        .bind(&sid)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(alert["kind"], "root_check");
    assert_eq!(alert["raised_by"], "server");

    // second shortening of mist_off_s itself -> blocked too
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 180.0).await;
    assert_eq!(violation(&b), Some("guard_failed"));

    // less water (longer gap) is not affected by the history guard
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 240.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");

    // older than 48 h -> no longer blocks
    let s2 = c.seed("lettuce").await;
    c.setpoint(&s2.device, "mist_off_s", 210.0).await;
    c.readings(&s2.device, 24.0, 21.0).await;
    c.applied(&s2, "mist_off_s", 240.0, 210.0, 50).await;
    let (_, b) = c.suggest(&t, &v, &s2, "mist_off_s", 180.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
}

#[tokio::test]
async fn approve_rechecks_limits_and_send_is_disabled() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    c.readings(&s.device, 24.0, 21.0).await;
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    let id = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    assert!(b["suggestion"]["approval_deadline"].is_string());

    // pending list shows the review block with the guards
    let l = c.ok(Method::GET, &format!("/v1/suggestions?status=pending_approval&device_id={}", s.device), &ahoy, None).await;
    assert_eq!(l["suggestions"][0]["review"]["check_now"]["guards"].as_array().unwrap().len(), 3);

    // it got hot since: the approval re-check fails with 409 naming the guard
    sqlx::query("UPDATE sensor_readings SET temp_c = 29 WHERE device_id = $1").bind(&s.device).execute(&c.pool).await.unwrap();
    let (st, e) = c.call(Method::POST, &format!("/v1/suggestions/{id}/approve"), Some(&ahoy), Some(json!({"reason": "ok"}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["params"]["check"], "guard_failed");
    assert_eq!(e["error"]["params"]["guard"]["metric"], "temp_c");
    assert_eq!(e["error"]["params"]["measured"], json!(29.0));
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{id}"), &ahoy, None).await;
    assert_eq!(row["status"], "rejected_by_limits");
    let log = sqlx::query_scalar::<_, String>("SELECT outcome FROM activity_log WHERE target_id = $1 AND route = '/v1/suggestions/{id}/approve'")
        .bind(&id)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(log, "refused_limits");

    // a fresh one, approved while it's cool -> approved, and stays approved
    sqlx::query("UPDATE sensor_readings SET temp_c = 24 WHERE device_id = $1").bind(&s.device).execute(&c.pool).await.unwrap();
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    let id = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    let a = c.ok(Method::POST, &format!("/v1/suggestions/{id}/approve"), &ahoy, Some(json!({"reason": "roots dry"}))).await;
    assert_eq!(a["suggestion"]["status"], "approved");
    assert_eq!(a["suggestion"]["decided_by"], "ahoy");
    let (st, e) = c.call(Method::POST, &format!("/v1/suggestions/{id}/send"), Some(&ahoy), None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(e["error"]["code"], "sending_disabled");
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{id}"), &ahoy, None).await;
    assert_eq!(row["status"], "approved");
    assert!(row["sent_at"].is_null());

    // the controller ack can't move an approved (never sent) suggestion
    let ctl = c.token(&format!("controller:{}", s.device), None).await;
    let (st, _) = c.call(Method::POST, &format!("/v1/controller/{}/ack", s.device), Some(&ctl), Some(json!({"suggestion_id": id, "applied_value": 270, "ok": true}))).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // aHoy changes it by hand -> the open suggestion ends as not_applied / superseded_by_manual
    let r = c
        .ok(Method::POST, "/v1/actions", &ahoy, Some(json!({"ts_utc": chrono::Utc::now(), "device_id": s.device, "action_type": "misting_change", "params": {"on_s": 3.5, "off_s": 270}})))
        .await;
    assert_eq!(r["superseded_suggestions"][0], json!(id));
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{id}"), &ahoy, None).await;
    assert_eq!(row["status"], "not_applied");
    assert_eq!(row["not_applied_reason"], "superseded_by_manual");
}

#[tokio::test]
async fn send_still_disabled_when_flag_is_on() {
    let c = setup_with(|mut cfg| {
        cfg.controller_send = true;
        cfg
    })
    .await;
    let ahoy = c.token("ahoy", None).await;
    let (v, t) = c.active_qwen().await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    let id = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    c.ok(Method::POST, &format!("/v1/suggestions/{id}/approve"), &ahoy, None).await;
    let (st, e) = c.call(Method::POST, &format!("/v1/suggestions/{id}/send"), Some(&ahoy), None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert!(e["error"]["message"].as_str().unwrap().contains("no controller integration"));
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{id}"), &ahoy, None).await;
    assert_eq!(row["status"], "approved");
}

#[tokio::test]
async fn pause_switch() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    let open = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    assert_eq!(b["suggestion"]["status"], "pending_approval");

    // model can't pause
    let (st, _) = c.call(Method::POST, &format!("/v1/devices/{}/suggestions/pause", s.device), Some(&t), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let r = c.ok(Method::POST, &format!("/v1/devices/{}/suggestions/pause", s.device), &ahoy, None).await;
    assert_eq!(r["expired"][0], json!(open));
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{open}"), &ahoy, None).await;
    assert_eq!(row["status"], "expired");

    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(b["suggestion"]["status"], "rejected_by_limits");
    assert_eq!(violation(&b), Some("disabled"));

    c.ok(Method::POST, &format!("/v1/devices/{}/suggestions/resume", s.device), &ahoy, None).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
}

#[tokio::test]
async fn pending_expires_after_deadline() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;
    let (_, b) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    let id = b["suggestion"]["suggestion_id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE suggestions SET approval_deadline = now() - interval '1 minute' WHERE suggestion_id = $1::uuid")
        .bind(&id)
        .execute(&c.pool)
        .await
        .unwrap();
    let (st, _) = c.call(Method::POST, &format!("/v1/suggestions/{id}/approve"), Some(&ahoy), None).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let row = c.ok(Method::GET, &format!("/v1/suggestions/{id}"), &ahoy, None).await;
    assert_eq!(row["status"], "expired");
}
