//! §4b sensor trust: pH/EC drift flagging from `calibration_events`, per probe, and `sensor_fault` alerts.
//!
//! - pH: flagged when not calibrated within 14 days, or a check after the last calibration was > 0.2 pH off.
//! - EC: flagged when not calibrated within 30 days, or a check was off by > 10 % of the reference.
//!
//! A flagged probe marks only ITS value (`ph_quality` / `ec_quality`); the rest of the row stays usable.
//! While a probe is flagged, automatic dosing that relies on it must pause. The service never actuates: it
//! publishes `auto_ph_dosing_allowed` / `auto_ec_dosing_allowed` on GET /v1/devices/{id}/sensor-trust for
//! the reservoir controller to poll.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::util::new_id;

pub const PH_STALE_DAYS: i32 = 14;
pub const EC_STALE_DAYS: i32 = 30;
/// pH check: |measured − reference| > 0.2 pH fails.
pub const PH_TOLERANCE: f64 = 0.2;
/// EC check: |measured − reference| > 10 % of the reference fails.
pub const EC_TOLERANCE_FRACTION: f64 = 0.10;
/// The controller must pause dosing if it can't read sensor-trust for this long.
pub const DOSING_FAIL_SAFE_S: u64 = 900;
pub const DOSING_POLL_S: u64 = 60;

pub fn stale_days(probe: &str) -> Option<i32> {
    match probe {
        "ph" => Some(PH_STALE_DAYS),
        "ec" => Some(EC_STALE_DAYS),
        _ => None,
    }
}

/// Did a check pass? None for probes without a drift rule.
pub fn check_passed(probe: &str, reference: f64, measured: f64) -> Option<bool> {
    match probe {
        "ph" => Some((measured - reference).abs() <= PH_TOLERANCE + 1e-9),
        "ec" => Some((measured - reference).abs() <= EC_TOLERANCE_FRACTION * reference.abs() + 1e-9),
        _ => None,
    }
}

pub fn tolerance_json(probe: &str) -> Value {
    match probe {
        "ph" => json!({"abs": PH_TOLERANCE, "unit": "pH"}),
        "ec" => json!({"fraction_of_reference": EC_TOLERANCE_FRACTION}),
        _ => Value::Null,
    }
}

/// Re-evaluate the per-probe drift flags on a device's rows in [from, until]. Only `ph_quality` /
/// `ec_quality` change; row `quality` (range, sensor_error) is left alone. Returns the reasons now set.
pub async fn reflag(c: &mut PgConnection, device: &str, from: DateTime<Utc>, until: Option<DateTime<Utc>>) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"
WITH r AS (
  SELECT sr.device_id, sr.ts_utc,
    CASE WHEN sr.ph IS NOT NULL THEN (
      SELECT CASE
        WHEN c.ts IS NULL OR sr.ts_utc - c.ts > make_interval(days => $4) THEN 'ph_uncalibrated'
        WHEN EXISTS (SELECT 1 FROM calibration_events k WHERE k.device_id = sr.device_id AND k.probe = 'ph'
                     AND k.kind = 'check' AND k.passed = false AND k.ts_utc > c.ts AND k.ts_utc <= sr.ts_utc)
          THEN 'ph_check_failed'
      END
      FROM (SELECT max(ts_utc) AS ts FROM calibration_events c WHERE c.device_id = sr.device_id AND c.probe = 'ph'
              AND c.kind = 'calibration' AND c.ts_utc <= sr.ts_utc) c
    ) END AS ph_reason,
    CASE WHEN sr.ec_ms_cm IS NOT NULL THEN (
      SELECT CASE
        WHEN c.ts IS NULL OR sr.ts_utc - c.ts > make_interval(days => $5) THEN 'ec_uncalibrated'
        WHEN EXISTS (SELECT 1 FROM calibration_events k WHERE k.device_id = sr.device_id AND k.probe = 'ec'
                     AND k.kind = 'check' AND k.passed = false AND k.ts_utc > c.ts AND k.ts_utc <= sr.ts_utc)
          THEN 'ec_check_failed'
      END
      FROM (SELECT max(ts_utc) AS ts FROM calibration_events c WHERE c.device_id = sr.device_id AND c.probe = 'ec'
              AND c.kind = 'calibration' AND c.ts_utc <= sr.ts_utc) c
    ) END AS ec_reason
  FROM sensor_readings sr
  WHERE sr.device_id = $1 AND sr.ts_utc >= $2 AND ($3::timestamptz IS NULL OR sr.ts_utc <= $3)
    AND (sr.ph IS NOT NULL OR sr.ec_ms_cm IS NOT NULL)
)
UPDATE sensor_readings s SET
  ph_quality        = CASE WHEN s.ph IS NULL THEN NULL WHEN r.ph_reason IS NULL THEN 'ok' ELSE 'suspect' END,
  ph_quality_reason = r.ph_reason,
  ec_quality        = CASE WHEN s.ec_ms_cm IS NULL THEN NULL WHEN r.ec_reason IS NULL THEN 'ok' ELSE 'suspect' END,
  ec_quality_reason = r.ec_reason
FROM r
WHERE s.device_id = r.device_id AND s.ts_utc = r.ts_utc
RETURNING s.ph_quality_reason, s.ec_quality_reason
"#,
    )
    .bind(device)
    .bind(from)
    .bind(until)
    .bind(PH_STALE_DAYS)
    .bind(EC_STALE_DAYS)
    .fetch_all(&mut *c)
    .await?;
    let mut out: Vec<String> = rows.into_iter().flat_map(|(a, b)| [a, b]).flatten().collect();
    out.sort();
    out.dedup();
    Ok(out)
}

fn alert_message(device: &str, reason: &str) -> String {
    match reason {
        "ph_uncalibrated" => format!("pH probe on {device} not calibrated in the last {PH_STALE_DAYS} days. Its pH values are marked suspect (kept out of training and of guards that use pH) and automatic pH dosing should be paused until it is calibrated."),
        "ph_check_failed" => format!("pH probe on {device} failed a check (more than {PH_TOLERANCE} pH off the reference). pH values are suspect and automatic pH dosing should be paused until the next calibration."),
        "ec_uncalibrated" => format!("EC probe on {device} not calibrated in the last {EC_STALE_DAYS} days. Its EC values are marked suspect (kept out of training and of guards that use EC) and automatic EC-based nutrient dosing should be paused until it is calibrated."),
        _ => format!("EC probe on {device} failed a check (more than {:.0} % off the reference). EC values are suspect and automatic EC-based nutrient dosing should be paused until the next calibration.", EC_TOLERANCE_FRACTION * 100.0),
    }
}

/// Raise one warn `sensor_fault` alert per probe that went suspect: it says the probe is flagged and that
/// automatic dosing relying on it is paused. Not raised again while one is open for that probe, nor (after an
/// ack) for the same reason until the probe has been calibrated again.
pub async fn raise_alerts(c: &mut PgConnection, device: &str, reasons: &[String]) -> Result<usize, sqlx::Error> {
    let mut raised = 0;
    for probe in ["ph", "ec"] {
        let Some(reason) = reasons.iter().find(|r| r.starts_with(&format!("{probe}_"))) else { continue };
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM alerts a WHERE a.device_id = $1 AND a.kind = 'sensor_fault' AND a.detail->>'probe' = $2
                 AND (a.acked_at IS NULL OR (a.detail->>'reason' = $3 AND a.created_at > COALESCE(
                      (SELECT max(logged_at) FROM calibration_events k WHERE k.device_id = $1 AND k.probe = $2 AND k.kind = 'calibration'),
                      '-infinity'))))",
        )
        .bind(device)
        .bind(probe)
        .bind(reason)
        .fetch_one(&mut *c)
        .await?;
        if exists {
            continue;
        }
        let dosing = if probe == "ph" { "auto_ph_dosing" } else { "auto_ec_dosing" };
        sqlx::query(
            "INSERT INTO alerts (alert_id, device_id, raised_by, kind, severity, message, detail)
             VALUES ($1, $2, 'server', 'sensor_fault', 'warn', $3, $4)",
        )
        .bind(new_id())
        .bind(device)
        .bind(alert_message(device, reason))
        .bind(json!({"probe": probe, "reason": reason, "dosing_paused": dosing}))
        .execute(&mut *c)
        .await?;
        raised += 1;
    }
    Ok(raised)
}

/// Drift state of one probe at `at`: None = trusted, Some(reason) = flagged. Probes without a drift rule are
/// never flagged.
pub async fn probe_state(c: &mut PgConnection, device: &str, probe: &str, at: DateTime<Utc>) -> Result<Option<String>, sqlx::Error> {
    let Some(days) = stale_days(probe) else { return Ok(None) };
    let last_cal: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(ts_utc) FROM calibration_events WHERE device_id = $1 AND probe = $2 AND kind = 'calibration' AND ts_utc <= $3",
    )
    .bind(device)
    .bind(probe)
    .bind(at)
    .fetch_one(&mut *c)
    .await?;
    let Some(cal) = last_cal else { return Ok(Some(format!("{probe}_uncalibrated"))) };
    if at - cal > chrono::Duration::days(days as i64) {
        return Ok(Some(format!("{probe}_uncalibrated")));
    }
    let failed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM calibration_events WHERE device_id = $1 AND probe = $2 AND kind = 'check'
                        AND passed = false AND ts_utc > $3 AND ts_utc <= $4)",
    )
    .bind(device)
    .bind(probe)
    .bind(cal)
    .bind(at)
    .fetch_one(&mut *c)
    .await?;
    Ok(failed.then(|| format!("{probe}_check_failed")))
}
