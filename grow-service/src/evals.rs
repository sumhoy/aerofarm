//! Reads Grow Model Trainer's `evals.jsonl` and applies model registry changes (§4b).
//! - training row with `"candidate": true`  → candidate → shadow
//! - `{"run_id", "event": "promote"}`        → shadow → active (after the server's evidence gate)
//! - `{"run_id", "event": "reject"}`         → candidate/shadow → retired
//! - `{"run_id", "event": "rollback"}`       → active → rolled_back, previous active restored
//!
//! Each line acts at most once (`model_events.evals_line_sha256`). Lines for run_ids that aren't registered
//! yet are skipped and picked up after registration. A sync runs inside the caller's transaction (the
//! request's, or its own in the background task) under a transaction-level advisory lock, so two syncs
//! never act on the same line.

use std::path::Path;

use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, Row};

use crate::activity::log_internal;
use crate::shadow;
use crate::util::{new_id, sha256_hex};
use crate::{AppState, settings::EPS};

const SYNC_LOCK_KEY: i64 = 0x6772_6f77_5f65_7631; // "grow_ev1"

pub struct EvalLine {
    pub sha: String,
    pub value: Value,
}

pub fn read_lines(path: &Path) -> Vec<EvalLine> {
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok().map(|v| EvalLine { sha: sha256_hex(l.as_bytes()), value: v }))
        .collect()
}

pub fn training_row<'a>(lines: &'a [EvalLine], run_id: &str) -> Option<&'a Value> {
    lines
        .iter()
        .map(|l| &l.value)
        .find(|v| v.get("event").is_none() && v.get("run_id").and_then(Value::as_str) == Some(run_id))
}

async fn processed(c: &mut PgConnection, sha: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM model_events WHERE evals_line_sha256 = $1)").bind(sha).fetch_one(&mut *c).await
}

#[allow(clippy::too_many_arguments)]
async fn event<'e, E: sqlx::PgExecutor<'e>>(
    ex: E,
    version: &str,
    from: Option<&str>,
    to: Option<&str>,
    actor: &str,
    source: &str,
    sha: Option<&str>,
    result: &str,
    detail: &Value,
) -> Result<bool, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO model_events (event_id, model_version, from_status, to_status, actor, source, evals_line_sha256, result, detail)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (evals_line_sha256) DO NOTHING",
    )
    .bind(new_id())
    .bind(version)
    .bind(from)
    .bind(to)
    .bind(actor)
    .bind(source)
    .bind(sha)
    .bind(result)
    .bind(detail)
    .execute(ex)
    .await?;
    Ok(r.rows_affected() == 1)
}

async fn refuse(c: &mut PgConnection, version: &str, status: &str, sha: &str, ev: &str, reason: &str, extra: Value) -> Result<Value, sqlx::Error> {
    let detail = json!({"event": ev, "reason": reason, "info": extra});
    if event(&mut *c, version, Some(status), None, "trainer", "evals_jsonl", Some(sha), "refused", &detail).await? {
        sqlx::query(
            "INSERT INTO alerts (alert_id, device_id, raised_by, kind, severity, message, detail) VALUES ($1,'system','server','other','info',$2,$3)",
        )
        .bind(new_id())
        .bind(format!("evals.jsonl `{ev}` for {version} was not applied: {reason}"))
        .bind(&detail)
        .execute(&mut *c)
        .await?;
        log_internal(&mut *c, "evals_sync", Some(version), &json!({"result": "refused", "detail": detail})).await?;
    }
    Ok(json!({"model_version": version, "event": ev, "result": "refused", "reason": reason}))
}

/// A report block's outcome score, only when it rests on at least one scored row.
fn score_of(block: &Value) -> Option<f64> {
    if block["scored_n"].as_i64().unwrap_or(0) > 0 { block["outcome_score"].as_f64() } else { None }
}

/// Which scores the promotion gate needs but doesn't have yet, from a shadow report: the candidate's own,
/// and the side it is compared with (the active model, or for a first promotion the base model).
/// ("candidate" | "active" | "base", that block).
pub fn missing_scores(report: &Value) -> Vec<(&'static str, &Value)> {
    let mut out = Vec::new();
    if score_of(&report["shadow"]).is_none() {
        out.push(("candidate", &report["shadow"]));
    }
    let (other, label) = if report["active"].is_null() { (&report["base"], "base") } else { (&report["active"], "active") };
    if !other.is_null() && score_of(other).is_none() {
        out.push((label, other));
    }
    out
}

/// Roll back the active model of `kind`; its previous active (if retired) becomes active again.
/// Ok(Err(msg)) when there is nothing to roll back.
pub async fn rollback(
    c: &mut PgConnection,
    kind: &str,
    actor: &str,
    source: &str,
    sha: Option<&str>,
    reason: &str,
) -> Result<Result<Value, String>, sqlx::Error> {
    let mut tx = c.begin().await?;
    let Some(cur) = sqlx::query("SELECT model_version, previous_active FROM model_versions WHERE kind = $1 AND status = 'active' FOR UPDATE")
        .bind(kind)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Err(format!("no active {kind} model")));
    };
    let current: String = cur.get("model_version");
    let previous: Option<String> = cur.get("previous_active");
    sqlx::query("UPDATE model_versions SET status = 'rolled_back', ended_at = now() WHERE model_version = $1")
        .bind(&current)
        .execute(&mut *tx)
        .await?;
    if !event(&mut *tx, &current, Some("active"), Some("rolled_back"), actor, source, sha, "applied", &json!({"reason": reason, "restored": previous})).await? {
        tx.rollback().await?;
        return Ok(Err("already processed".into()));
    }
    let mut restored = None;
    if let Some(p) = &previous {
        let n = sqlx::query(
            "UPDATE model_versions SET status = 'active', active_since = now(), ended_at = NULL WHERE model_version = $1 AND status = 'retired'",
        )
        .bind(p)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 1 {
            event(&mut *tx, p, Some("retired"), Some("active"), actor, source, None, "applied", &json!({"reason": "rollback", "replaces": current})).await?;
            restored = Some(p.clone());
        }
    }
    tx.commit().await?;
    Ok(Ok(json!({"kind": kind, "rolled_back": current, "active": restored})))
}

/// Re-read evals.jsonl and apply new lines. Returns what happened (applied or refused) for each acting line.
pub async fn sync(st: &AppState, c: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
    let mut outer = c.begin().await?; // a savepoint inside a request transaction, else its own transaction
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(SYNC_LOCK_KEY).execute(&mut *outer).await?;
    let out = sync_lines(st, &mut outer).await?;
    outer.commit().await?;
    Ok(out)
}

async fn sync_lines(st: &AppState, c: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
    let lines = read_lines(&st.cfg.evals_path);
    let mut out = Vec::new();
    for line in &lines {
        let v = &line.value;
        let Some(run_id) = v.get("run_id").and_then(Value::as_str) else { continue };
        let Some(mv) = sqlx::query("SELECT model_version, kind, status, is_base FROM model_versions WHERE train_run_id = $1")
            .bind(run_id)
            .fetch_optional(&mut *c)
            .await?
        else {
            continue;
        };
        if processed(&mut *c, &line.sha).await? {
            continue;
        }
        let version: String = mv.get("model_version");
        let kind: String = mv.get("kind");
        let status: String = mv.get("status");
        let is_base: bool = mv.get("is_base");

        match v.get("event").and_then(Value::as_str) {
            None => {
                // training row: candidate → shadow
                if v.get("candidate").and_then(Value::as_bool) != Some(true) || status != "candidate" {
                    continue;
                }
                let mut tx = c.begin().await?;
                sqlx::query("UPDATE model_versions SET status = 'shadow', shadow_since = now() WHERE model_version = $1 AND status = 'candidate'")
                    .bind(&version)
                    .execute(&mut *tx)
                    .await?;
                let d = json!({"run_id": run_id, "test_n": v.get("test_n"), "stage_acc": v.get("stage_acc"), "health_acc": v.get("health_acc")});
                if event(&mut *tx, &version, Some("candidate"), Some("shadow"), "trainer", "evals_jsonl", Some(&line.sha), "applied", &d).await? {
                    tx.commit().await?;
                    log_internal(&mut *c, "evals_sync", Some(&version), &json!({"result": "applied", "to": "shadow"})).await?;
                    out.push(json!({"model_version": version, "event": "candidate", "result": "applied", "status": "shadow"}));
                } else {
                    tx.rollback().await?;
                }
            }
            Some("promote") => {
                // the base model is comparison only and never goes live (also a DB CHECK)
                if is_base {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "promote", "base model is comparison only", json!({"is_base": true})).await?);
                    continue;
                }
                if status != "shadow" {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "promote", "not_in_shadow", json!({})).await?);
                    continue;
                }
                // only a version whose own evals.jsonl training row says candidate=true
                let has_candidate_row = lines.iter().any(|l| {
                    l.value.get("event").is_none()
                        && l.value.get("run_id").and_then(Value::as_str) == Some(run_id)
                        && l.value.get("candidate").and_then(Value::as_bool) == Some(true)
                });
                if !has_candidate_row {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "promote", "no evals.jsonl training row with candidate=true for this run", json!({"run_id": run_id})).await?);
                    continue;
                }
                let report = shadow::report(&mut *c, &version).await?.unwrap_or(Value::Null);
                let sh = &report["shadow"];
                let hours = sh["hours_in_shadow"].as_f64().unwrap_or(0.0);
                let n = sh["n"].as_i64().unwrap_or(0);
                let mut why = Vec::new();
                if hours + EPS < st.cfg.shadow_min_hours as f64 {
                    why.push(format!("only {hours:.1} h in shadow (needs {})", st.cfg.shadow_min_hours));
                }
                if n < st.cfg.shadow_min_count {
                    why.push(format!("only {n} shadow answers (needs {}; no_change answers count)", st.cfg.shadow_min_count));
                }
                // compare with the live model; for the first promotion of a kind, with the base model's shadow run.
                // A missing score never lets a model through: candidate and comparison side must both be scored.
                let (other, label) = if report["active"].is_null() { (&report["base"], "base") } else { (&report["active"], "active") };
                for (who, block) in missing_scores(&report) {
                    let mv = block["model_version"].as_str().unwrap_or("?");
                    why.push(match who {
                        "candidate" => format!("missing score: candidate {mv} has no scored shadow answers yet"),
                        "active" => format!("missing score: active model {mv} has no outcome score over this shadow period yet"),
                        _ => format!("missing score: base model {mv} has no scored shadow answers over this shadow period yet"),
                    });
                }
                if other.is_null() {
                    why.push(format!(
                        "no active {kind} model and no base model to compare with: register the base model (\"base\": true) and let it run in shadow first"
                    ));
                } else if let (Some(s), Some(a)) = (score_of(sh), score_of(other))
                    && s + EPS < a
                {
                    why.push(format!("shadow outcome_score {s:.3} is worse than {label} {a:.3}"));
                }
                if !why.is_empty() {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "promote", &why.join("; "), report).await?);
                    continue;
                }
                let mut tx = c.begin().await?;
                let old: Option<String> =
                    sqlx::query_scalar("SELECT model_version FROM model_versions WHERE kind = $1 AND status = 'active' FOR UPDATE")
                        .bind(&kind)
                        .fetch_optional(&mut *tx)
                        .await?;
                if !event(&mut *tx, &version, Some("shadow"), Some("active"), "trainer", "evals_jsonl", Some(&line.sha), "applied", &json!({"replaces": old, "report": report})).await? {
                    tx.rollback().await?;
                    continue;
                }
                if let Some(o) = &old {
                    sqlx::query("UPDATE model_versions SET status = 'retired', ended_at = now() WHERE model_version = $1")
                        .bind(o)
                        .execute(&mut *tx)
                        .await?;
                    event(&mut *tx, o, Some("active"), Some("retired"), "server", "evals_jsonl", None, "applied", &json!({"replaced_by": version})).await?;
                }
                sqlx::query(
                    "UPDATE model_versions SET status = 'active', active_since = now(), previous_active = $2 WHERE model_version = $1",
                )
                .bind(&version)
                .bind(&old)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                log_internal(&mut *c, "evals_sync", Some(&version), &json!({"result": "applied", "to": "active", "replaces": old})).await?;
                out.push(json!({"model_version": version, "event": "promote", "result": "applied", "status": "active", "replaces": old}));
            }
            Some("reject") => {
                if status != "candidate" && status != "shadow" {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "reject", "not_candidate_or_shadow", json!({})).await?);
                    continue;
                }
                let mut tx = c.begin().await?;
                sqlx::query("UPDATE model_versions SET status = 'retired', ended_at = now() WHERE model_version = $1")
                    .bind(&version)
                    .execute(&mut *tx)
                    .await?;
                if event(&mut *tx, &version, Some(&status), Some("retired"), "trainer", "evals_jsonl", Some(&line.sha), "applied", &json!({"shadow_summary": v.get("shadow_summary")})).await? {
                    tx.commit().await?;
                    log_internal(&mut *c, "evals_sync", Some(&version), &json!({"result": "applied", "to": "retired"})).await?;
                    out.push(json!({"model_version": version, "event": "reject", "result": "applied", "status": "retired"}));
                } else {
                    tx.rollback().await?;
                }
            }
            Some("rollback") => {
                if status != "active" {
                    out.push(refuse(&mut *c, &version, &status, &line.sha, "rollback", "not_active", json!({})).await?);
                    continue;
                }
                match rollback(&mut *c, &kind, "trainer", "evals_jsonl", Some(&line.sha), "evals.jsonl rollback line").await? {
                    Ok(r) => {
                        log_internal(&mut *c, "evals_sync", Some(&version), &json!({"result": "applied", "rollback": r})).await?;
                        out.push(json!({"model_version": version, "event": "rollback", "result": "applied", "detail": r}));
                    }
                    Err(msg) => tracing::warn!(msg, "rollback line not applied"),
                }
            }
            Some(other) => {
                let other = other.to_owned();
                out.push(refuse(&mut *c, &version, &status, &line.sha, &other, "unknown_event", json!({})).await?);
            }
        }
    }
    Ok(out)
}
