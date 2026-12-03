use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;
use std::path::Path;
use tokio::task;
use tracing::warn;

use crate::http::error::HttpResult;
use crate::http::{AppStateRef, auth::AuthenticatedUser};
use crate::repo::{CountSize, StatsRepo, UserStorage};

pub fn router() -> Router<AppStateRef> {
    Router::new().route("/stats", get(stats))
}

#[derive(Serialize)]
struct StatsResponse {
    available: Option<u64>,
    family: CountSize,
    users: Vec<UserStorage>,
}

async fn stats(
    State(state): State<AppStateRef>,
    AuthenticatedUser(_user): AuthenticatedUser,
) -> HttpResult<Json<StatsResponse>> {
    let stats = state.read_pool.storage_statistics().await?;

    let storage_folder = state.storage.storage_folder.clone();
    let available = match task::spawn_blocking(move || available_bytes(&storage_folder)).await {
        Ok(Ok(available)) => Some(available),
        Ok(Err(e)) => {
            warn!("Failed to read the free space of the storage folder: {e}");
            None
        }
        Err(e) => {
            warn!("Failed to read the free space of the storage folder: {e}");
            None
        }
    };

    Ok(Json(StatsResponse {
        available,
        family: stats.family,
        users: stats.users,
    }))
}

fn available_bytes(path: &Path) -> rustix::io::Result<u64> {
    let stat = rustix::fs::statvfs(path)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}
