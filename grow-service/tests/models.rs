//! §4b model registry (driven by evals.jsonl lines), promotion gate, rollback, token gating, shadow runs,
//! test-split exclusion.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn promotion_only_via_evals_lines_with_gate_and_rollback() {
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    let ahoy = c.token("ahoy", None).await;
    // clean slate for yolo in the shared test DB (no active model, no base in shadow)
    sqlx::query("UPDATE model_versions SET status = 'retired' WHERE kind = 'yolo' AND (status = 'active' OR (is_base AND status = 'shadow'))")
        .execute(&c.pool)
        .await
        .unwrap();

    let (r1, r2) = (uniq("run"), uniq("run"));
    let (v1, v2) = (format!("yolo-{r1}"), format!("yolo-{r2}"));

    // not in evals.jsonl -> refused
    let (st, e) = register(&c, &tr, "yolo", &v1, &r1).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["error"]["code"], "run_not_in_evals");

    // in evals but candidate=false -> stays candidate
    c.write_evals(&[train_row(&r1, false)]);
    let (st, e) = register(&c, &tr, "yolo", &v1, &r1).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    assert_eq!(status(&c, &v1).await, "candidate");

    // ahoy can't register; aHoy has no promote endpoint at all
    let (st, _) = register(&c, &ahoy, "yolo", "x", &r1).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = c.call(Method::POST, &format!("/v1/model-versions/{v1}/promote"), Some(&ahoy), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // promoted:true on its own does nothing; candidate:true -> shadow
    c.append_evals(json!({"run_id": r1, "promoted": true}));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v1).await, "candidate");
    c.append_evals(train_row(&r1, true));
    let s = c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(s["results"][0]["status"], "shadow", "{s}");
    assert_eq!(status(&c, &v1).await, "shadow");

    // promote line too early -> refused, still shadow, info alert, logged
    c.append_evals(decision(&r1, "promote"));
    let s = c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(s["results"][0]["result"], "refused", "{s}");
    assert_eq!(status(&c, &v1).await, "shadow");
    let refused: i64 = sqlx::query_scalar("SELECT count(*) FROM model_events WHERE model_version = $1 AND result = 'refused'")
        .bind(&v1)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(refused, 1);
    // the same line doesn't act twice
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    let refused2: i64 = sqlx::query_scalar("SELECT count(*) FROM model_events WHERE model_version = $1 AND result = 'refused'")
        .bind(&v1)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(refused2, 1);

    // enough evidence (50 answers, all no_change: they count), but this is the first yolo promotion and
    // there is no base model to compare with -> refused
    mature(&c, &v1).await;
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v1}"), &tr, None).await;
    assert_eq!(rep["shadow"]["n"], 50);
    assert!(rep["active"].is_null() && rep["base"].is_null(), "{rep}");
    c.append_evals(decision(&r1, "promote"));
    let s = c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(s["results"][0]["result"], "refused", "{s}");
    assert!(s["results"][0]["reason"].as_str().unwrap().contains("no base model"), "{s}");
    // the trainer registers the base model: straight to shadow, no training run needed
    let base = format!("yolo-base-{r1}");
    let b = register_base(&c, &tr, "yolo", &base).await;
    assert_eq!(b["model_version"]["status"], "shadow", "{b}");
    assert_eq!(b["model_version"]["is_base"], true);
    // both shadow runs need a score before a promotion can be judged (missing scores: tests/gate.rs)
    mature(&c, &base).await;
    c.shadow_score(&base, 0.5).await;
    c.shadow_score(&v1, 0.5).await;
    c.append_evals(decision(&r1, "promote"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v1).await, "active");

    // second version: shadow, matured, promoted -> v1 retired, v2 active with previous_active = v1
    c.append_evals(train_row(&r2, true));
    let (st, e) = register(&c, &tr, "yolo", &v2, &r2).await;
    assert_eq!(st, StatusCode::CREATED, "{e}");
    assert_eq!(status(&c, &v2).await, "shadow"); // registration syncs immediately
    mature(&c, &v2).await;
    c.active_score(&v1, 0.4).await;
    c.shadow_score(&v2, 0.5).await;
    c.append_evals(decision(&r2, "promote"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v1).await, "retired");
    assert_eq!(status(&c, &v2).await, "active");
    let prev: Option<String> = sqlx::query_scalar("SELECT previous_active FROM model_versions WHERE model_version = $1")
        .bind(&v2)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(prev.as_deref(), Some(v1.as_str()));

    // exactly one active per kind (DB index)
    let e = sqlx::query("UPDATE model_versions SET status = 'active' WHERE model_version = $1").bind(&v1).execute(&c.pool).await;
    assert!(e.is_err());

    // rollback line -> v2 rolled_back, v1 active again
    c.append_evals(decision(&r2, "rollback"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v2).await, "rolled_back");
    assert_eq!(status(&c, &v1).await, "active");

    // trainer can't use the emergency endpoint; aHoy can, and it's logged
    let (st, _) = c.call(Method::POST, "/v1/model-versions/yolo/rollback", Some(&tr), Some(json!({"reason": "x"}))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let r = c.ok(Method::POST, "/v1/model-versions/yolo/rollback", &ahoy, Some(json!({"reason": "detector misfiring"}))).await;
    assert_eq!(r["rolled_back"], json!(v1));
    assert_eq!(status(&c, &v1).await, "rolled_back");
    let (st, e) = c.call(Method::POST, "/v1/model-versions/yolo/rollback", Some(&ahoy), Some(json!({"reason": "again"}))).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let ev: Value = sqlx::query_scalar("SELECT to_jsonb(e) FROM model_events e WHERE model_version = $1 AND actor = 'ahoy'")
        .bind(&v1)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(ev["to_status"], "rolled_back");
    assert_eq!(ev["detail"]["reason"], "detector misfiring");
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM activity_log WHERE route = '/v1/model-versions/{name}/rollback' AND principal = 'ahoy' AND target_id = 'yolo'")
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert!(logged >= 2);

    // reject line retires a shadow version
    let r3 = uniq("run");
    let v3 = format!("yolo-{r3}");
    c.append_evals(train_row(&r3, true));
    register(&c, &tr, "yolo", &v3, &r3).await;
    c.append_evals(decision(&r3, "reject"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v3).await, "retired");
}

#[tokio::test]
async fn promote_refused_when_shadow_scores_worse_than_base_or_active() {
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    sqlx::query("UPDATE model_versions SET status = 'retired' WHERE kind = 'patchtst' AND (status = 'active' OR (is_base AND status = 'shadow'))")
        .execute(&c.pool)
        .await
        .unwrap();
    let (r1, r2) = (uniq("run"), uniq("run"));
    let (v1, v2) = (format!("ptst-{r1}"), format!("ptst-{r2}"));
    c.write_evals(&[train_row(&r1, true), train_row(&r2, true)]);
    register(&c, &tr, "patchtst", &v1, &r1).await;
    mature(&c, &v1).await;
    // first patchtst promotion: compared with the base model's shadow run over the same period
    let base = format!("ptst-base-{r1}");
    register_base(&c, &tr, "patchtst", &base).await;
    mature(&c, &base).await;
    c.shadow_score(&base, 0.5).await;
    c.shadow_score(&v1, -0.2).await;
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v1}"), &tr, None).await;
    assert_eq!(rep["base"]["model_version"], json!(base), "{rep}");
    assert_eq!(rep["base"]["n"], 50);
    assert_eq!(rep["promotion_gate"]["score_not_worse_than"], "base");
    c.append_evals(decision(&r1, "promote"));
    let out = c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(out["results"][0]["result"], "refused", "{out}");
    assert!(out["results"][0]["reason"].as_str().unwrap().contains("worse than base"), "{out}");
    assert_eq!(status(&c, &v1).await, "shadow");
    // as good as the base or better -> promoted on the next promote line
    c.shadow_score(&v1, 0.6).await;
    c.append_evals(decision(&r1, "promote"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &v1).await, "active");

    register(&c, &tr, "patchtst", &v2, &r2).await;
    mature(&c, &v2).await;
    // give the shadow rows a bad score, and the active model a good real suggestion record
    sqlx::query("UPDATE shadow_suggestions SET compared_at = now(), agreement = 'disagree', row_score = -0.5 WHERE model_version = $1")
        .bind(&v2)
        .execute(&c.pool)
        .await
        .unwrap();
    // the active model's real suggestion 60 h ago, followed, reward 0.6
    c.active_score(&v1, 0.6).await;
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={v2}"), &tr, None).await;
    assert_eq!(rep["active"]["model_version"], json!(v1));
    assert_eq!(rep["active"]["agreement_rate"], json!(1.0), "{rep}");
    assert!((rep["active"]["outcome_score"].as_f64().unwrap() - 0.6).abs() < 1e-4, "{rep}");
    c.append_evals(decision(&r2, "promote"));
    let out = c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(out["results"][0]["result"], "refused", "{out}");
    assert!(out["results"][0]["reason"].as_str().unwrap().contains("worse than active"));
    assert_eq!(status(&c, &v2).await, "shadow");
    assert_eq!(status(&c, &v1).await, "active");
}

#[tokio::test]
async fn only_active_qwen_token_suggests_and_rollback_takes_effect_at_once() {
    let c = setup().await;
    let (v, t) = c.active_qwen().await;
    let tr = c.token("trainer", None).await;
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "ec_target_ms_cm", 1.3).await;

    // a new qwen version in shadow: its token is refused on /v1/suggestions
    let r = uniq("run");
    let vs = format!("qwen-{r}");
    c.write_evals(&[train_row(&r, true)]);
    register(&c, &tr, "qwen_vl", &vs, &r).await;
    let ts = c.token(&format!("model:{}", uniq("qs")), Some(&vs)).await;
    let (st, e) = c.suggest(&ts, &vs, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(e["error"]["params"]["reason"], "not_active_model");
    // and the active token can't post shadow rows
    let (st, e) = c
        .call(Method::POST, "/v1/shadow/suggestions", Some(&t), Some(json!({"device_id": s.device, "frame_id": s.frame_id, "prompt_sha256": sha("p"),
            "window_start": "2026-10-06T05:00:00Z", "window_end": "2026-10-06T06:00:00Z", "model_version": v, "answer": {}})))
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(e["error"]["params"]["reason"], "not_shadow_model");

    // promote the shadow one (with evidence) -> its token works, the old one doesn't
    mature(&c, &vs).await;
    c.active_score(&v, 0.3).await;
    c.shadow_score(&vs, 0.5).await;
    c.append_evals(decision(&r, "promote"));
    c.ok(Method::POST, "/v1/model-versions/sync", &tr, None).await;
    assert_eq!(status(&c, &vs).await, "active");
    let (st, b) = c.suggest(&ts, &vs, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let (st, _) = c.suggest(&t, &v, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // aHoy's emergency rollback: old version is active again, immediately
    c.ok(Method::POST, "/v1/model-versions/qwen_vl/rollback", &ahoy, Some(json!({"reason": "bad suggestions"}))).await;
    assert_eq!(status(&c, &v).await, "active");
    let (st, _) = c.suggest(&ts, &vs, &s, "ec_target_ms_cm", 1.4).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn shadow_suggestions_are_checked_never_shown_and_test_split_is_excluded() {
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    let ahoy = c.token("ahoy", None).await;
    let r = uniq("run");
    let vs = format!("qwen-shadow-{r}");
    c.write_evals(&[train_row(&r, true)]);
    register(&c, &tr, "qwen_vl", &vs, &r).await;
    assert_eq!(status(&c, &vs).await, "shadow");
    let tok = c.token(&format!("model:{}", uniq("sh")), Some(&vs)).await;

    let s = c.seed("lettuce").await;
    c.setpoint(&s.device, "mist_off_s", 210.0).await;
    c.readings(&s.device, 24.0, 21.0).await;
    c.applied(&s, "mist_off_s", 240.0, 210.0, 30).await; // a shortening was applied 30 h ago

    // a test-split day and a train day, from the split file shared with Sly's page
    let test_day = chrono::Utc::now() - chrono::Duration::days(3);
    let train_day = chrono::Utc::now() - chrono::Duration::days(2);
    std::fs::write(
        &c.st.cfg.split_file,
        format!(
            "{}\n{}\n",
            json!({"device_id": s.device, "day_utc": test_day.date_naive(), "split": "test"}),
            json!({"device_id": s.device, "day_utc": train_day.date_naive(), "split": "train"})
        ),
    )
    .unwrap();
    let f_test = c.frame(&s.device, test_day).await;
    let f_train = c.frame(&s.device, train_day).await;

    let post = |frame: Uuid, answer: Value| {
        json!({"device_id": s.device, "frame_id": frame, "prompt_sha256": sha("p"), "window_start": "2026-10-06T05:00:00Z",
               "window_end": "2026-10-06T06:00:00Z", "model_version": vs, "answer": answer})
    };
    let shorten = json!({"health": "mild_stress", "growth_stage": "veg", "recommendation": {"action_type": "misting_change", "params": {"mist_off_s": 180}, "rationale": "wilting"}});
    // would-be second shortening: recorded as rejected_by_limits (history guard), but no alert, no suggestion
    let b = c.ok(Method::POST, "/v1/shadow/suggestions", &tok, Some(post(f_test, shorten))).await;
    let row = &b["shadow_suggestion"];
    assert_eq!(row["would_status"], "rejected_by_limits", "{b}");
    assert_eq!(row["limit_violation"], "guard_failed");
    assert_eq!(row["setting"], "mist_off_s");
    assert_eq!(row["split"], "test");
    let alerts: i64 = sqlx::query_scalar("SELECT count(*) FROM alerts WHERE device_id = $1").bind(&s.device).fetch_one(&c.pool).await.unwrap();
    assert_eq!(alerts, 0);
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM suggestions WHERE device_id = $1 AND status <> 'applied'")
        .bind(&s.device)
        .fetch_one(&c.pool)
        .await
        .unwrap();
    assert_eq!(open, 0);

    // a no_change answer on the train day
    let b = c.ok(Method::POST, "/v1/shadow/suggestions", &tok, Some(post(f_train, json!({"health": "healthy", "growth_stage": "veg", "recommendation": {"action_type": "no_change", "params": {}}})))).await;
    assert_eq!(b["shadow_suggestion"]["would_status"], "no_change");
    assert!(b["shadow_suggestion"]["setting"].is_null());
    // duplicate for the same frame -> 409
    let (st, _) = c.call(Method::POST, "/v1/shadow/suggestions", Some(&tok), Some(post(f_train, json!({})))).await;
    assert_eq!(st, StatusCode::CONFLICT);
    // a no_change answer with no recommendation at all is accepted too; every answer counts for the gate
    let f3 = c.frame(&s.device, chrono::Utc::now() - chrono::Duration::hours(2)).await;
    let b = c.ok(Method::POST, "/v1/shadow/suggestions", &tok, Some(post(f3, json!({"health": "healthy", "growth_stage": "veg"})))).await;
    assert_eq!(b["shadow_suggestion"]["would_status"], "no_change", "{b}");
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={vs}"), &tr, None).await;
    assert_eq!(rep["shadow"]["n"], 3, "{rep}");

    // aHoy's approval queue never shows shadow rows
    let q = c.ok(Method::GET, &format!("/v1/suggestions?device_id={}&status=pending_approval", s.device), &ahoy, None).await;
    assert_eq!(q["suggestions"].as_array().unwrap().len(), 0);

    // trainable=true leaves out the test-split frame; without it both are listed
    let all = c.ok(Method::GET, &format!("/v1/shadow/suggestions?model_version={vs}"), &tr, None).await;
    assert_eq!(all["shadow_suggestions"].as_array().unwrap().len(), 3);
    let trn = c.ok(Method::GET, &format!("/v1/shadow/suggestions?model_version={vs}&trainable=true"), &tr, None).await;
    let rows = trn["shadow_suggestions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["frame_id"] != json!(f_test)));

    // the split is re-read when the file changes: train day re-marked test -> excluded too
    std::fs::write(
        &c.st.cfg.split_file,
        format!(
            "{}\n{}\n",
            json!({"device_id": s.device, "day_utc": test_day.date_naive(), "split": "test"}),
            json!({"device_id": s.device, "day_utc": train_day.date_naive(), "split": "test", "note": "changed"})
        ),
    )
    .unwrap();
    let trn = c.ok(Method::GET, &format!("/v1/shadow/suggestions?model_version={vs}&trainable=true"), &tr, None).await;
    let rows = trn["shadow_suggestions"].as_array().unwrap();
    assert_eq!(rows.len(), 1); // only f3 (today, unassigned) is left
    assert_eq!(rows[0]["frame_id"], json!(f3));

    // picks: frames on test days say picks_allowed=false
    let f = c.ok(Method::GET, &format!("/v1/frames/{f_test}"), &ahoy, None).await;
    assert_eq!(f["split"], "test");
    assert_eq!(f["picks_allowed"], false);
    let f = c.ok(Method::GET, &format!("/v1/frames/{}", s.frame_id), &ahoy, None).await;
    assert_eq!(f["split"], "unassigned");
    assert_eq!(f["picks_allowed"], true);

    // model tokens can't read shadow rows (aHoy, trainer, botanist only)
    let (st, _) = c.call(Method::GET, "/v1/shadow/suggestions", Some(&tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn missing_split_file_means_nothing_is_test() {
    let c = setup().await;
    assert!(!c.st.cfg.split_file.exists());
    let ahoy = c.token("ahoy", None).await;
    let s = c.seed("lettuce").await;
    let f = c.ok(Method::GET, &format!("/v1/frames/{}", s.frame_id), &ahoy, None).await;
    assert_eq!(f["split"], "unassigned");
    assert_eq!(f["picks_allowed"], true);
    let sp = c.ok(Method::GET, "/v1/splits", &ahoy, None).await;
    assert_eq!(sp["file_present"], false);
}

#[tokio::test]
async fn shadow_comparison_after_48h() {
    let c = setup().await;
    let tr = c.token("trainer", None).await;
    let r = uniq("run");
    let vs = format!("qwen-cmp-{r}");
    c.write_evals(&[train_row(&r, true)]);
    register(&c, &tr, "qwen_vl", &vs, &r).await;
    let s = c.seed("lettuce").await;
    // shadow row 50 h ago proposing mist_off_s 240 -> 210; aHoy did exactly that by hand 49 h ago
    sqlx::query("INSERT INTO setpoints (device_id, setting, ts_utc, value, source) VALUES ($1,'mist_off_s', now() - interval '60 hours', 240, 'controller_readback')")
        .bind(&s.device)
        .execute(&c.pool)
        .await
        .unwrap();
    for (zone, prop, status, viol) in [("a", 210.0, "pending_approval", None), ("b", 270.0, "rejected_by_limits", Some("guard_failed"))] {
        sqlx::query(
            "INSERT INTO shadow_suggestions (shadow_id, model_version, created_at, device_id, zone_id, frame_id, prompt_sha256, window_start, window_end,
               answer, setting, current_value, proposed_value, would_status, limit_violation, split)
             VALUES ($1,$2, now() - interval '50 hours', $3, $4, $5, $6, now(), now(), '{}', 'mist_off_s', 240, $7, $8, $9, 'train')",
        )
        .bind(Uuid::now_v7())
        .bind(&vs)
        .bind(&s.device)
        .bind(zone)
        .bind(s.frame_id)
        .bind(sha("p"))
        .bind(prop)
        .bind(status)
        .bind(viol)
        .execute(&c.pool)
        .await
        .unwrap();
    }
    // and a no_change answer 50 h ago: aHoy did change something, so it disagrees (and is scored)
    sqlx::query(
        "INSERT INTO shadow_suggestions (shadow_id, model_version, created_at, device_id, zone_id, frame_id, prompt_sha256, window_start, window_end,
           answer, would_status, split)
         VALUES ($1,$2, now() - interval '50 hours', $3, 'c', $4, $5, now(), now(), '{}', 'no_change', 'train')",
    )
    .bind(Uuid::now_v7())
    .bind(&vs)
    .bind(&s.device)
    .bind(s.frame_id)
    .bind(sha("p"))
    .execute(&c.pool)
    .await
    .unwrap();
    let ahoy = c.token("ahoy", None).await;
    c.ok(Method::POST, "/v1/actions", &ahoy, Some(json!({"ts_utc": chrono::Utc::now() - chrono::Duration::hours(49), "device_id": s.device,
        "action_type": "misting_change", "params": {"on_s": 3.5, "off_s": 210}}))).await;
    sqlx::query(
        "INSERT INTO outcomes (outcome_id, label_id, followed, window_start, window_end, before_frame_id, after_frame_id, health_before, health_after, scored_by, reward)
         VALUES ($1,$2,'yes', now() - interval '48 hours', now(), $3, $3, 'mild_stress', 'healthy', 'ahoy', 0.5)",
    )
    .bind(Uuid::now_v7())
    .bind(s.label_id)
    .bind(s.frame_id)
    .execute(&c.pool)
    .await
    .unwrap();
    let rep = c.ok(Method::GET, &format!("/v1/shadow/report?model_version={vs}"), &tr, None).await;
    let sh = &rep["shadow"];
    assert_eq!(sh["n"], 3);
    assert_eq!(sh["n_compared"], 3);
    assert!((sh["agreement_rate"].as_f64().unwrap() - 1.0 / 3.0).abs() < 1e-9, "{rep}");
    assert!((sh["refused_rate"].as_f64().unwrap() - 1.0 / 3.0).abs() < 1e-9);
    // agree row: +0.5, refused row: -1, no_change that disagreed: -0.5 -> mean -1/3
    assert!((sh["outcome_score"].as_f64().unwrap() + 1.0 / 3.0).abs() < 1e-6, "{rep}");
    let rows: Vec<(String, Option<f64>)> = sqlx::query_as("SELECT agreement, row_score::float8 FROM shadow_suggestions WHERE model_version = $1 ORDER BY zone_id")
        .bind(&vs)
        .fetch_all(&c.pool)
        .await
        .unwrap();
    assert_eq!(rows[0], ("agree".into(), Some(0.5)));
    assert_eq!(rows[1], ("disagree".into(), Some(-1.0)));
    assert_eq!(rows[2], ("disagree".into(), Some(-0.5)));
}
