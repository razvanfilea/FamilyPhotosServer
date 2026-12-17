//! Link shares, for anyone with the link, without a session: read-only, except uploads through a
//! link that can upload.

use axum::extract::{Multipart, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::serde::timestamp;

use crate::http::AppStateRef;
use crate::http::api::download::{DownloadQuery, serve_original, serve_preview, serve_screen};
use crate::http::api::upload::{UploadedFile, Uploader, store_upload};
use crate::http::context::PhotoListContext;
use crate::http::error::{HttpError, HttpResult};
use crate::model::folder_permission::{LinkShare, LinkToken};
use crate::model::photo::PhotoWithFolder;
use crate::repo::{ContextRepo, FolderPermissionsRepo, PhotosRepo};

pub fn router() -> Router<AppStateRef> {
    Router::new()
        .route("/{token}", get(link_folder))
        .route("/{token}/preview/{photo_id}", get(preview_photo))
        .route("/{token}/screen/{photo_id}", get(screen_photo))
        .route("/{token}/download/{photo_id}", get(download_photo))
        .route("/{token}/upload", post(upload_photo))
        .layer(middleware::from_fn(link_headers))
}

/// For every link response: the token is in the URL, so it must not leak through the `Referer`
/// header, and link pages must stay out of search engines.
pub async fn link_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    response
}

/// An unknown, removed or expired link: all look the same
pub fn parse_token(token: &str) -> HttpResult<LinkToken> {
    token.parse().map_err(|_| HttpError::NotFound)
}

/// The name shown as "Shared by …", none for a Family folder
pub async fn owner_name(state: AppStateRef, link: &LinkShare) -> Option<String> {
    Some(user_name(state, link.owner_id.as_deref()?).await)
}

/// The display name, or the id of a user that no longer exists
pub async fn user_name(state: AppStateRef, user_id: &str) -> String {
    let user = state.users_repo.get_user(user_id).await;
    user.map_or_else(|| user_id.to_string(), |user| user.name)
}

#[derive(Debug, Serialize)]
struct LinkPhoto {
    id: i64,
    name: String,
    #[serde(with = "timestamp")]
    created_at: OffsetDateTime,
    file_size: i64,
    #[serde(with = "crate::utils::serde_helpers::base64_option")]
    thumb_hash: Option<Vec<u8>>,
}

#[derive(Debug, Serialize)]
struct LinkFolderResponse {
    folder_name: String,
    owner_name: Option<String>,
    #[serde(with = "timestamp::option")]
    expires_at: Option<OffsetDateTime>,
    total: i64,
    photos: Vec<LinkPhoto>,
}

const LINK_PAGE_SIZE: i64 = 200;

#[derive(Debug, Deserialize)]
struct LinkFolderQuery {
    #[serde(default)]
    offset: i64,
}

async fn link_folder(
    State(state): State<AppStateRef>,
    Path(token): Path<String>,
    Query(query): Query<LinkFolderQuery>,
) -> HttpResult<Response> {
    let token = parse_token(&token)?;
    let ctx = PhotoListContext::Link(token);
    if query.offset < 0 {
        return Err(HttpError::BadRequest("Invalid offset".to_string()));
    }

    let mut tx = state.read_pool.begin().await?;
    let link = tx.get_link(token).await?.ok_or(HttpError::NotFound)?;
    let total = tx.context_count("", &ctx).await?;
    // Anyone with the link can ask, so a big folder comes a page at a time
    let photos = tx
        .context_slice("", &ctx, query.offset, LINK_PAGE_SIZE)
        .await?
        .into_iter()
        .map(|context_photo| {
            let photo = context_photo.photo;
            LinkPhoto {
                id: photo.id,
                name: photo.name,
                created_at: photo.created_at,
                file_size: photo.file_size,
                thumb_hash: photo.thumb_hash,
            }
        })
        .collect();
    drop(tx);

    let response = LinkFolderResponse {
        owner_name: owner_name(state, &link).await,
        folder_name: link.folder_name,
        expires_at: link.expires_at,
        total,
        photos,
    };
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(response),
    )
        .into_response())
}

pub async fn get_link_photo(
    state: AppStateRef,
    token: &str,
    photo_id: i64,
) -> HttpResult<PhotoWithFolder> {
    let token = parse_token(token)?;
    state
        .read_pool
        .get_link_photo(token, photo_id)
        .await?
        .ok_or(HttpError::NotFound)
}

async fn preview_photo(
    State(state): State<AppStateRef>,
    Path((token, photo_id)): Path<(String, i64)>,
    method: Method,
    headers: HeaderMap,
) -> HttpResult<Response> {
    let pf = get_link_photo(state, &token, photo_id).await?;
    serve_preview(state, &pf, &method, &headers).await
}

async fn screen_photo(
    State(state): State<AppStateRef>,
    Path((token, photo_id)): Path<(String, i64)>,
    method: Method,
    headers: HeaderMap,
) -> HttpResult<Response> {
    let pf = get_link_photo(state, &token, photo_id).await?;
    serve_screen(state, &pf, &method, &headers).await
}

async fn download_photo(
    State(state): State<AppStateRef>,
    Path((token, photo_id)): Path<(String, i64)>,
    Query(query): Query<DownloadQuery>,
    method: Method,
    headers: HeaderMap,
) -> HttpResult<Response> {
    let pf = get_link_photo(state, &token, photo_id).await?;
    serve_original(state, &pf, &query, &method, &headers).await
}

#[derive(Debug, Deserialize)]
struct LinkUploadQuery {
    #[serde(default, with = "timestamp::option")]
    fallback_time: Option<OffsetDateTime>,
    hash: Option<String>,
}

/// Only the id: the guest doesn't get the owner's user id that a [`crate::model::photo::Photo`] has
#[derive(Debug, Serialize)]
struct LinkUploadResponse {
    id: i64,
}

async fn upload_photo(
    State(state): State<AppStateRef>,
    Path(token): Path<String>,
    Query(query): Query<LinkUploadQuery>,
    payload: Multipart,
) -> HttpResult<Json<LinkUploadResponse>> {
    let token = parse_token(&token)?;
    let file = UploadedFile {
        time_created: None,
        fallback_time: query.fallback_time,
        hash: query.hash,
    };
    let photo = store_upload(state, Uploader::Link(token), file, payload).await?;
    Ok(Json(LinkUploadResponse { id: photo.id }))
}
