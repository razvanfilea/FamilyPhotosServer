use crate::http::AppStateRef;
use crate::http::auth::AuthenticatedUser;
use crate::http::error::{HttpError, HttpResult};
use crate::model::photo::Photo;
use crate::model::user::SimpleUser;
use crate::repo::PhotosRepo;
use crate::utils::exif::{PhotoDetails, photo_details};
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tokio::task;

pub fn router() -> Router<AppStateRef> {
    Router::new().route("/photos/{photo_id}/info", get(photo_info))
}

#[derive(Debug, Serialize)]
pub struct FolderRef {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct PhotoInfo {
    pub photo: Photo,
    pub folder: Option<FolderRef>,
    pub owner: Option<SimpleUser>,
    pub is_favorite: bool,
    pub can_delete: bool,
    pub can_move: bool,
    pub details: PhotoDetails,
}

pub async fn load_photo_info(
    state: AppStateRef,
    user_id: &str,
    photo_id: i64,
) -> HttpResult<PhotoInfo> {
    let info = state
        .read_pool
        .get_photo_info(photo_id, user_id)
        .await?
        .ok_or(HttpError::NotFound)?;
    build_photo_info(
        state,
        info.photo,
        info.folder_name,
        info.owner_name,
        info.is_favorite,
        info.can_delete,
    )
    .await
}

/// `owner_name` is the display name of the photo's owner
pub async fn build_photo_info(
    state: AppStateRef,
    photo: Photo,
    folder_name: Option<String>,
    owner_name: Option<String>,
    is_favorite: bool,
    can_delete: bool,
) -> HttpResult<PhotoInfo> {
    let path = state
        .storage
        .resolve_photo(photo.partial_path(folder_name.as_deref()));
    let name = photo.name.clone();
    let details = task::spawn_blocking(move || photo_details(&path, &name))
        .await
        .map_err(|e| HttpError::AnyError(Box::new(e)))?;

    let owner = photo
        .user_id
        .clone()
        .zip(owner_name)
        .map(|(user_id, display_name)| SimpleUser {
            user_id,
            display_name,
        });
    let folder = photo
        .folder_id
        .zip(folder_name)
        .map(|(id, name)| FolderRef { id, name });

    Ok(PhotoInfo {
        photo,
        folder,
        owner,
        is_favorite,
        can_delete,
        can_move: can_delete,
        details,
    })
}

async fn photo_info(
    State(state): State<AppStateRef>,
    Path(photo_id): Path<i64>,
    AuthenticatedUser(user): AuthenticatedUser,
) -> HttpResult<Json<PhotoInfo>> {
    Ok(Json(load_photo_info(state, &user.id, photo_id).await?))
}
