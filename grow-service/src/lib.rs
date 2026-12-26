//! grow-service: Vertical Farm grow-data backend (DATA_SPEC v0.7 §2–§4b).
//!
//! HARD RULE: this service reads, checks and logs. It never sends anything to a controller. An approved
//! suggestion stays `approved`; the `sent` step is behind `GROW_CONTROLLER_SEND` (default off) and has no
//! implementation beyond answering "sending disabled".

pub mod activity;
pub mod auth;
pub mod checks;
pub mod config;
pub mod db;
pub mod error;
pub mod evals;
pub mod routes;
pub mod settings;
pub mod shadow;
pub mod splits;
pub mod tasks;
pub mod trust;
pub mod util;

use std::sync::Arc;

use axum::Router;
use sqlx::PgPool;

pub use config::Config;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: Arc<Config>,
    pub rate: Arc<activity::RateLimiter>,
    pub splits: Arc<splits::SplitStore>,
}

impl AppState {
    pub fn new(pool: PgPool, cfg: Config) -> Self {
        let splits = Arc::new(splits::SplitStore::new(cfg.split_file.clone()));
        Self { pool, cfg: Arc::new(cfg), rate: Arc::new(activity::RateLimiter::default()), splits }
    }
}

pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}

pub fn app(state: AppState) -> Router {
    routes::router(state)
}
