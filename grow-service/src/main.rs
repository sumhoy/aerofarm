//! grow-service binary.
//!   grow-service [serve]                                   run the API (default 127.0.0.1:8790)
//!   grow-service migrate                                   apply migrations and exit
//!   grow-service token create <principal> [--model-version V] [--label L]
//!   grow-service token list | token revoke <token_id>

use grow_service::{AppState, Config, app, auth, migrate, tasks};
use sqlx::Row;
use sqlx::postgres::PgPoolOptions;

fn default_db_url() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/sumhoy".into());
    format!("postgres:///grow?host={home}/.local/share/sampai-pg/run&port=5433")
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "grow_service=info,warn".into()))
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let url = std::env::var("DATABASE_URL").unwrap_or_else(|_| default_db_url());
    let pool = PgPoolOptions::new().max_connections(10).connect(&url).await.unwrap_or_else(|e| {
        eprintln!("cannot connect to {url}: {e}");
        std::process::exit(1);
    });
    migrate(&pool).await.unwrap_or_else(|e| {
        eprintln!("migration failed: {e}");
        std::process::exit(1);
    });
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["serve"] => serve(pool).await,
        ["migrate"] => println!("migrations applied"),
        ["token", "create", principal, rest @ ..] => {
            let mut mv = None;
            let mut label = None;
            let mut it = rest.iter();
            while let Some(f) = it.next() {
                match *f {
                    "--model-version" => mv = it.next().copied(),
                    "--label" => label = it.next().copied(),
                    other => {
                        eprintln!("unknown flag {other}");
                        std::process::exit(2);
                    }
                }
            }
            match auth::create_token(&pool, principal, mv, label).await {
                Ok((id, token)) => {
                    println!("token_id: {id}\nprincipal: {principal}\ntoken: {token}\n(shown once; only its sha256 is stored)");
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
        ["token", "list"] => {
            let rows = sqlx::query("SELECT token_id, principal, model_version, label, created_at, revoked_at FROM api_tokens ORDER BY created_at")
                .fetch_all(&pool)
                .await
                .expect("list tokens");
            for r in rows {
                let id: uuid::Uuid = r.get("token_id");
                let p: String = r.get("principal");
                let mv: Option<String> = r.get("model_version");
                let label: Option<String> = r.get("label");
                let revoked: Option<chrono::DateTime<chrono::Utc>> = r.get("revoked_at");
                println!("{id}  {p:<22} {:<28} {:<20} {}", mv.unwrap_or_default(), label.unwrap_or_default(),
                         revoked.map(|t| format!("revoked {t}")).unwrap_or_else(|| "active".into()));
            }
        }
        ["token", "revoke", id] => {
            let id: uuid::Uuid = id.parse().expect("token_id must be a UUID");
            let n = sqlx::query("UPDATE api_tokens SET revoked_at = now() WHERE token_id = $1 AND revoked_at IS NULL")
                .bind(id)
                .execute(&pool)
                .await
                .expect("revoke")
                .rows_affected();
            println!("{}", if n == 1 { "revoked" } else { "no active token with that id" });
        }
        _ => {
            eprintln!("usage: grow-service [serve|migrate|token create <principal> [--model-version V] [--label L]|token list|token revoke <id>]");
            std::process::exit(2);
        }
    }
}

async fn serve(pool: sqlx::PgPool) {
    let cfg = Config::from_env();
    let bind = cfg.bind.clone();
    if cfg.controller_send {
        tracing::warn!("GROW_CONTROLLER_SEND is on, but no controller integration exists: /send still refuses");
    }
    let st = AppState::new(pool, cfg);
    st.splits.startup_check();
    if !st.cfg.evals_path.exists() {
        tracing::warn!(path = %st.cfg.evals_path.display(), "evals file missing: no model registry changes until it exists");
    }
    tasks::spawn(st.clone());
    let listener = tokio::net::TcpListener::bind(&bind).await.unwrap_or_else(|e| {
        eprintln!("cannot bind {bind}: {e}");
        std::process::exit(1);
    });
    tracing::info!(%bind, "grow-service listening (read and log only; never actuates)");
    axum::serve(listener, app(st)).await.expect("server");
}
