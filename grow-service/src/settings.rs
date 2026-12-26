//! The §4a allow-list and the mapping between settings and §4 action rows.

use serde_json::{Map, Value, json};

/// Settings a model may suggest (the `limits.setting` enum). Anything else is `not_allowed`, including pump
/// runs, the backup timer, the 8-minute alarm, the watchdog, the lights-off mist interval and interlocks.
pub const ALLOWED: &[&str] = &[
    "ec_target_ms_cm",
    "ph_target",
    "air_temp_target_c",
    "rh_target_pct",
    "light_ppfd_target",
    "photoperiod_h",
    "water_temp_target_c",
    "mist_off_s",
    "mist_on_s",
];

pub const MIST: &[&str] = &["mist_off_s", "mist_on_s"];

/// Comparison tolerance: limits are stored as REAL (f32), requests arrive as f64.
pub const EPS: f64 = 1e-4;

pub fn is_allowed(setting: &str) -> bool {
    ALLOWED.contains(&setting)
}

/// "More water": a decrease of `mist_off_s` or an increase of `mist_on_s` (§4a history guard).
pub fn more_water(setting: &str, current: f64, proposed: f64) -> bool {
    match setting {
        "mist_off_s" => proposed < current - EPS,
        "mist_on_s" => proposed > current + EPS,
        _ => false,
    }
}

/// Direction of a change: 1 up, -1 down, 0 none.
pub fn direction(current: f64, proposed: f64) -> i32 {
    if proposed > current + EPS {
        1
    } else if proposed < current - EPS {
        -1
    } else {
        0
    }
}

/// Settings changed by a §4 action row: (setting, new value).
pub fn settings_from_action(action_type: &str, params: &Value) -> Vec<(&'static str, f64)> {
    let get = |k: &str| params.get(k).and_then(Value::as_f64);
    let mut out = Vec::new();
    let mut push = |s: &'static str, v: Option<f64>| {
        if let Some(v) = v {
            out.push((s, v));
        }
    };
    match action_type {
        "misting_change" | "watering_change" => {
            push("mist_off_s", get("mist_off_s").or(get("off_s")));
            push("mist_on_s", get("mist_on_s").or(get("on_s")));
        }
        "nutrient_dose" => push("ec_target_ms_cm", get("ec_target_ms_cm")),
        "ph_adjust" => push("ph_target", get("ph_target").or(get("ph_after"))),
        "climate_change" => {
            push("air_temp_target_c", get("temp_target_c").or(get("air_temp_target_c")));
            push("rh_target_pct", get("rh_target_pct"));
            push("water_temp_target_c", get("water_temp_target_c"));
        }
        "light_change" => {
            push("photoperiod_h", get("photoperiod_h"));
            push("light_ppfd_target", get("light_ppfd_target").or(get("ppfd")));
        }
        _ => {}
    }
    out
}

/// The `actions` row an applied suggestion produces (§4a: actor automation, params with the applied value;
/// mist uses the single-key v0.7 form).
pub fn action_for_setting(setting: &str, value: f64) -> (&'static str, Value) {
    let (t, key) = match setting {
        "ec_target_ms_cm" => ("nutrient_dose", "ec_target_ms_cm"),
        "ph_target" => ("ph_adjust", "ph_target"),
        "air_temp_target_c" => ("climate_change", "temp_target_c"),
        "rh_target_pct" => ("climate_change", "rh_target_pct"),
        "water_temp_target_c" => ("climate_change", "water_temp_target_c"),
        "light_ppfd_target" => ("light_change", "light_ppfd_target"),
        "photoperiod_h" => ("light_change", "photoperiod_h"),
        "mist_off_s" => ("misting_change", "mist_off_s"),
        "mist_on_s" => ("misting_change", "mist_on_s"),
        _ => ("other", "value"),
    };
    let mut m = Map::new();
    m.insert(key.into(), json!(value));
    (t, Value::Object(m))
}

/// Pull a single (setting, value) out of a §5 Answer recommendation, e.g.
/// `{"action_type": "misting_change", "params": {"mist_off_s": 240}}`. None for `no_change` or anything
/// that isn't exactly one setting.
pub fn setting_from_answer(answer: &Value) -> Option<(String, f64)> {
    let rec = answer.get("recommendation")?;
    let at = rec.get("action_type")?.as_str()?;
    if at == "no_change" {
        return None;
    }
    let params = rec.get("params")?.as_object()?;
    if params.len() != 1 {
        return None;
    }
    let (k, v) = params.iter().next()?;
    Some((k.clone(), v.as_f64()?))
}
