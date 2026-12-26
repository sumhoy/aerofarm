//! Every request (any principal, reads and refused calls included) is appended to `activity_log` before the
//! response goes out. If the log write fails, the request fails with 500 `activity_log_failed`.
//!
//! Mutating requests (anything but GET/HEAD/OPTIONS) that get past auth run in ONE Postgres transaction
//! (`db::Tx`): the handler's writes and the activity_log row commit together or not at all.
//! - 2xx (or an error marked `keep_writes`): log row inserted in the same transaction, then commit. If the
//!   log insert or the commit fails, nothing is saved and the caller gets 500 `activity_log_failed`; a
//!   reduced log row recording that failure is then attempted on its own.
//! - any other answer: the handler's writes are rolled back, and the call is logged on its own (as for
//!   reads and refused calls).
//!
//! Also: bearer-token auth and the 60 requests/minute limit per model token (§4a).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::auth::{self, Principal};
use crate::db::Tx;
use crate::error::{ApiError, LogInfo, Outcome};
use crate::util::new_id;

const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct RateLimiter {
    windows: Mutex<HashMap<Uuid, VecDeque<Instant>>>,
}

impl RateLimiter {
    /// Sliding one-minute window per token. Err(retry_after_s) when over the limit.
    pub fn check(&self, token: Uuid, per_minute: usize) -> Result<(), u64> {
        let now = Instant::now();
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        let w = map.entry(token).or_default();
        while w.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
            w.pop_front();
        }
        if w.len() >= per_minute {
            let oldest = *w.front().unwrap_or(&now);
            let wait = 60u64.saturating_sub(now.duration_since(oldest).as_secs()).max(1);
            return Err(wait);
        }
        w.push_back(now);
        Ok(())
    }
}

fn redact(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| {
                    let lk = k.to_ascii_lowercase();
                    if lk.contains("token") || lk.contains("secret") || lk.contains("password") {
                        (k, Value::String("[redacted]".into()))
                    } else {
                        (k, redact(v))
                    }
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(redact).collect()),
        other => other,
    }
}

pub async fn middleware(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let route = req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_owned());
    if route.as_deref() == Some("/health") {
        return next.run(req).await;
    }
    let route = route.unwrap_or_else(|| "unmatched".into());
    let method = req.method().to_string();
    let channel = match req.headers().get("x-grow-channel").and_then(|v| v.to_str().ok()) {
        Some("mcp") => "mcp",
        _ => "api",
    };
    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|s| s.trim().to_owned());

    let (parts, body) = req.into_parts();
    let query = parts.uri.query().map(str::to_owned);
    let bytes = match to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => {
            let resp = ApiError::invalid("body too large or unreadable").into_response();
            return finish(&st, &Principal::anonymous(), channel, &method, &route, json!({}), resp).await;
        }
    };
    let mut request = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&bytes).map(redact).unwrap_or_else(|_| json!({"_unparsed_bytes": bytes.len()}))
    };
    if let Some(q) = query {
        request = json!({"query": q, "body": request});
    }

    let principal = match bearer {
        None => Principal::anonymous(),
        Some(t) => match auth::resolve(&st.pool, &t).await {
            Ok(Some(p)) => p,
            Ok(None) => Principal::anonymous(),
            Err(e) => {
                let resp = ApiError::internal(e).into_response();
                return finish(&st, &Principal::anonymous(), channel, &method, &route, request, resp).await;
            }
        },
    };

    let mutating = !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
    let resp = if principal.is_anonymous() {
        ApiError::unauthorized("missing or unknown bearer token").into_response()
    } else if let (true, Some(tid)) = (principal.is_model(), principal.token_id)
        && let Err(retry) = st.rate.check(tid, st.cfg.model_rpm)
    {
        ApiError::rate(retry, format!("more than {} requests per minute for this model token", st.cfg.model_rpm))
            .into_response()
    } else {
        let mut req = Request::from_parts(parts, Body::from(bytes));
        req.extensions_mut().insert(principal.clone());
        if mutating {
            let tx = match st.pool.begin().await {
                Ok(t) => Tx::new(t),
                Err(e) => {
                    let resp = ApiError::internal(e).into_response();
                    return finish(&st, &principal, channel, &method, &route, request, resp).await;
                }
            };
            req.extensions_mut().insert(tx.clone());
            let resp = next.run(req).await;
            return finish_tx(&st, &principal, channel, &method, &route, request, resp, tx).await;
        }
        next.run(req).await
    };
    finish(&st, &principal, channel, &method, &route, request, resp).await
}

fn log_failed() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": {"code": "activity_log_failed", "message": "the request could not be logged, so it was failed and nothing was saved"}})),
    )
        .into_response()
}

/// End of a mutating request: commit the handler's writes together with the log row, or roll back.
#[allow(clippy::too_many_arguments)]
async fn finish_tx(
    st: &AppState,
    p: &Principal,
    channel: &str,
    method: &str,
    route: &str,
    request: Value,
    resp: Response,
    tx: Tx,
) -> Response {
    let Some(mut t) = tx.take().await else {
        return finish(st, p, channel, method, route, request, resp).await;
    };
    let info = resp.extensions().get::<LogInfo>().cloned().unwrap_or_default();
    let status = resp.status();
    if !(status.is_success() || info.keep_writes) {
        if let Err(e) = t.rollback().await {
            tracing::warn!(error = %e, route, "rollback failed");
        }
        return finish(st, p, channel, method, route, request, resp).await;
    }
    let outcome = info.outcome.unwrap_or(Outcome::from_status(status));
    let detail = if info.detail.is_null() { json!({}) } else { info.detail };
    let target = info.target_id.as_deref();
    let res = match insert_log(&mut *t, &p.name, channel, method, route, target, &request, status.as_u16() as i16, outcome, &detail).await {
        Ok(()) => t.commit().await.map_err(|e| ("commit", e)),
        Err(e) => {
            if let Err(re) = t.rollback().await {
                tracing::warn!(error = %re, route, "rollback failed (the connection is discarded, which also rolls back)");
            }
            Err(("activity_log insert", e))
        }
    };
    match res {
        Ok(()) => resp,
        Err((step, e)) => {
            tracing::error!(error = %e, route, step, "activity_log write failed; request rolled back and failed");
            // Record the failed attempt on its own, without the request body (which may be what failed).
            let fallback = insert_log(
                &st.pool,
                &p.name,
                channel,
                method,
                route,
                target,
                &json!({"_request_not_stored": "the activity_log write for this request failed; its changes were rolled back"}),
                500,
                Outcome::Error,
                &json!({"code": "activity_log_failed", "step": step, "error": e.to_string(), "handler_status": status.as_u16()}),
            )
            .await;
            if let Err(e2) = fallback {
                tracing::error!(error = %e2, route, "fallback activity_log row also failed");
            }
            log_failed()
        }
    }
}

async fn finish(
    st: &AppState,
    p: &Principal,
    channel: &str,
    method: &str,
    route: &str,
    request: Value,
    resp: Response,
) -> Response {
    let info = resp.extensions().get::<LogInfo>().cloned().unwrap_or_default();
    let status = resp.status();
    let outcome = info.outcome.unwrap_or(Outcome::from_status(status));
    let detail = if info.detail.is_null() { json!({}) } else { info.detail };
    let r = insert_log(
        &st.pool,
        &p.name,
        channel,
        method,
        route,
        info.target_id.as_deref(),
        &request,
        status.as_u16() as i16,
        outcome,
        &detail,
    )
    .await;
    match r {
        Ok(()) => resp,
        Err(e) => {
            tracing::error!(error = %e, route, "activity_log write failed; failing the request");
            log_failed()
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_log<'e>(
    ex: impl sqlx::PgExecutor<'e>,
    principal: &str,
    channel: &str,
    method: &str,
    route: &str,
    target_id: Option<&str>,
    request: &Value,
    status_code: i16,
    outcome: Outcome,
    detail: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO activity_log (log_id, principal, channel, method, route, target_id, request, status_code, outcome, detail)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(new_id())
    .bind(principal)
    .bind(channel)
    .bind(method)
    .bind(route)
    .bind(target_id)
    .bind(request)
    .bind(status_code)
    .bind(outcome.as_str())
    .bind(detail)
    .execute(ex)
    .await
    .map(|_| ())
}

/// Log a server-side action (background task), principal `server`, channel `internal`.
pub async fn log_internal<'e>(ex: impl sqlx::PgExecutor<'e>, task: &str, target_id: Option<&str>, detail: &Value) -> Result<(), sqlx::Error> {
    insert_log(ex, "server", "internal", "TASK", task, target_id, &json!({}), 200, Outcome::Ok, detail).await
}
