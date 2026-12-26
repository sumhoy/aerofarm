//! The §4a limit checker. Order (first failure is recorded): not_allowed → disabled → current_unknown →
//! out_of_range → step_too_large → cooldown → guard_failed → another_open.

use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::settings::{self, EPS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A new suggestion: a history-guard hit asks the caller to open a root_check alert.
    Create,
    /// Re-check at approval (excludes the suggestion itself from `another_open`).
    Recheck,
    /// Shadow run: same checks, no side effects.
    Shadow,
}

pub struct CheckReq<'a> {
    pub device_id: &'a str,
    pub zone_id: Option<&'a str>,
    pub setting: &'a str,
    pub proposed: f64,
    pub stage: Option<&'a str>,
    pub exclude: Option<Uuid>,
    pub mode: Mode,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CheckOutcome {
    pub violation: Option<&'static str>,
    pub limit_id: Option<Uuid>,
    pub limit_version: Option<i32>,
    pub species: Option<String>,
    pub current_value: Option<f64>,
    pub guards: Vec<Value>,
    pub failed_guard: Option<Value>,
    pub note: Option<String>,
    /// A history guard with `on_block: alert_root_check` blocked (only acted on in Mode::Create).
    pub root_check: bool,
}

impl CheckOutcome {
    pub fn passed(&self) -> bool {
        self.violation.is_none()
    }
    pub fn detail(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// Body for a 409 at approval: `{check, guard?, measured?}`.
    pub fn conflict_params(&self) -> Value {
        json!({
            "check": self.violation,
            "guard": self.failed_guard.as_ref().and_then(|g| g.get("guard")).cloned(),
            "measured": self.failed_guard.as_ref().and_then(|g| g.get("measured")).cloned(),
            "note": self.note,
        })
    }
}

struct LimitRow {
    limit_id: Uuid,
    version: i32,
    min: f64,
    max: f64,
    max_step: f64,
    cooldown_min: i32,
    guards: Value,
    enabled: bool,
}

pub async fn current_setpoint(c: &mut PgConnection, device: &str, setting: &str) -> Result<Option<f64>, sqlx::Error> {
    sqlx::query_scalar("SELECT value::float8 FROM setpoints WHERE device_id = $1 AND setting = $2 ORDER BY ts_utc DESC LIMIT 1")
        .bind(device)
        .bind(setting)
        .fetch_optional(&mut *c)
        .await
}

pub async fn active_species(c: &mut PgConnection, device: &str, zone: Option<&str>) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT species FROM grow_contexts
         WHERE device_id = $1 AND ended_at IS NULL AND started_at <= now()
           AND ($2::text IS NULL OR zone_id = $2 OR zone_id IS NULL)
         ORDER BY (zone_id IS NOT DISTINCT FROM $2) DESC, started_at DESC LIMIT 1",
    )
    .bind(device)
    .bind(zone)
    .fetch_optional(&mut *c)
    .await
}

pub async fn is_paused(c: &mut PgConnection, device: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, bool>("SELECT suggestions_paused FROM device_flags WHERE device_id = $1")
        .bind(device)
        .fetch_optional(&mut *c)
        .await?
        .unwrap_or(false))
}

async fn find_limit(c: &mut PgConnection, species: &str, stage: Option<&str>, setting: &str) -> Result<Option<LimitRow>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT limit_id, version, min_value::float8 AS min, max_value::float8 AS max, max_step::float8 AS max_step,
                cooldown_min, guards, enabled
         FROM limits WHERE species = $1 AND setting = $2 AND (growth_stage = 'any' OR growth_stage = $3)
         ORDER BY (growth_stage = 'any') ASC, version DESC LIMIT 1",
    )
    .bind(species)
    .bind(setting)
    .bind(stage)
    .fetch_optional(&mut *c)
    .await?;
    Ok(row.map(|r| LimitRow {
        limit_id: r.get("limit_id"),
        version: r.get("version"),
        min: r.get("min"),
        max: r.get("max"),
        max_step: r.get("max_step"),
        cooldown_min: r.get("cooldown_min"),
        guards: r.get("guards"),
        enabled: r.get("enabled"),
    }))
}

const METRICS: &[&str] = &[
    "temp_c", "rh_pct", "light_lux", "light_ppfd", "ec_ms_cm", "ph", "water_temp_c", "mist_pressure_bar",
    "reservoir_level_pct", "reservoir_level_l",
];

/// Per-probe trust (§4b): pH and EC values only count while their probe isn't flagged.
pub fn probe_filter(metric: &str) -> &'static str {
    match metric {
        "ph" => " AND ph_quality = 'ok'",
        "ec_ms_cm" => " AND ec_quality = 'ok'",
        _ => "",
    }
}

/// Aggregate over the last `window_min` minutes: rows with `quality = 'ok'` (no range/sensor error) and, for
/// pH/EC, only values whose probe isn't flagged. A drifted pH probe doesn't hide temp_c. None = no usable readings.
async fn sensor_agg(c: &mut PgConnection, device: &str, metric: &str, agg: &str, window_min: i64) -> Result<(Option<f64>, i64), sqlx::Error> {
    let f = match agg {
        "max" => "max",
        "min" => "min",
        _ => "avg",
    };
    let probe = probe_filter(metric);
    let sql = format!(
        "SELECT {f}({metric})::float8, count({metric}) FROM sensor_readings
         WHERE device_id = $1 AND quality = 'ok'{probe} AND ts_utc > now() - make_interval(mins => $2::int)"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(device).bind(window_min as i32).fetch_one(&mut *c).await?;
    Ok((row.get(0), row.get(1)))
}

fn compare(measured: f64, op: &str, value: f64) -> bool {
    match op {
        ">" => measured > value,
        ">=" => measured >= value,
        "<" => measured < value,
        "<=" => measured <= value,
        _ => true, // unknown operator: block (unknown isn't safe)
    }
}

pub async fn run(c: &mut PgConnection, r: &CheckReq<'_>) -> Result<CheckOutcome, sqlx::Error> {
    let mut out = CheckOutcome::default();
    macro_rules! fail {
        ($v:expr, $note:expr) => {{
            out.violation = Some($v);
            out.note = Some($note.to_string());
            return Ok(out);
        }};
    }

    // 1. not_allowed
    if !settings::is_allowed(r.setting) {
        fail!("not_allowed", format!("`{}` is not in the allow-list", r.setting));
    }
    out.current_value = current_setpoint(&mut *c, r.device_id, r.setting).await?;
    let Some(species) = active_species(&mut *c, r.device_id, r.zone_id).await? else {
        fail!("not_allowed", "no active grow context for this device/zone");
    };
    out.species = Some(species.clone());
    let Some(limit) = find_limit(&mut *c, &species, r.stage, r.setting).await? else {
        fail!("not_allowed", format!("no limits row for {species} / {}", r.setting));
    };
    out.limit_id = Some(limit.limit_id);
    out.limit_version = Some(limit.version);

    // 2. disabled (limit row disabled or the device's pause switch)
    if !limit.enabled {
        fail!("disabled", "this limits row is disabled");
    }
    if is_paused(&mut *c, r.device_id).await? {
        fail!("disabled", "suggestions are paused for this device");
    }

    // 3. current_unknown
    let Some(cur) = out.current_value else {
        fail!("current_unknown", "no controller setpoint known for this setting");
    };

    // 4. out_of_range
    if r.proposed < limit.min - EPS || r.proposed > limit.max + EPS {
        fail!("out_of_range", format!("{} outside {}–{}", r.proposed, limit.min, limit.max));
    }

    // 5. step_too_large
    if (r.proposed - cur).abs() > limit.max_step + EPS {
        fail!("step_too_large", format!("|{} − {}| > max_step {}", r.proposed, cur, limit.max_step));
    }

    // 6. cooldown (an APPLIED change to the same setting on this device)
    if limit.cooldown_min > 0 {
        let recent: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM suggestions WHERE device_id = $1 AND setting = $2 AND status = 'applied'
                            AND applied_at > now() - make_interval(mins => $3))",
        )
        .bind(r.device_id)
        .bind(r.setting)
        .bind(limit.cooldown_min)
        .fetch_one(&mut *c)
        .await?;
        if recent {
            fail!("cooldown", format!("applied change within the last {} min", limit.cooldown_min));
        }
    }

    // 7. guards (all evaluated for display; first failure recorded)
    let dir = settings::direction(cur, r.proposed);
    let empty = vec![];
    for g in limit.guards.as_array().unwrap_or(&empty) {
        let applies_to = g.get("applies_to").and_then(Value::as_str).unwrap_or("any");
        if g.get("kind").and_then(Value::as_str) == Some("history") {
            let applies = applies_to == "more_water" && settings::more_water(r.setting, cur, r.proposed);
            if !applies {
                out.guards.push(json!({"guard": g, "applies": false, "pass": true}));
                continue;
            }
            let lookback = g.get("lookback_h").and_then(Value::as_i64).unwrap_or(48) as i32;
            let prev = sqlx::query(
                "SELECT suggestion_id, setting, current_value::float8 AS cur, applied_value::float8 AS applied, applied_at
                 FROM suggestions WHERE device_id = $1 AND setting = ANY($2) AND status = 'applied'
                   AND applied_at > now() - make_interval(hours => $3)
                 ORDER BY applied_at DESC LIMIT 1",
            )
            .bind(r.device_id)
            .bind(settings::MIST)
            .bind(lookback)
            .fetch_optional(&mut *c)
            .await?;
            let (blocked, previous) = match prev {
                Some(p) => {
                    let s: String = p.get("setting");
                    let c: Option<f64> = p.get("cur");
                    let a: Option<f64> = p.get("applied");
                    let mw = matches!((c, a), (Some(c), Some(a)) if settings::more_water(&s, c, a));
                    let id: Uuid = p.get("suggestion_id");
                    (mw, json!({"suggestion_id": id, "setting": s, "from": c, "to": a, "more_water": mw}))
                }
                None => (false, Value::Null),
            };
            let entry = json!({"guard": g, "applies": true, "previous": previous, "pass": !blocked});
            if blocked {
                if g.get("on_block").and_then(Value::as_str) == Some("alert_root_check") {
                    out.root_check = true;
                }
                if out.failed_guard.is_none() {
                    out.failed_guard = Some(entry.clone());
                }
            }
            out.guards.push(entry);
            continue;
        }
        // sensor guard
        let applies = match applies_to {
            "increase" => dir > 0,
            "decrease" => dir < 0,
            _ => true,
        };
        if !applies {
            out.guards.push(json!({"guard": g, "applies": false, "pass": true}));
            continue;
        }
        let metric = g.get("metric").and_then(Value::as_str).unwrap_or("");
        let entry = if !METRICS.contains(&metric) {
            json!({"guard": g, "applies": true, "measured": null, "pass": false, "note": "unknown metric"})
        } else {
            let agg = g.get("agg").and_then(Value::as_str).unwrap_or("max");
            let window = g.get("window_min").and_then(Value::as_i64).unwrap_or(60);
            let (measured, n) = sensor_agg(&mut *c, r.device_id, metric, agg, window).await?;
            let op = g.get("op").and_then(Value::as_str).unwrap_or(">");
            let value = g.get("value").and_then(Value::as_f64).unwrap_or(f64::NAN);
            let blocked = match measured {
                None => true, // no usable readings: unknown isn't safe
                Some(m) => compare(m, op, value),
            };
            let mut e = json!({"guard": g, "applies": true, "measured": measured, "n_readings": n, "pass": !blocked});
            if measured.is_none() {
                e["note"] = json!(if probe_filter(metric).is_empty() {
                    "no usable (quality ok) readings in the window"
                } else {
                    "no usable readings in the window (quality ok and the probe not flagged)"
                });
            }
            e
        };
        if entry["pass"] == json!(false) && out.failed_guard.is_none() {
            out.failed_guard = Some(entry.clone());
        }
        out.guards.push(entry);
    }
    if out.failed_guard.is_some() {
        let reason = out.failed_guard.as_ref().and_then(|g| g["guard"]["reason"].as_str()).unwrap_or("guard failed").to_owned();
        out.violation = Some("guard_failed");
        out.note = Some(reason);
        return Ok(out);
    }

    // 8. another_open
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM suggestions WHERE device_id = $1 AND status IN ('pending_approval','approved','sent')
                        AND ($2::uuid IS NULL OR suggestion_id <> $2))",
    )
    .bind(r.device_id)
    .bind(r.exclude)
    .fetch_one(&mut *c)
    .await?;
    if open {
        fail!("another_open", "this device already has an open suggestion");
    }
    let _ = r.mode;
    Ok(out)
}
