//! Bearer tokens (stored as sha256) and fixed per-principal scopes (DATA_SPEC §4a "Access and tokens", §4b).

use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::util::{new_id, sha256_hex};

#[derive(Clone, Debug)]
pub struct Principal {
    pub token_id: Option<Uuid>,
    pub name: String,
    pub scopes: Vec<String>,
    /// Model tokens are bound to one model version (§4b).
    pub model_version: Option<String>,
}

/// Fixed scopes per principal kind. The MCP server uses the same tokens and cannot widen them.
pub fn scopes_for(principal: &str) -> Option<Vec<&'static str>> {
    let s: &[&str] = match principal {
        "ahoy" => &[
            "read", "approve", "limits_edit", "alerts_read", "alerts_ack", "pause", "activity_read", "rollback",
            "calibrations_write", "shadow_read", "model_sync", "actions_write", "contexts_write", "outcomes_write",
        ],
        "botanist" => &["read", "limits_edit", "calibrations_write", "shadow_read", "outcomes_write"],
        "trainer" => &["read", "model_register", "model_sync", "shadow_read", "outcomes_write"],
        p if p.starts_with("model:") => &["read", "suggest", "shadow", "alert_raise", "label_draft"],
        p if p.starts_with("controller:") => &["controller_ack", "setpoints_ingest", "sensor_trust_read"],
        p if p.starts_with("ingest:") => &["ingest", "setpoints_ingest"],
        _ => return None,
    };
    let valid = match principal.split_once(':') {
        None => true,
        Some((_, rest)) => {
            !rest.is_empty()
                && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        }
    };
    valid.then(|| s.to_vec())
}

impl Principal {
    pub fn anonymous() -> Self {
        Self { token_id: None, name: "anonymous".into(), scopes: vec![], model_version: None }
    }
    pub fn is_anonymous(&self) -> bool {
        self.token_id.is_none()
    }
    pub fn is_model(&self) -> bool {
        self.name.starts_with("model:")
    }
    /// Device a controller/ingest principal is bound to.
    pub fn device(&self) -> Option<&str> {
        self.name.strip_prefix("controller:").or_else(|| self.name.strip_prefix("ingest:"))
    }
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
    pub fn require(&self, scope: &str) -> ApiResult<()> {
        if self.has(scope) {
            Ok(())
        } else {
            Err(ApiError::forbidden(format!("{} may not do this (needs scope `{scope}`)", self.name))
                .with_params(json!({"scope": scope, "principal": self.name})))
        }
    }
    pub fn require_any(&self, scopes: &[&str]) -> ApiResult<()> {
        if scopes.iter().any(|s| self.has(s)) {
            Ok(())
        } else {
            Err(ApiError::forbidden(format!("{} may not do this (needs one of {scopes:?})", self.name))
                .with_params(json!({"scopes": scopes, "principal": self.name})))
        }
    }
    /// Controller and ingest tokens only act for their own device.
    pub fn require_device(&self, device_id: &str) -> ApiResult<()> {
        match self.device() {
            Some(d) if d == device_id => Ok(()),
            _ => Err(ApiError::forbidden(format!("{} may not act for device {device_id}", self.name))
                .with_params(json!({"reason": "wrong_device", "device_id": device_id}))),
        }
    }
    /// 'ahoy' or 'botanist' for human principals.
    pub fn human(&self) -> Option<&'static str> {
        match self.name.as_str() {
            "ahoy" => Some("ahoy"),
            "botanist" => Some("botanist"),
            _ => None,
        }
    }
}

pub fn hash_token(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

pub fn generate_token() -> String {
    let mut b = [0u8; 24];
    rand::fill(&mut b);
    format!("grw_{}", hex::encode(b))
}

/// Create a token; returns (token_id, plaintext token). The plaintext is shown once and never stored.
pub async fn create_token(
    pool: &PgPool,
    principal: &str,
    model_version: Option<&str>,
    label: Option<&str>,
) -> Result<(Uuid, String), String> {
    let scopes = scopes_for(principal).ok_or_else(|| format!("unknown principal `{principal}`"))?;
    if model_version.is_some() && !principal.starts_with("model:") {
        return Err("only model:<name> tokens can be bound to a model version".into());
    }
    let token = generate_token();
    let id = new_id();
    let scopes: Vec<String> = scopes.into_iter().map(String::from).collect();
    sqlx::query(
        "INSERT INTO api_tokens (token_id, principal, scopes, model_version, token_sha256, label) VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(principal)
    .bind(&scopes)
    .bind(model_version)
    .bind(hash_token(&token))
    .bind(label)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok((id, token))
}

pub async fn resolve(pool: &PgPool, token: &str) -> Result<Option<Principal>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT token_id, principal, scopes, model_version FROM api_tokens WHERE token_sha256 = $1 AND revoked_at IS NULL",
    )
    .bind(hash_token(token))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| Principal {
        token_id: Some(r.get("token_id")),
        name: r.get("principal"),
        scopes: r.get("scopes"),
        model_version: r.get("model_version"),
    }))
}
