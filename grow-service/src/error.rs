//! Error shape `{"error": {"code", "message", "params"?}}` (same as sampai) and the per-response log info
//! that the activity middleware writes to `activity_log`.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    RefusedScope,
    RefusedRate,
    RefusedLimits,
    Invalid,
    Error,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::RefusedScope => "refused_scope",
            Outcome::RefusedRate => "refused_rate",
            Outcome::RefusedLimits => "refused_limits",
            Outcome::Invalid => "invalid",
            Outcome::Error => "error",
        }
    }
    pub fn from_status(s: StatusCode) -> Self {
        match s.as_u16() {
            200..=299 => Outcome::Ok,
            401 | 403 => Outcome::RefusedScope,
            429 => Outcome::RefusedRate,
            400..=499 => Outcome::Invalid,
            _ => Outcome::Error,
        }
    }
}

/// Attached to a response so the activity middleware can record outcome, target and detail.
#[derive(Clone, Debug, Default)]
pub struct LogInfo {
    pub outcome: Option<Outcome>,
    pub target_id: Option<String>,
    pub detail: Value,
    /// For a mutating request that answers non-2xx: commit the handler's writes anyway (e.g. approve's
    /// re-check failure records `rejected_by_limits`). Without it, a non-2xx answer rolls the writes back.
    pub keep_writes: bool,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub params: Option<Value>,
    pub outcome: Outcome,
    pub target_id: Option<String>,
    pub retry_after_s: Option<u64>,
    pub keep_writes: bool,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            params: None,
            outcome: Outcome::from_status(status),
            target_id: None,
            retry_after_s: None,
            keep_writes: false,
        }
    }
    pub fn with_params(mut self, params: Value) -> Self {
        self.params = Some(params);
        self
    }
    pub fn with_target(mut self, target: impl ToString) -> Self {
        self.target_id = Some(target.to_string());
        self
    }
    /// Keep (commit) what the handler wrote even though the answer is an error.
    pub fn keep_writes(mut self) -> Self {
        self.keep_writes = true;
        self
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "validation_failed", message)
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", format!("{what} not found"))
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }
    /// A §4a limit check failed (409, logged as `refused_limits`).
    pub fn limits(message: impl Into<String>, params: Value) -> Self {
        let mut e = Self::new(StatusCode::CONFLICT, "limit_check_failed", message).with_params(params);
        e.outcome = Outcome::RefusedLimits;
        e
    }
    pub fn rate(retry_after_s: u64, message: impl Into<String>) -> Self {
        let mut e = Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", message)
            .with_params(json!({"retry_after_s": retry_after_s}));
        e.retry_after_s = Some(retry_after_s);
        e
    }
    pub fn internal(detail: impl std::fmt::Display) -> Self {
        tracing::error!(error = %detail, "internal error");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db) = &e {
            // CHECK / NOT NULL / FK violations from client input are 400s, unique violations 409s.
            match db.code().as_deref() {
                Some("23514") | Some("23502") | Some("23503") | Some("22P02") | Some("22003") => {
                    return ApiError::invalid(format!("rejected by the database: {}", db.message()));
                }
                Some("23505") => return ApiError::conflict("duplicate", format!("already exists: {}", db.message())),
                _ => {}
            }
        }
        ApiError::internal(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut err = json!({"code": self.code, "message": self.message});
        if let Some(p) = &self.params {
            err["params"] = p.clone();
        }
        let mut resp = (self.status, Json(json!({ "error": err }))).into_response();
        if let Some(s) = self.retry_after_s
            && let Ok(v) = HeaderValue::from_str(&s.to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        resp.extensions_mut().insert(LogInfo {
            outcome: Some(self.outcome),
            target_id: self.target_id,
            detail: json!({"code": self.code, "message": self.message, "params": self.params}),
            keep_writes: self.keep_writes,
        });
        resp
    }
}

/// JSON response with explicit log info.
pub fn logged(status: StatusCode, body: Value, info: LogInfo) -> Response {
    let mut r = (status, Json(body)).into_response();
    r.extensions_mut().insert(info);
    r
}

/// Plain JSON response; logged with the outcome implied by the status.
pub fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

pub fn ok(body: Value) -> ApiResult<Response> {
    Ok(reply(StatusCode::OK, body))
}

/// JSON response that records which record the call named.
pub fn ok_target(status: StatusCode, body: Value, target: impl ToString) -> ApiResult<Response> {
    Ok(logged(status, body, LogInfo { target_id: Some(target.to_string()), ..Default::default() }))
}
