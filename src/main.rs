use crate::http::AppState;
use crate::tasks::{set_time_zone, start_periodic_tasks};
use crate::utils::env_reader::EnvVariables;
use crate::utils::storage_resolver::StorageResolver;
use mimalloc::MiMalloc;
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

mod cli;
mod db;
mod http;
mod model;
mod previews;
mod repo;
mod tasks;
mod utils;

#[tokio::main]
async fn main() {
    // Logging comes first so that the warnings about the environment variables are shown
    dotenvy::dotenv().ok();
    tracing_subscriber::registry()
        .with(EnvFilter::new(std::env::var("RUST_LOG").unwrap_or_else(
            |_| "info,axum_login=off,tower_sessions=off,sqlx=warn,tower_http=info".into(),
        )))
        .with(tracing_subscriber::fmt::layer().compact())
        .init();

    let vars = match EnvVariables::get_all() {
        Ok(vars) => vars,
        Err(e) => {
            error!("Failed to parse environment variables: {e}");
            return;
        }
    };
    let storage_resolver = StorageResolver::new(vars.storage_path, vars.previews_path);

    info!(
        "Capture times saved without a time zone are read in {}",
        vars.time_zone.iana_name().unwrap_or("the TZ rule")
    );
    set_time_zone(vars.time_zone);

    let (read_pool, write_pool) = db::init_pools(&vars.database_url).await;

    db::run_migrations(&write_pool).await;

    let session_store = db::SessionStore::new(read_pool.clone(), write_pool.clone());
    session_store
        .migrate()
        .await
        .expect("Failed to run schema migration for authentication");

    let app_state =
        AppState::new(read_pool, write_pool, storage_resolver).with_app_release(vars.app_release);
    let app_state = Box::leak(Box::new(app_state));

    session_store
        .delete_expired()
        .await
        .expect("Failed to delete expired sessions");

    if cli::run_cli(app_state).await {
        return;
    }

    start_periodic_tasks(
        app_state,
        vars.scan_new_files,
        vars.background_threads_count,
    );

    let http_service =
        http::router(app_state, session_store, vars.allowed_origins).into_make_service();
    let addr = SocketAddr::from(([0, 0, 0, 0], vars.server_port));
    let listener = TcpListener::bind(addr)
        .await
        .expect("Failed to bind to port");

    info!("Server listening on port {}", vars.server_port);

    axum::serve(listener, http_service)
        .with_graceful_shutdown(http::shutdown_signal())
        .await
        .expect("Failed to start server")
}
