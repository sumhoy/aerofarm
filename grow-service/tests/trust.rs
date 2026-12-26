//! §4b sensor trust: per-probe pH/EC drift flags (pH 14 d / 0.2 pH, EC 30 d / 10 %), sensor_fault alerts and
//! the dosing flags for the controller, recalibration clearing the flag, guards blocked only by their own
//! metric's probe, training rows dropping only the flagged value, water use.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use common::*;
use serde_json::{Value, json};

async fn ph_q(c: &Ctx, device: &str) -> Vec<(String, Option<String>, Option<String>)> {
    sqlx::query_as("SELECT quality, ph_quality, ph_quality_reason FROM sensor_readings WHERE device_id = $1 ORDER BY ts_utc")
        .bind(device)
        .fetch_all(&c.pool)
        .await
        .unwrap()
}

async fn ec_q(c: &Ctx, device: &str) -> Vec<(Option<String>, Option<String>)> {
    sqlx::query_as("SELECT ec_quality, ec_quality_reason FROM sensor_readings WHERE device_id = $1 ORDER BY ts_utc")
        .bind(device)
        .fetch_all(&c.pool)
        .await
        .unwrap()
}

async fn calibrate(c: &Ctx, tok: &str, device: &str, probe: &str, ts: chrono::DateTime<Utc>) -> Value {
    c.ok(Method::POST, "/v1/calibrations", tok, Some(json!({"device_id": device, "probe": probe, "kind": "calibration", "ts_utc": ts,
        "reference_values": {"buffers": [4.0, 7.0]}}))).await
}

#[tokio::test]
async fn uncalibrated_ph_flags_only_ph_pauses_ph_dosing_and_raises_one_alert() {
    let c = setup().await;
    let d = uniq("dev");
    let ing = c.token(&format!("ingest:{d}"), None).await;
    let ctl = c.token(&format!("controller:{d}"), None).await;
    let ahoy = c.token("ahoy", None).await;
    // EC is calibrated (so only pH is flagged)
    calibrate(&c, &ahoy, &d, "ec", Utc::now() - Duration::days(1)).await;
    let t0 = Utc::now() - Duration::minutes(20);
    let readings: Vec<Value> = (0..3).map(|i| json!({"ts_utc": t0 + Duration::minutes(i), "temp_c": 24.0, "ph": 6.0, "ec_ms_cm": 1.4})).collect();
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": readings}))).await;
    assert_eq!(r["drift_suspect"], 3, "{r}");
    assert_eq!(r["drift_reasons"], json!(["ph_uncalibrated"]));
    assert_eq!(r["alerts_raised"], 1);
    // only pH is suspect; the row (temp, EC) stays ok
    assert!(ph_q(&c, &d).await.iter().all(|(q, pq, why)| q == "ok" && pq.as_deref() == Some("suspect") && why.as_deref() == Some("ph_uncalibrated")));
    assert!(ec_q(&c, &d).await.iter().all(|(q, _)| q.as_deref() == Some("ok")));
    // rows without a pH value have no pH flag
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": [{"ts_utc": t0 + Duration::minutes(5), "temp_c": 24.0}]}))).await;
    assert_eq!(r["drift_suspect"], 0);
    // one alert while it stays flagged: warn, says pH dosing is paused
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": [{"ts_utc": t0 + Duration::minutes(6), "ph": 6.1}]}))).await;
    assert_eq!(r["alerts_raised"], 0);
    let alerts = c.ok(Method::GET, &format!("/v1/alerts?open=true&device_id={d}&kind=sensor_fault"), &ahoy, None).await;
    let a = alerts["alerts"].as_array().unwrap();
    assert_eq!(a.len(), 1);
    assert_eq!(a[0]["detail"]["probe"], "ph");
    assert_eq!(a[0]["detail"]["dosing_paused"], "auto_ph_dosing");
    assert_eq!(a[0]["severity"], "warn");
    assert!(a[0]["message"].as_str().unwrap().contains("dosing"));
    // acked but still flagged: not raised again every minute
    c.ok(Method::POST, &format!("/v1/alerts/{}/ack", a[0]["alert_id"].as_str().unwrap()), &ahoy, None).await;
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": [{"ts_utc": t0 + Duration::minutes(7), "ph": 6.1}]}))).await;
    assert_eq!(r["alerts_raised"], 0);

    // training rows keep temp and EC, drop only the flagged pH value
    let tr = c.ok(Method::GET, &format!("/v1/readings?device_id={d}&since={}&trainable=true", (t0 - Duration::minutes(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)), &ahoy, None).await;
    let rows = tr["readings"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "{tr}");
    assert!(rows.iter().all(|r| r["ph"].is_null()), "{tr}");
    assert!((rows[0]["temp_c"].as_f64().unwrap() - 24.0).abs() < 1e-4);
    assert!((rows[0]["ec_ms_cm"].as_f64().unwrap() - 1.4).abs() < 1e-4);

    // the controller reads the dosing flags for its own device only
    let st = c.ok(Method::GET, &format!("/v1/devices/{d}/sensor-trust"), &ctl, None).await;
    assert_eq!(st["auto_ph_dosing_allowed"], false, "{st}");
    assert_eq!(st["auto_ec_dosing_allowed"], true);
    assert_eq!(st["dosing"]["fail_safe_pause_after_s"], 900);
    assert_eq!(st["probes"][0]["probe"], "ph");
    assert_eq!(st["probes"][0]["flagged"], true);
    assert_eq!(st["probes"][1]["flagged"], false);
    let (code, _) = c.call(Method::GET, &format!("/v1/devices/{}/sensor-trust", uniq("other")), Some(&ctl), None).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    let (code, _) = c.call(Method::GET, &format!("/v1/devices/{d}/sensor-trust"), Some(&ing), None).await;
    assert_eq!(code, StatusCode::FORBIDDEN);

    // calibrating (backdated to before the readings) clears the pH flag; dosing allowed again
    let r = calibrate(&c, &ahoy, &d, "ph", t0 - Duration::minutes(1)).await;
    assert_eq!(r["passed"], Value::Null);
    assert!(ph_q(&c, &d).await.iter().all(|(_, pq, _)| pq.as_deref() != Some("suspect")), "{:?}", ph_q(&c, &d).await);
    let st = c.ok(Method::GET, &format!("/v1/devices/{d}/sensor-trust"), &ahoy, None).await;
    assert_eq!(st["probes"][0]["state"], "ok");
    assert_eq!(st["auto_ph_dosing_allowed"], true);

    // pH goes stale after 14 days, EC after 30
    let d2 = uniq("dev");
    let ing2 = c.token(&format!("ingest:{d2}"), None).await;
    calibrate(&c, &ahoy, &d2, "ph", Utc::now() - Duration::days(15)).await;
    calibrate(&c, &ahoy, &d2, "ec", Utc::now() - Duration::days(15)).await;
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing2, Some(json!({"device_id": d2, "readings": [{"ts_utc": Utc::now() - Duration::minutes(1), "ec_ms_cm": 1.4, "ph": 6.0}]}))).await;
    assert_eq!(r["drift_reasons"], json!(["ph_uncalibrated"]), "{r}");
    let d3 = uniq("dev");
    let ing3 = c.token(&format!("ingest:{d3}"), None).await;
    calibrate(&c, &ahoy, &d3, "ec", Utc::now() - Duration::days(31)).await;
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing3, Some(json!({"device_id": d3, "readings": [{"ts_utc": Utc::now() - Duration::minutes(1), "ec_ms_cm": 1.4}]}))).await;
    assert_eq!(r["drift_reasons"], json!(["ec_uncalibrated"]));
    let st = c.ok(Method::GET, &format!("/v1/devices/{d3}/sensor-trust"), &ahoy, None).await;
    assert_eq!(st["auto_ec_dosing_allowed"], false);
    let alerts = c.ok(Method::GET, &format!("/v1/alerts?open=true&device_id={d3}&kind=sensor_fault"), &ahoy, None).await;
    assert_eq!(alerts["alerts"][0]["detail"]["dosing_paused"], "auto_ec_dosing");
}

#[tokio::test]
async fn failed_check_flags_from_check_until_next_calibration() {
    let c = setup().await;
    let d = uniq("dev");
    let ing = c.token(&format!("ingest:{d}"), None).await;
    let bot = c.token("botanist", None).await;
    let t0 = Utc::now() - Duration::hours(3);
    c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "calibration", "ts_utc": t0, "reference_values": {"ref": 1.413}}))).await;
    let readings: Vec<Value> = (0..6).map(|i| json!({"ts_utc": t0 + Duration::minutes(10 + 20 * i), "ec_ms_cm": 1.4, "temp_c": 22.0})).collect();
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": readings}))).await;
    assert_eq!(r["drift_suspect"], 0, "{r}");

    // EC check tolerance is 10 % of the reference: 1.50 vs 1.413 (6 %) passes
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "check", "ts_utc": t0 + Duration::minutes(15),
        "reference_values": {"ref": 1.413}, "measured_before": 1.50}))).await;
    assert_eq!(r["passed"], true);
    // 1.60 vs 1.413 (13 %) fails: EC values from the check onward are suspect, the rows themselves stay ok
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "check", "ts_utc": t0 + Duration::minutes(45),
        "reference_values": {"ref": 1.413}, "measured_before": 1.60}))).await;
    assert_eq!(r["passed"], false);
    assert_eq!(r["alerts_raised"], 1);
    let q = ec_q(&c, &d).await;
    assert_eq!(q.iter().filter(|(s, _)| s.as_deref() == Some("ok")).count(), 2, "{q:?}"); // +10 and +30 min
    assert!(q[2..].iter().all(|(s, r)| s.as_deref() == Some("suspect") && r.as_deref() == Some("ec_check_failed")), "{q:?}");
    assert!(ph_q(&c, &d).await.iter().all(|(row, _, _)| row == "ok"));
    // a new calibration at +85 min clears values from then on (+90, +110 ok; +50, +70 stay suspect)
    c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "calibration", "ts_utc": t0 + Duration::minutes(85),
        "reference_values": {"ref": 1.413}, "measured_before": 1.6, "measured_after": 1.413}))).await;
    let states: Vec<String> = ec_q(&c, &d).await.into_iter().map(|(s, _)| s.unwrap_or_default()).collect();
    assert_eq!(states, ["ok", "ok", "suspect", "suspect", "ok", "ok"]);

    // 10 % scales with the reference: 2.19 vs 2.0 passes (a fixed 0.15 would have failed it), 2.21 fails
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "check", "ts_utc": Utc::now() - Duration::minutes(2),
        "reference_values": {"ref": 2.0}, "measured_before": 2.19}))).await;
    assert_eq!(r["passed"], true);
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ec", "kind": "check", "ts_utc": Utc::now() - Duration::minutes(1),
        "reference_values": {"ref": 2.0}, "measured_before": 2.21}))).await;
    assert_eq!(r["passed"], false);
    // pH tolerance stays 0.2 pH
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ph", "kind": "check", "ts_utc": Utc::now() - Duration::minutes(1),
        "reference_values": {"ref": 7.0}, "measured_before": 7.25}))).await;
    assert_eq!(r["passed"], false);
    let r = c.ok(Method::POST, "/v1/calibrations", &bot, Some(json!({"device_id": d, "probe": "ph", "kind": "check", "ts_utc": Utc::now() - Duration::minutes(1),
        "reference_values": {"ref": 7.0}, "measured_before": 7.15}))).await;
    assert_eq!(r["passed"], true);
    // models can't log calibrations
    let m = c.token(&format!("model:{}", uniq("m")), None).await;
    let (st, _) = c.call(Method::POST, "/v1/calibrations", Some(&m), Some(json!({"device_id": d, "probe": "ph", "kind": "calibration", "ts_utc": Utc::now(), "reference_values": {}}))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn flagged_probe_blocks_only_guards_on_its_own_metric() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let ahoy = c.token("ahoy", None).await;
    // 1) drifted pH (never calibrated) must NOT block the mist guards on temp_c / water_temp_c
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 240.0).await;
    let ing = c.token(&format!("ingest:{}", s.device), None).await;
    let now = Utc::now();
    let readings: Vec<Value> = (1..20).map(|i| json!({"ts_utc": now - Duration::minutes(i), "temp_c": 23.0, "water_temp_c": 20.0, "ph": 6.0, "ec_ms_cm": 1.4})).collect();
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": s.device, "readings": readings}))).await;
    assert_eq!(r["drift_reasons"], json!(["ec_uncalibrated", "ph_uncalibrated"]));
    let (_, b) = c.suggest(&t, &v, &s, "mist_off_s", 270.0).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");

    // 2) a guard that reads EC is blocked while the EC probe is flagged, and passes once it is calibrated
    let species = uniq("testcrop");
    c.ok(Method::PUT, "/v1/limits", &ahoy, Some(json!({"species": species, "growth_stage": "any", "setting": "ec_target_ms_cm",
        "min_value": 0.8, "max_value": 2.0, "max_step": 0.2, "cooldown_min": 0, "apply_tolerance": 0.05,
        "guards": [{"applies_to": "increase", "metric": "ec_ms_cm", "agg": "max", "window_min": 60, "op": ">", "value": 1.8, "reason": "EC already high"}]}))).await;
    let s2 = c.seed(&species).await;
    c.setpoint(&s2.device, "ec_target_ms_cm", 1.3).await;
    let ing2 = c.token(&format!("ingest:{}", s2.device), None).await;
    let readings: Vec<Value> = (1..20).map(|i| json!({"ts_utc": now - Duration::minutes(i), "temp_c": 23.0, "ec_ms_cm": 1.4})).collect();
    c.ok(Method::POST, "/v1/ingest/readings", &ing2, Some(json!({"device_id": s2.device, "readings": readings}))).await;
    let (_, b) = c.suggest(&t, &v, &s2, "ec_target_ms_cm", 1.4).await;
    assert_eq!(b["suggestion"]["limit_violation"], "guard_failed", "{b}");
    assert!(b["check"]["failed_guard"]["measured"].is_null());
    assert!(b["check"]["failed_guard"]["note"].as_str().unwrap().contains("probe not flagged"), "{b}");
    calibrate(&c, &ahoy, &s2.device, "ec", now - Duration::hours(1)).await;
    let (_, b) = c.suggest(&t, &v, &s2, "ec_target_ms_cm", 1.4).await;
    assert_eq!(b["suggestion"]["status"], "pending_approval", "{b}");
    assert!((b["check"]["guards"][0]["measured"].as_f64().unwrap() - 1.4).abs() < 1e-4, "{b}");
}

#[tokio::test]
async fn daily_water_use_from_reservoir_level() {
    let c = setup().await;
    let d = uniq("dev");
    let ing = c.token(&format!("ingest:{d}"), None).await;
    let ahoy = c.token("ahoy", None).await;
    // 20 L -> 18.5 L, top-up to 25 L, -> 24 L, all on 2026-10-05 UTC
    let pts = [("2026-10-05T01:00:00Z", 20.0), ("2026-10-05T06:00:00Z", 19.0), ("2026-10-05T09:00:00Z", 18.5),
               ("2026-10-05T10:00:00Z", 25.0), ("2026-10-05T20:00:00Z", 24.0)];
    let readings: Vec<Value> = pts.iter().map(|(t, l)| json!({"ts_utc": t, "reservoir_level_l": l, "reservoir_level_pct": l * 4.0})).collect();
    c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": readings}))).await;
    let w = c.ok(Method::GET, &format!("/v1/water-use?device_id={d}&since=2026-10-01T00:00:00Z"), &ahoy, None).await;
    let day = &w["days"][0];
    assert_eq!(day["day_utc"], "2026-10-05");
    assert!((day["water_use_l"].as_f64().unwrap() - 2.5).abs() < 1e-4, "{w}");
    assert!((day["refill_l"].as_f64().unwrap() - 6.5).abs() < 1e-4, "{w}");
    // level outside 0–100 % is range-suspect
    let r = c.ok(Method::POST, "/v1/ingest/readings", &ing, Some(json!({"device_id": d, "readings": [{"ts_utc": "2026-10-05T21:00:00Z", "reservoir_level_pct": 140}]}))).await;
    assert_eq!(r["range_suspect"], 1);
}
