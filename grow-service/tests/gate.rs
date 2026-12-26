//! §4b promotion gate: a missing score never lets a model through. If the candidate, the active model,
//! or (first promotion of a kind) the base model has no score yet, the promote line is refused once,
//! with an info alert naming the missing score. The base model is comparison only: a promote line for it
//! is refused, and the DB refuses an active base.

mod common;

use axum::http::Method;
use common::*;
use serde_json::{Value, json};
use tokio::sync::Mutex;

/// Both tests use the yolo kind (one base per kind may be in shadow), so they take turns.
static YOLO: Mutex<()> = Mutex::const_new(());

async fn promote(c: &Ctx, tr: &str, run: &str) -> Value {
    c.append_evals(decision(run, "promote"));
    let out = c.ok(Method::POST, "/v1/model-versions/sync", tr, None).await;
    out["results"][0].clone()
}

async fn retire_yolo(c: &Ctx) {
    sqlx::query("UPDATE model_versions SET status = 'retired' WHERE kind = 'yolo' AND (status = 'active' OR (is_base AND status = 'shadow'))")
        .execute(&c.pool)
        .await
        .unwrap();
}

async fn refused_alerts(c: &Ctx, v: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT message FROM alerts WHERE device_id = 'system' AND severity = 'info' AND message LIKE $1 ORDER BY created_at")
        .bind(format!("%`promote` for {v} %"))
        .fetch_all(&c.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn promote_refused_while_any_score_is_missing() {
    let _yolo = YOLO.lock().await;
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    // this binary owns yolo while it runs: no active model, no base in shadow
    retire_yolo(&c).await;
    let (r1, r2) = (uniq("run"), uniq("run"));
    let (v1, v2) = (format!("yolo-g-{r1}"), format!("yolo-g-{r2}"));
    c.write_evals(&[train_row(&r1, true), train_row(&r2, true)]);
    register(&c, &tr, "yolo", &v1, &r1).await;
    mature(&c, &v1).await; // 73 h, 50 answers, none scored yet
    let base = format!("yolo-g-base-{r1}");
    register_base(&c, &tr, "yolo", &base).await;
    mature(&c, &base).await;

    // 1. first promotion, nothing scored: both the candidate's and the base's score are missing
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v1}"), &tr, None).await;
    assert_eq!(rep["promotion_gate"]["missing_scores"], json!(["candidate", "base"]), "{rep}");
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "refused", "{r}");
    let why = r["reason"].as_str().unwrap();
    assert!(why.contains(&format!("missing score: candidate {v1}")), "{why}");
    assert!(why.contains(&format!("missing score: base model {base}")), "{why}");
    assert_eq!(status(&c, &v1).await, "shadow");

    // 2. candidate scored, base still not: refused, the alert names the base score
    c.shadow_score(&v1, 0.5).await;
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "refused", "{r}");
    let why = r["reason"].as_str().unwrap();
    assert!(why.contains("missing score: base model") && !why.contains("candidate"), "{why}");
    assert_eq!(status(&c, &v1).await, "shadow");

    // 3. base scored, candidate's scores cleared: refused for the candidate's score alone
    c.shadow_score(&base, 0.4).await;
    sqlx::query("UPDATE shadow_suggestions SET row_score = NULL WHERE model_version = $1").bind(&v1).execute(&c.pool).await.unwrap();
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "refused", "{r}");
    let why = r["reason"].as_str().unwrap();
    assert!(why.contains("missing score: candidate") && !why.contains("base model"), "{why}");

    // each refused line raised exactly one info alert saying which score is missing
    let alerts = refused_alerts(&c, &v1).await;
    assert_eq!(alerts.len(), 3, "{alerts:?}");
    assert!(alerts[0].contains("missing score: candidate") && alerts[0].contains("missing score: base model"), "{alerts:?}");
    assert!(alerts[1].contains("missing score: base model") && !alerts[1].contains("candidate"), "{alerts:?}");
    assert!(alerts[2].contains("missing score: candidate") && !alerts[2].contains("base model"), "{alerts:?}");
    // a refused line is refused once: re-syncing doesn't refuse or alert again
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(refused_alerts(&c, &v1).await.len(), 3);

    // both scored -> promoted
    c.shadow_score(&v1, 0.5).await;
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v1}"), &tr, None).await;
    assert_eq!(rep["promotion_gate"]["missing_scores"], json!([]), "{rep}");
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "applied", "{r}");
    assert_eq!(status(&c, &v1).await, "active");

    // 4. next version vs the active model, which has no outcome score over the shadow period: refused,
    //    even though the candidate itself is well scored
    register(&c, &tr, "yolo", &v2, &r2).await;
    mature(&c, &v2).await;
    c.shadow_score(&v2, 0.9).await;
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v2}"), &tr, None).await;
    assert_eq!(rep["promotion_gate"]["missing_scores"], json!(["active"]), "{rep}");
    let r = promote(&c, &tr, &r2).await;
    assert_eq!(r["result"], "refused", "{r}");
    assert!(r["reason"].as_str().unwrap().contains(&format!("missing score: active model {v1}")), "{r}");
    assert_eq!(status(&c, &v2).await, "shadow");
    assert_eq!(status(&c, &v1).await, "active");
    let alerts = refused_alerts(&c, &v2).await;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(alerts[0].contains("missing score: active model"), "{alerts:?}");

    // the active model gets a score -> promoted
    c.active_score(&v1, 0.4).await;
    let r = promote(&c, &tr, &r2).await;
    assert_eq!(r["result"], "applied", "{r}");
    assert_eq!(status(&c, &v2).await, "active");
    assert_eq!(status(&c, &v1).await, "retired");
}

#[tokio::test]
async fn base_model_is_comparison_only_and_never_goes_live() {
    let _yolo = YOLO.lock().await;
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    retire_yolo(&c).await;
    let r1 = uniq("run");
    let v1 = format!("yolo-b-{r1}");
    let base = format!("yolo-b-base-{r1}");
    c.write_evals(&[train_row(&r1, true)]);
    let b = register_base(&c, &tr, "yolo", &base).await;
    assert_eq!(b["model_version"]["status"], "shadow", "{b}");
    // the base has every piece of evidence a promotion would need: 73 h, 50 answers, a good score
    mature(&c, &base).await;
    c.shadow_score(&base, 0.9).await;

    // a promote line for the base (its run id is base:<model_version>) -> refused once, info alert
    let r = promote(&c, &tr, &format!("base:{base}")).await;
    assert_eq!(r["result"], "refused", "{r}");
    assert_eq!(r["reason"], "base model is comparison only", "{r}");
    assert_eq!(status(&c, &base).await, "shadow");
    let alerts = refused_alerts(&c, &base).await;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(alerts[0].contains("base model is comparison only"), "{alerts:?}");
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(refused_alerts(&c, &base).await.len(), 1);
    let ev: i64 = sqlx::query_scalar("SELECT count(*) FROM model_events WHERE model_version = $1 AND result = 'refused'")
        .bind(&base)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(ev, 1);

    // DB guard: even a direct write can't make a base active
    let e = sqlx::query("UPDATE model_versions SET status = 'active', active_since = now() WHERE model_version = $1")
        .bind(&base)
        .execute(&c.pool)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("model_versions_base_never_active"), "{e}");
    let e = sqlx::query(
        "INSERT INTO model_versions (model_version, kind, adapter_path, train_run_id, status, registered_by, is_base)
         VALUES ($1, 'patchtst', '/tmp/x', $1, 'active', 'trainer', true)",
    )
    .bind(format!("ptst-b-base-{r1}"))
    .execute(&c.pool)
    .await
    .unwrap_err();
    assert!(e.to_string().contains("model_versions_base_never_active"), "{e}");
    assert_eq!(status(&c, &base).await, "shadow");

    // a non-base version in shadow whose evals.jsonl candidate row is gone (file rewritten) -> refused
    register(&c, &tr, "yolo", &v1, &r1).await;
    assert_eq!(status(&c, &v1).await, "shadow");
    mature(&c, &v1).await;
    c.shadow_score(&v1, 0.9).await;
    c.write_evals(&[train_row(&r1, false)]);
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "refused", "{r}");
    assert!(r["reason"].as_str().unwrap().contains("candidate=true"), "{r}");
    assert_eq!(status(&c, &v1).await, "shadow");

    // with its candidate=true row and scores at least as good as the base -> it goes live, the base stays shadow
    c.append_evals(train_row(&r1, true));
    let r = promote(&c, &tr, &r1).await;
    assert_eq!(r["result"], "applied", "{r}");
    assert_eq!(status(&c, &v1).await, "active");
    assert_eq!(status(&c, &base).await, "shadow");
}
