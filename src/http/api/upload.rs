use axum::{
    Json, Router,
    extract::{Multipart, Query, State},
    response::IntoResponse,
    routing::post,
};
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqliteExecutor};
use std::collections::HashMap;
use std::path::Path;
use time::OffsetDateTime;
use time::serde::timestamp;
use tokio::{fs, task};
use tracing::{error, info};

use crate::http::{AppStateRef, auth::AuthenticatedUser};
use crate::model::folder_permission::LinkToken;
use crate::model::photo::Photo;
use crate::repo::{FolderPermissionsRepo, FoldersRepo, PhotosHashRepo, PhotosTransactionRepo};
use crate::tasks::get_timestamp_for_path;
use crate::utils::file_names::{is_safe_path_component, sanitize_file_name};
use crate::utils::media::is_uploadable;
use crate::{
    http::error::{HttpError, HttpResult},
    model::folder::AccessibleFolder,
};
use crate::{
    http::utils::write_field_to_file, model::photo_hash::PhotoHash, utils::crop_blake_3_hash,
};

const MAX_CHECKED_HASHES: usize = 1000;

pub fn router() -> Router<AppStateRef> {
    Router::new()
        .route("/", post(upload_photo))
        .route("/check-hashes", post(check_hashes))
}

#[derive(Debug, serde::Deserialize)]
struct UploadDataQuery {
    #[serde(default, with = "timestamp::option")]
    time_created: Option<OffsetDateTime>,
    #[serde(default, with = "timestamp::option")]
    fallback_time: Option<OffsetDateTime>,
    folder_id: Option<i64>,
    #[serde(default)]
    make_public: bool,
    hash: Option<String>,
}

struct UploadTarget {
    photo_user_id: Option<String>,
    folder: Option<AccessibleFolder>,
    /// Set when uploading into a folder shared by another user: duplicates are only
    /// looked up inside this folder, so the uploader can't probe the owner's other photos.
    dedup_folder_id: Option<i64>,
}

impl UploadTarget {
    async fn find_duplicate(
        &self,
        conn: &mut SqliteConnection,
        hash: &[u8],
    ) -> sqlx::Result<Option<Photo>> {
        match self.dedup_folder_id {
            Some(folder_id) => conn.get_photo_with_hash_in_folder(hash, folder_id).await,
            None => {
                conn.get_photo_with_hash(hash, self.photo_user_id.as_deref())
                    .await
            }
        }
    }
}

async fn resolve_upload_target<'c, E: SqliteExecutor<'c>>(
    executor: E,
    user_id: &str,
    folder_id: Option<i64>,
    make_public: bool,
) -> HttpResult<UploadTarget> {
    let Some(target_folder_id) = folder_id else {
        return Ok(UploadTarget {
            photo_user_id: (!make_public).then_some(user_id.to_owned()),
            folder: None,
            dedup_folder_id: None,
        });
    };

    let folder = executor
        .get_accessible_folder(user_id, target_folder_id)
        .await?
        .ok_or(HttpError::Unauthorized)?;

    if !folder.can_upload {
        return Err(HttpError::Unauthorized);
    }

    let is_shared = folder
        .owner_id
        .as_deref()
        .is_some_and(|owner_id| owner_id != user_id);

    Ok(UploadTarget {
        photo_user_id: folder.owner_id.clone(),
        dedup_folder_id: is_shared.then_some(folder.id),
        folder: Some(folder),
    })
}

async fn upload_photo(
    State(state): State<AppStateRef>,
    Query(query): Query<UploadDataQuery>,
    AuthenticatedUser(user): AuthenticatedUser,
    payload: Multipart,
) -> HttpResult<impl IntoResponse> {
    let uploader = Uploader::User {
        user_id: &user.id,
        folder_id: query.folder_id,
        make_public: query.make_public,
    };
    let file = UploadedFile {
        time_created: query.time_created,
        fallback_time: query.fallback_time,
        hash: query.hash,
    };
    Ok(Json(store_upload(state, uploader, file, payload).await?))
}

/// Who uploads: a logged-in user, or a guest with a link that can upload
pub(crate) enum Uploader<'a> {
    User {
        user_id: &'a str,
        folder_id: Option<i64>,
        make_public: bool,
    },
    Link(LinkToken),
}

impl Uploader<'_> {
    async fn resolve(&self, conn: &mut SqliteConnection) -> HttpResult<UploadTarget> {
        match *self {
            Uploader::User {
                user_id,
                folder_id,
                make_public,
            } => resolve_upload_target(conn, user_id, folder_id, make_public).await,
            Uploader::Link(token) => {
                let link = conn
                    .get_link(token)
                    .await?
                    .filter(|link| link.can_upload)
                    .ok_or(HttpError::NotFound)?;
                // Like an upload into a folder shared with the guest: the photos are the owner's,
                // and duplicates are only looked up in this folder
                Ok(UploadTarget {
                    photo_user_id: link.owner_id.clone(),
                    dedup_folder_id: Some(link.folder_id),
                    folder: Some(AccessibleFolder {
                        id: link.folder_id,
                        owner_id: link.owner_id,
                        name: link.folder_name,
                        can_upload: true,
                        can_delete: false,
                    }),
                })
            }
        }
    }
}

pub(crate) struct UploadedFile {
    pub time_created: Option<OffsetDateTime>,
    pub fallback_time: Option<OffsetDateTime>,
    pub hash: Option<String>,
}

pub(crate) async fn store_upload(
    state: AppStateRef,
    uploader: Uploader<'_>,
    file: UploadedFile,
    mut payload: Multipart,
) -> HttpResult<Photo> {
    let field = payload
        .next_field()
        .await
        .map_err(|e| HttpError::AnyError(Box::new(e)))?
        .ok_or_else(|| HttpError::BadRequest("Multipart is empty".to_string()))?;

    let file_name = field
        .file_name()
        .or(field.name())
        .ok_or_else(|| HttpError::BadRequest("Multipart has no name".to_string()))?;

    if !is_safe_path_component(file_name) {
        return Err(HttpError::BadRequest("Invalid file name".to_string()));
    }
    let file_name = sanitize_file_name(file_name);
    if !is_uploadable(&file_name) {
        return Err(HttpError::BadRequest(
            "Only photos and videos can be uploaded".to_string(),
        ));
    }

    {
        // Cheap checks on a read connection: the write connection is only taken once the body
        // has been received
        let mut conn = state.read_pool.acquire().await?;
        let target = uploader.resolve(&mut conn).await?;

        if let Some(hash) = file.hash.as_deref().and_then(parse_hash)
            && let Some(photo) = check_existing_photo_with_hash(&mut conn, &target, &hash).await?
        {
            return Ok(photo);
        }
    }

    let written_file = write_field_to_file(field, &state.storage.storage_folder).await?;

    // The upload may have taken long, so the folder could have been deleted or renamed, its
    // share revoked, or the same file uploaded by someone else: check everything again.
    let mut tx = state.write_pool.begin().await?;

    let target = uploader.resolve(&mut tx).await?;

    if let Some(photo) =
        check_existing_photo_with_hash(&mut tx, &target, &written_file.hash).await?
    {
        return Ok(photo);
    }

    let folder_name = target.folder.as_ref().map(|f| f.name.as_str());

    let mut photo = Photo {
        id: 0,
        user_id: target.photo_user_id,
        name: file_name,
        created_at: file.time_created.unwrap_or_else(OffsetDateTime::now_utc),
        file_size: written_file.size as i64,
        folder_id: target.folder.as_ref().map(|f| f.id),
        thumb_hash: None,
        trashed_on: None,
    };

    let mut photo_path = state.storage.resolve_photo(photo.partial_path(folder_name));
    if let Some(parent) = photo_path.parent() {
        fs::create_dir_all(parent).await?;
    }

    if fs::try_exists(&photo_path).await? {
        photo.name = format!(
            "{}.{}",
            uuid::Uuid::new_v4(),
            photo_path
                .extension()
                .map(|str| str.to_string_lossy().to_string())
                .unwrap_or_default()
        );
        photo_path = state.storage.resolve_photo(photo.partial_path(folder_name));
    }

    info!("Uploading file to {}", photo_path.display());

    let hash = written_file.hash.clone();
    written_file.persist_to(&photo_path).await?;

    let result = async {
        if file.time_created.is_none() {
            photo.created_at = file_timestamp(&photo_path, file.fallback_time).await;
        }

        let photo = tx.insert_photo(&photo).await?;
        tx.insert_hash(PhotoHash { id: photo.id, hash }).await?;
        tx.commit().await?;
        HttpResult::Ok(photo)
    }
    .await;

    if result.is_err()
        && let Err(e) = fs::remove_file(&photo_path).await
    {
        error!("Failed to remove uploaded file: {e}");
    }
    result
}

async fn file_timestamp(path: &Path, fallback: Option<OffsetDateTime>) -> OffsetDateTime {
    let path = path.to_path_buf();
    task::spawn_blocking(move || get_timestamp_for_path(path))
        .await
        .ok()
        .flatten()
        .or(fallback)
        .unwrap_or_else(OffsetDateTime::now_utc)
}

fn parse_hash(hex: &str) -> Option<Vec<u8>> {
    if let Ok(hash) = blake3::Hash::from_hex(hex) {
        return Some(crop_blake_3_hash(hash.as_bytes()));
    }

    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

async fn check_existing_photo_with_hash(
    conn: &mut SqliteConnection,
    target: &UploadTarget,
    hash: &[u8],
) -> Result<Option<Photo>, HttpError> {
    let existing = target.find_duplicate(conn, hash).await?;

    if let Some(photo) = existing {
        let folder_name = conn.get_folder_name(photo.folder_id).await?;
        info!(
            "Photo with same hash already exists with path: {}",
            photo.partial_path(folder_name.as_deref())
        );
        return Ok(Some(photo));
    }

    Ok(None)
}

#[derive(Deserialize)]
struct CheckHashesRequest {
    hashes: Vec<String>,
    folder_id: Option<i64>,
    /// Leaving out both this and `folder_id` looks among
    /// the user's photos and the public ones in one go
    make_public: Option<bool>,
}

#[derive(Debug, Serialize)]
struct CheckHashesResponse {
    photo_ids: HashMap<String, i64>,
}

async fn check_hashes(
    State(state): State<AppStateRef>,
    AuthenticatedUser(user): AuthenticatedUser,
    Json(request): Json<CheckHashesRequest>,
) -> HttpResult<Json<CheckHashesResponse>> {
    if request.hashes.len() > MAX_CHECKED_HASHES {
        return Err(HttpError::BadRequest(format!(
            "At most {MAX_CHECKED_HASHES} hashes can be checked at once"
        )));
    }

    let mut tx = state.read_pool.begin().await?;

    let target = match (request.folder_id, request.make_public) {
        (None, None) => None,
        (folder_id, make_public) => Some(
            resolve_upload_target(
                tx.as_mut(),
                &user.id,
                folder_id,
                make_public.unwrap_or_default(),
            )
            .await
            .map_err(|e| match e {
                HttpError::Unauthorized => HttpError::NotFound,
                e => e,
            })?,
        ),
    };

    let mut photo_ids = HashMap::new();
    for hex in request.hashes {
        let hash = parse_hash(&hex)
            .ok_or_else(|| HttpError::BadRequest(format!("Invalid hash: {hex}")))?;
        let photo = match &target {
            Some(target) => target.find_duplicate(&mut tx, &hash).await?,
            None => {
                tx.as_mut()
                    .get_photo_with_hash_for_user(&hash, &user.id)
                    .await?
            }
        };
        if let Some(photo) = photo {
            photo_ids.insert(hex, photo.id);
        }
    }

    Ok(Json(CheckHashesResponse { photo_ids }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hash() {
        let full = blake3::hash(b"photo");
        let cropped = crop_blake_3_hash(full.as_bytes());

        assert_eq!(parse_hash(&full.to_hex()), Some(cropped.clone()));
        assert_eq!(parse_hash(&full.to_hex()[..32]), Some(cropped));
        assert_eq!(
            parse_hash(&full.to_hex().to_uppercase()[..32]).map(|h| h.len()),
            Some(16)
        );
        assert_eq!(parse_hash(""), None);
        assert_eq!(parse_hash("xyz"), None);
        assert_eq!(parse_hash(&"g".repeat(32)), None);
        assert_eq!(parse_hash(&"ă".repeat(16)), None);
    }
}

#[cfg(test)]
mod concurrency_tests {
    use crate::db;
    use crate::http::{AppState, router};
    use crate::utils::password_hash::generate_hash_from_password;
    use crate::utils::storage_resolver::StorageResolver;
    use axum_login::tower_sessions::SessionStore as _;
    use sqlx::SqlitePool;
    use sqlx::migrate::MigrateDatabase;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    struct TestServer {
        addr: SocketAddr,
        cookie: String,
        write_pool: SqlitePool,
        read_pool: SqlitePool,
        _dir: tempfile::TempDir,
    }

    async fn read_response(stream: &mut TcpStream) -> String {
        let mut buf = vec![0; 8192];
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
            .await
            .expect("response timed out")
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    async fn send(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        read_response(&mut stream).await
    }

    fn set_cookie(response: &str) -> Option<&str> {
        response
            .lines()
            .find_map(|l| l.strip_prefix("set-cookie: "))
            .and_then(|c| c.split(';').next())
    }

    /// Starts the real router on a free port, with user `u` (password `pw`) logged in.
    async fn start_server() -> TestServer {
        let dir = tempfile::tempdir().unwrap();
        let db_url = format!("sqlite:{}", dir.path().join("test.db").display());
        sqlx::Sqlite::create_database(&db_url).await.unwrap();
        let (read_pool, write_pool) = db::init_pools(&db_url).await;
        db::run_migrations(&write_pool).await;
        sqlx::query("insert into users (id, name, password_hash) values ('u', 'U', $1)")
            .bind(generate_hash_from_password("pw"))
            .execute(&write_pool)
            .await
            .unwrap();
        let session_store = db::SessionStore::new(read_pool.clone(), write_pool.clone());
        session_store.migrate().await.unwrap();

        let storage = StorageResolver::new(dir.path().join("storage"), dir.path().join("prev"));
        let state = Box::leak(Box::new(AppState::new(
            read_pool.clone(),
            write_pool.clone(),
            storage,
        )));
        let app = router(state, session_store, vec![]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let login = send(
            addr,
            "POST /api/login HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 21\r\n\r\n\
             user_id=u&password=pw",
        )
        .await;
        let cookie = set_cookie(&login).expect(&login).to_owned();

        TestServer {
            addr,
            cookie,
            write_pool,
            read_pool,
            _dir: dir,
        }
    }

    async fn get_profile(server: &TestServer) -> String {
        let response = send(
            server.addr,
            &format!(
                "GET /api/profile HTTP/1.1\r\nHost: x\r\nConnection: close\r\nCookie: {}\r\n\r\n",
                server.cookie
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        response
    }

    async fn session_expiries(server: &TestServer) -> Vec<time::OffsetDateTime> {
        sqlx::query_scalar("select expiry_date from tower_sessions")
            .fetch_all(&server.read_pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn test_session_is_not_saved_again_on_the_same_day() {
        let server = start_server().await;
        let before = session_expiries(&server).await;

        let response = get_profile(&server).await;
        assert_eq!(set_cookie(&response), None);
        assert_eq!(session_expiries(&server).await, before);
    }

    #[tokio::test]
    async fn test_session_is_extended_when_last_seen_is_older() {
        let server = start_server().await;
        let store = db::SessionStore::new(server.read_pool.clone(), server.write_pool.clone());
        let id = server.cookie.split_once('=').unwrap().1.parse().unwrap();
        let mut record = store.load(&id).await.unwrap().unwrap();
        record
            .data
            .insert("last_seen".to_owned(), serde_json::json!(0));
        record.expiry_date = time::OffsetDateTime::now_utc() + time::Duration::days(1);
        store.save(&record).await.unwrap();
        let before = session_expiries(&server).await;

        let response = get_profile(&server).await;
        assert!(set_cookie(&response).is_some(), "{response}");
        let after = session_expiries(&server).await;
        assert_eq!(after.len(), 1);
        assert!(
            after[0] > before[0] + time::Duration::days(50),
            "{before:?} {after:?}"
        );
    }

    #[tokio::test]
    async fn test_anonymous_request_creates_no_session() {
        let server = start_server().await;
        sqlx::query("delete from tower_sessions")
            .execute(&server.write_pool)
            .await
            .unwrap();

        let response = send(
            server.addr,
            "GET /api/profile HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(set_cookie(&response), None);
        assert!(session_expiries(&server).await.is_empty());
    }

    #[tokio::test]
    async fn test_authenticated_get_does_not_need_the_write_connection() {
        let server = start_server().await;
        let _held = server.write_pool.acquire().await.unwrap();
        get_profile(&server).await;
    }

    #[tokio::test]
    async fn test_write_connection_is_free_while_upload_streams() {
        let server = start_server().await;
        let multipart = format!(
            "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.jpg\"\r\n\r\n{}\r\n--B--\r\n",
            "x".repeat(1000)
        );
        let (first, second) = multipart.split_at(multipart.len() / 2);
        let mut upload = TcpStream::connect(server.addr).await.unwrap();
        let headers = format!(
            "POST /api/upload?time_created=1700000000 HTTP/1.1\r\nHost: x\r\nCookie: {}\r\n\
             Content-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
            server.cookie,
            multipart.len()
        );
        upload.write_all(headers.as_bytes()).await.unwrap();
        upload.write_all(first.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query("update users set name = 'V' where id = 'u'").execute(&server.write_pool),
        )
        .await
        .expect("write connection was held during the upload")
        .unwrap();

        upload.write_all(second.as_bytes()).await.unwrap();
        let response = read_response(&mut upload).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let count: i64 = sqlx::query_scalar("select count(*) from photos where name = 'a.jpg'")
            .fetch_one(&server.read_pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }
}
