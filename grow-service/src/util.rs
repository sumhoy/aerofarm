use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Timelike, Utc};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

pub type Q = HashMap<String, String>;

/// Record ids are UUID v7 (time-sortable), DATA_SPEC §0.
pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

pub fn parse_body<T: DeserializeOwned>(b: &[u8]) -> ApiResult<T> {
    if b.is_empty() {
        return Err(ApiError::invalid("JSON body required"));
    }
    serde_json::from_slice(b).map_err(|e| ApiError::invalid(format!("invalid JSON body: {e}")))
}

pub fn floor_minute(t: DateTime<Utc>) -> DateTime<Utc> {
    t.with_second(0).and_then(|t| t.with_nanosecond(0)).unwrap_or(t)
}

pub fn utc_day(t: DateTime<Utc>) -> NaiveDate {
    t.date_naive()
}

pub fn q_str<'a>(q: &'a Q, k: &str) -> Option<&'a str> {
    q.get(k).map(|s| s.as_str()).filter(|s| !s.is_empty())
}

pub fn q_ts(q: &Q, k: &str) -> ApiResult<Option<DateTime<Utc>>> {
    match q_str(q, k) {
        None => Ok(None),
        Some(s) => DateTime::parse_from_rfc3339(s)
            .map(|d| Some(d.with_timezone(&Utc)))
            .map_err(|_| ApiError::invalid(format!("`{k}` must be an ISO 8601 timestamp, e.g. 2026-10-02T05:00:00Z"))),
    }
}

pub fn q_uuid(q: &Q, k: &str) -> ApiResult<Option<Uuid>> {
    match q_str(q, k) {
        None => Ok(None),
        Some(s) => s.parse().map(Some).map_err(|_| ApiError::invalid(format!("`{k}` must be a UUID"))),
    }
}

pub fn q_bool(q: &Q, k: &str) -> ApiResult<Option<bool>> {
    match q_str(q, k) {
        None => Ok(None),
        Some("true") | Some("1") => Ok(Some(true)),
        Some("false") | Some("0") => Ok(Some(false)),
        Some(_) => Err(ApiError::invalid(format!("`{k}` must be true or false"))),
    }
}

pub fn q_limit(q: &Q, default: i64, max: i64) -> ApiResult<i64> {
    match q_str(q, "limit") {
        None => Ok(default),
        Some(s) => s
            .parse::<i64>()
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| ApiError::invalid(format!("`limit` must be 1..={max}"))),
    }
}

/// device_id / zone_id slugs (DATA_SPEC §0).
pub fn check_slug(what: &str, v: &str) -> ApiResult<()> {
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err(ApiError::invalid(format!("`{what}` must be a lowercase slug"))) }
}

pub fn check_sha256(what: &str, v: &str) -> ApiResult<()> {
    if v.len() == 64 && v.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("`{what}` must be 64 lowercase hex characters")))
    }
}
