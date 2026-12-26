//! §4b shadow runs: 48 h comparison against what actually happened, and the shadow report used by the
//! promotion gate.

use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::settings;

pub const COMPARE_AFTER_H: i64 = 48;

#[derive(Debug, Clone)]
pub struct Scored {
    pub agreement: &'static str,
    pub matched_action_id: Option<Uuid>,
    pub outcome_reward: Option<f64>,
    pub row_score: Option<f64>,
}

/// Compare one (shadow or real) suggestion made at `created_at` with the 48 h after it.
pub async fn score(
    c: &mut PgConnection,
    device: &str,
    created_at: DateTime<Utc>,
    setting: Option<&str>,
    current: Option<f64>,
    proposed: Option<f64>,
    refused: bool,
) -> Result<Scored, sqlx::Error> {
    let end = created_at + Duration::hours(COMPARE_AFTER_H);
    // Every change to an allow-list setting in the window: manual rows by aHoy and automation rows written
    // when a suggestion was applied. "from" is the setpoint just before the change.
    let rows = sqlx::query(
        "SELECT action_id, action_type, params, ts_utc FROM actions
         WHERE device_id = $1 AND ts_utc > $2 AND ts_utc <= $3 ORDER BY ts_utc",
    )
    .bind(device)
    .bind(created_at)
    .bind(end)
    .fetch_all(&mut *c)
    .await?;
    let mut changes: Vec<(Uuid, &'static str, f64, Option<f64>)> = Vec::new();
    for r in rows {
        let at: String = r.get("action_type");
        let params: Value = r.get("params");
        let ts: DateTime<Utc> = r.get("ts_utc");
        let id: Uuid = r.get("action_id");
        for (s, v) in settings::settings_from_action(&at, &params) {
            let from: Option<f64> = sqlx::query_scalar(
                "SELECT value::float8 FROM setpoints WHERE device_id = $1 AND setting = $2 AND ts_utc < $3 ORDER BY ts_utc DESC LIMIT 1",
            )
            .bind(device)
            .bind(s)
            .bind(ts)
            .fetch_optional(&mut *c)
            .await?;
            changes.push((id, s, v, from));
        }
    }
    let (agree, matched) = match setting {
        None => (changes.is_empty(), None),
        Some(s) => {
            let d = match (current, proposed) {
                (Some(c), Some(p)) => settings::direction(c, p),
                _ => 0,
            };
            let m = changes.iter().find(|(_, cs, v, from)| {
                *cs == s && d != 0 && from.is_some_and(|f| settings::direction(f, *v) == d)
            });
            (m.is_some(), m.map(|c| c.0))
        }
    };
    let outcome: Option<f64> = sqlx::query_scalar(
        "SELECT avg(o.reward)::float8 FROM outcomes o
           JOIN labels l ON l.label_id = o.label_id JOIN frames f ON f.frame_id = l.frame_id
         WHERE f.device_id = $1 AND o.window_start >= $2 AND o.window_start < $3",
    )
    .bind(device)
    .bind(created_at)
    .bind(end)
    .fetch_one(&mut *c)
    .await?;
    let row_score = if refused { Some(-1.0) } else { outcome.map(|r| if agree { r } else { -r }) };
    Ok(Scored { agreement: if agree { "agree" } else { "disagree" }, matched_action_id: matched, outcome_reward: outcome, row_score })
}

/// Fill in the comparison for shadow rows that are at least 48 h old. Returns how many were compared.
pub async fn compare_due(c: &mut PgConnection) -> Result<usize, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT shadow_id, device_id, created_at, setting, current_value::float8 AS cur, proposed_value::float8 AS prop, would_status
         FROM shadow_suggestions WHERE compared_at IS NULL AND created_at <= now() - make_interval(hours => $1)
         ORDER BY created_at LIMIT 1000",
    )
    .bind(COMPARE_AFTER_H as i32)
    .fetch_all(&mut *c)
    .await?;
    let n = rows.len();
    for r in rows {
        let device: String = r.get("device_id");
        let setting: Option<String> = r.get("setting");
        let status: String = r.get("would_status");
        let s = score(
            &mut *c,
            &device,
            r.get("created_at"),
            setting.as_deref(),
            r.get("cur"),
            r.get("prop"),
            status == "rejected_by_limits",
        )
        .await?;
        sqlx::query(
            "UPDATE shadow_suggestions SET compared_at = now(), agreement = $2, matched_action_id = $3, outcome_reward = $4, row_score = $5
             WHERE shadow_id = $1",
        )
        .bind(r.get::<Uuid, _>("shadow_id"))
        .bind(s.agreement)
        .bind(s.matched_action_id)
        .bind(s.outcome_reward)
        .bind(s.row_score)
        .execute(&mut *c)
        .await?;
    }
    Ok(n)
}

fn rate(num: i64, den: i64) -> Value {
    if den > 0 { json!(num as f64 / den as f64) } else { Value::Null }
}

/// Shadow report for one version, plus the same numbers for the current active model of the same kind over
/// the same period (computed on its real suggestions; refused = rejected_by_limits).
pub async fn report(c: &mut PgConnection, model_version: &str) -> Result<Option<Value>, sqlx::Error> {
    crate::tasks::compare_shadow(&mut *c).await?;
    let Some(mv) = sqlx::query("SELECT kind, status, shadow_since, is_base FROM model_versions WHERE model_version = $1")
        .bind(model_version)
        .fetch_optional(&mut *c)
        .await?
    else {
        return Ok(None);
    };
    let kind: String = mv.get("kind");
    let status: String = mv.get("status");
    let shadow_since: Option<DateTime<Utc>> = mv.get("shadow_since");
    let is_base: bool = mv.get("is_base");
    let s = sqlx::query(
        "SELECT count(*) AS n, count(compared_at) AS n_compared,
                count(*) FILTER (WHERE agreement = 'agree') AS agree,
                count(*) FILTER (WHERE would_status = 'rejected_by_limits') AS refused,
                avg(row_score)::float8 AS score, count(row_score) AS scored_n,
                count(*) FILTER (WHERE split = 'test') AS test_split_n
         FROM shadow_suggestions WHERE model_version = $1",
    )
    .bind(model_version)
    .fetch_one(&mut *c)
    .await?;
    let n: i64 = s.get("n");
    let n_compared: i64 = s.get("n_compared");
    let hours = shadow_since.map(|t| (Utc::now() - t).num_minutes() as f64 / 60.0);
    let shadow = json!({
        "model_version": model_version,
        "status": status,
        "is_base": is_base,
        "shadow_since": shadow_since,
        "hours_in_shadow": hours,
        "n": n,
        "n_compared": n_compared,
        "agreement_rate": rate(s.get("agree"), n_compared),
        "refused_rate": rate(s.get("refused"), n),
        "outcome_score": s.get::<Option<f64>, _>("score"),
        "scored_n": s.get::<i64, _>("scored_n"),
        "test_split_n": s.get::<i64, _>("test_split_n"),
    });

    let active: Option<String> =
        sqlx::query_scalar("SELECT model_version FROM model_versions WHERE kind = $1 AND status = 'active'")
            .bind(&kind)
            .fetch_optional(&mut *c)
            .await?;
    let active_json = match (&active, shadow_since) {
        (Some(av), Some(since)) if av != model_version => {
            let rows = sqlx::query(
                "SELECT device_id, created_at, setting, current_value::float8 AS cur, proposed_value::float8 AS prop, status
                 FROM suggestions WHERE model_version = $1 AND created_at >= $2
                   AND created_at <= now() - make_interval(hours => $3) ORDER BY created_at LIMIT 2000",
            )
            .bind(av)
            .bind(since)
            .bind(COMPARE_AFTER_H as i32)
            .fetch_all(&mut *c)
            .await?;
            let total: i64 = sqlx::query_scalar("SELECT count(*) FROM suggestions WHERE model_version = $1 AND created_at >= $2")
                .bind(av)
                .bind(since)
                .fetch_one(&mut *c)
                .await?;
            let refused_total: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM suggestions WHERE model_version = $1 AND created_at >= $2 AND status = 'rejected_by_limits'",
            )
            .bind(av)
            .bind(since)
            .fetch_one(&mut *c)
            .await?;
            let (mut agree, mut scored, mut sum) = (0i64, 0i64, 0f64);
            let compared = rows.len() as i64;
            for r in rows {
                let device: String = r.get("device_id");
                let setting: String = r.get("setting");
                let st: String = r.get("status");
                let sc = score(&mut *c, &device, r.get("created_at"), Some(&setting), r.get("cur"), r.get("prop"), st == "rejected_by_limits").await?;
                if sc.agreement == "agree" {
                    agree += 1;
                }
                if let Some(x) = sc.row_score {
                    scored += 1;
                    sum += x;
                }
            }
            json!({
                "model_version": av,
                "n": total,
                "n_compared": compared,
                "agreement_rate": rate(agree, compared),
                "refused_rate": rate(refused_total, total),
                "outcome_score": if scored > 0 { json!(sum / scored as f64) } else { Value::Null },
                "scored_n": scored,
            })
        }
        (Some(av), _) => json!({"model_version": av}),
        (None, _) => Value::Null,
    };
    // The base model's shadow run over the same period: what the first promotion of a kind is compared with.
    let base: Option<String> = sqlx::query_scalar(
        "SELECT model_version FROM model_versions WHERE kind = $1 AND is_base AND model_version <> $2 AND status = 'shadow'
         ORDER BY registered_at DESC LIMIT 1",
    )
    .bind(&kind)
    .bind(model_version)
    .fetch_optional(&mut *c)
    .await?;
    let base_json = match base {
        Some(bv) => {
            let b = sqlx::query(
                "SELECT count(*) AS n, count(compared_at) AS n_compared, count(*) FILTER (WHERE agreement = 'agree') AS agree,
                        count(*) FILTER (WHERE would_status = 'rejected_by_limits') AS refused,
                        avg(row_score)::float8 AS score, count(row_score) AS scored_n
                 FROM shadow_suggestions WHERE model_version = $1 AND ($2::timestamptz IS NULL OR created_at >= $2)",
            )
            .bind(&bv)
            .bind(shadow_since)
            .fetch_one(&mut *c)
            .await?;
            let bn: i64 = b.get("n");
            let bc: i64 = b.get("n_compared");
            json!({
                "model_version": bv,
                "since": shadow_since,
                "n": bn,
                "n_compared": bc,
                "agreement_rate": rate(b.get("agree"), bc),
                "refused_rate": rate(b.get("refused"), bn),
                "outcome_score": b.get::<Option<f64>, _>("score"),
                "scored_n": b.get::<i64, _>("scored_n"),
            })
        }
        None => Value::Null,
    };
    Ok(Some(json!({"kind": kind, "shadow": shadow, "active": active_json, "base": base_json})))
}
