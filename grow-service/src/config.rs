//! Settings from the environment. Defaults are the safe ones: bind to localhost, controller sending off.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// `GROW_BIND`, default `127.0.0.1:8790`.
    pub bind: String,
    /// `GROW_EVALS_PATH`, Grow Model Trainer's eval/decision file.
    pub evals_path: PathBuf,
    /// `GROW_EVALS_POLL_S`, how often the background task re-reads evals.jsonl (0 = only on /sync).
    pub evals_poll_s: u64,
    /// `GROW_SPLIT_FILE`, the §9 split file shared with Sly's label page.
    pub split_file: PathBuf,
    /// `GROW_CONTROLLER_SEND`, default false. Even when true nothing is sent: no controller integration exists.
    pub controller_send: bool,
    /// Requests per minute per model token (§4a: 60).
    pub model_rpm: usize,
    /// `POST /v1/suggestions` per device per UTC day (§4a: 10).
    pub suggestions_per_device_day: i64,
    /// Promotion gate (§4b): minimum hours in shadow and shadow suggestions.
    pub shadow_min_hours: i64,
    pub shadow_min_count: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8790".into(),
            evals_path: "/990ep/ml/evals/evals.jsonl".into(),
            evals_poll_s: 60,
            split_file: "/990ep/ml/datasets/aer/splits/split_assignments.jsonl".into(),
            controller_send: false,
            model_rpm: 60,
            suggestions_per_device_day: 10,
            shadow_min_hours: 72,
            shadow_min_count: 50,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let d = Self::default();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Self {
            bind: var("GROW_BIND").unwrap_or(d.bind),
            evals_path: var("GROW_EVALS_PATH").map(PathBuf::from).unwrap_or(d.evals_path),
            evals_poll_s: var("GROW_EVALS_POLL_S").and_then(|v| v.parse().ok()).unwrap_or(d.evals_poll_s),
            split_file: var("GROW_SPLIT_FILE").map(PathBuf::from).unwrap_or(d.split_file),
            controller_send: var("GROW_CONTROLLER_SEND").is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on")),
            ..d
        }
    }
}
