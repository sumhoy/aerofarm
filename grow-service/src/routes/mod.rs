mod activity;
mod alerts;
mod calibrations;
mod context;
mod devices;
mod ingest;
mod limits;
mod models;
mod shadow;
mod suggestions;

use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Router, middleware};
use serde_json::json;

use crate::AppState;
use crate::error::{ApiError, reply};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        // ingest (HTTP push; an adapter calls these until we know how the hardware connects)
        .route("/v1/ingest/readings", post(ingest::readings))
        .route("/v1/ingest/frames", post(ingest::frames))
        .route("/v1/ingest/mist-events", post(ingest::mist_events))
        .route("/v1/ingest/wall-events", post(ingest::wall_events))
        .route("/v1/ingest/setpoints", post(ingest::setpoints))
        // reads
        .route("/v1/readings", get(ingest::list_readings))
        .route("/v1/frames", get(ingest::list_frames))
        .route("/v1/frames/{frame_id}", get(ingest::get_frame))
        .route("/v1/mist-events", get(ingest::list_mist_events))
        .route("/v1/splits", get(ingest::list_splits))
        // context, labels, actions, outcomes
        .route("/v1/grow-contexts", post(context::create_context).get(context::list_contexts))
        .route("/v1/labels/drafts", post(context::create_draft))
        .route("/v1/actions", post(context::create_action).get(context::list_actions))
        .route("/v1/outcomes", post(context::create_outcome))
        // §4a
        .route("/v1/limits", get(limits::list).put(limits::put))
        .route("/v1/suggestions", post(suggestions::create).get(suggestions::list))
        .route("/v1/suggestions/{id}", get(suggestions::get_one))
        .route("/v1/suggestions/{id}/events", get(suggestions::events))
        .route("/v1/suggestions/{id}/approve", post(suggestions::approve))
        .route("/v1/suggestions/{id}/reject", post(suggestions::reject))
        .route("/v1/suggestions/{id}/send", post(suggestions::send))
        .route("/v1/controller/{device_id}/ack", post(suggestions::controller_ack))
        .route("/v1/devices/{device_id}/suggestions/pause", post(devices::pause))
        .route("/v1/devices/{device_id}/suggestions/resume", post(devices::resume))
        .route("/v1/devices/{device_id}/status", get(devices::status))
        .route("/v1/devices/{device_id}/sensor-trust", get(devices::sensor_trust))
        .route("/v1/water-use", get(devices::water_use))
        .route("/v1/alerts", get(alerts::list).post(alerts::create))
        .route("/v1/alerts/{id}/ack", post(alerts::ack))
        .route("/v1/activity", get(activity::list))
        // §4b
        .route("/v1/model-versions", post(models::register).get(models::list))
        .route("/v1/model-versions/sync", post(models::sync))
        .route("/v1/model-versions/{name}/events", get(models::events))
        .route("/v1/model-versions/{name}/rollback", post(models::rollback))
        .route("/v1/shadow/suggestions", post(shadow::create).get(shadow::list))
        .route("/v1/shadow/report", get(shadow::report))
        .route("/v1/calibrations", post(calibrations::create).get(calibrations::list))
        .fallback(fallback)
        .layer(middleware::from_fn_with_state(state.clone(), crate::activity::middleware))
        .with_state(state)
}

async fn health() -> Response {
    reply(StatusCode::OK, json!({"ok": true, "service": "grow-service", "actuation": "none"}))
}

async fn fallback() -> ApiError {
    ApiError::not_found("route")
}
