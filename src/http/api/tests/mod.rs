mod android;
mod app_update;
mod context;
mod files;
mod folders;
mod links;
mod photos;
mod profile;
mod stats;
mod upload;

use crate::db::SessionStore;
use crate::http::{AppState, AppStateRef, router};
use crate::model::photo::Photo;
use crate::model::user::User;
use crate::repo::tests::{USERS, create_test_user};
use crate::utils::env_reader::AppRelease;
use crate::utils::password_hash::generate_hash_from_password;
use crate::utils::storage_resolver::StorageResolver;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::AsHeaderName;
use axum::http::{HeaderMap, HeaderName, Method, Request, StatusCode, header};
use serde_json::Value;
use sqlx::SqlitePool;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tempfile::TempDir;
use tower::ServiceExt;

pub(crate) const PASSWORD: &str = "password";

static PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| generate_hash_from_password(PASSWORD));

pub(crate) struct TestServer {
    router: Router,
    pub(crate) state: AppStateRef,
    storage: TempDir,
}

impl TestServer {
    pub(crate) async fn new(pool: SqlitePool) -> Self {
        Self::build(pool, None).await
    }

    pub(crate) async fn with_app_release(
        pool: SqlitePool,
        version: u32,
        apk: Option<&[u8]>,
    ) -> Self {
        Self::build(pool, Some((version, apk))).await
    }

    async fn build(pool: SqlitePool, app_release: Option<(u32, Option<&[u8]>)>) -> Self {
        let storage_dir = TempDir::new().unwrap();
        let app_release = app_release.map(|(version, apk)| {
            let apk_path = storage_dir.path().join("app-release.apk");
            if let Some(apk) = apk {
                std::fs::write(&apk_path, apk).unwrap();
            }
            AppRelease { version, apk_path }
        });
        let storage = StorageResolver::new(
            storage_dir.path().join("storage"),
            storage_dir.path().join("previews"),
        );

        let session_store = SessionStore::new(pool.clone(), pool.clone());
        session_store.migrate().await.unwrap();

        let state: AppStateRef = Box::leak(Box::new(
            AppState::new(pool.clone(), pool, storage).with_app_release(app_release),
        ));
        for (id, name) in USERS {
            let user = User {
                password_hash: PASSWORD_HASH.clone(),
                ..create_test_user(id, name)
            };
            state.users_repo.insert_user(&user).await.unwrap();
        }

        Self {
            router: router(state, session_store, Vec::new()),
            state,
            storage: storage_dir,
        }
    }

    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.state.write_pool
    }

    /// The temporary directory holding `storage/` and `previews/`
    pub(crate) fn dir(&self) -> &Path {
        self.storage.path()
    }

    async fn send(&self, request: Request<Body>) -> TestResponse {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        TestResponse {
            status,
            headers,
            body,
        }
    }

    pub(crate) async fn login(&self, user_id: &str) -> Client<'_> {
        let response = self
            .send(
                Request::post("/api/login")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("user_id={user_id}&password={PASSWORD}")))
                    .unwrap(),
            )
            .await
            .assert_status(StatusCode::OK);
        let cookie = response.header(header::SET_COOKIE).split(';').next();
        Client {
            server: self,
            cookie: cookie.unwrap().to_string(),
        }
    }

    pub(crate) fn anonymous(&self) -> Client<'_> {
        Client {
            server: self,
            cookie: String::new(),
        }
    }

    pub(crate) fn write_file(
        &self,
        photo: &Photo,
        folder_name: Option<&str>,
        content: &[u8],
    ) -> PathBuf {
        let path = self
            .state
            .storage
            .resolve_photo(photo.partial_path(folder_name));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }
}

pub(crate) struct Client<'a> {
    server: &'a TestServer,
    cookie: String,
}

impl Client<'_> {
    pub(crate) fn cookie(&self) -> &str {
        &self.cookie
    }

    /// Sends a request with the session cookie, unless it already has a `Cookie` header
    pub(crate) async fn send(&self, mut request: Request<Body>) -> TestResponse {
        if !self.cookie.is_empty() && !request.headers().contains_key(header::COOKIE) {
            request
                .headers_mut()
                .insert(header::COOKIE, self.cookie.parse().unwrap());
        }
        self.server.send(request).await
    }

    /// An htmx form submission
    pub(crate) async fn form(&self, method: Method, uri: &str, body: &str) -> TestResponse {
        self.send(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("hx-request", "true")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    pub(crate) async fn request(
        &self,
        method: Method,
        uri: &str,
        headers: &[(HeaderName, &str)],
        json_body: Option<Value>,
    ) -> TestResponse {
        let mut builder = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(name, *value);
        }
        let body = match json_body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        self.send(builder.body(body).unwrap()).await
    }

    pub(crate) async fn get(&self, uri: &str) -> TestResponse {
        self.request(Method::GET, uri, &[], None).await
    }

    pub(crate) async fn get_with(&self, uri: &str, headers: &[(HeaderName, &str)]) -> TestResponse {
        self.request(Method::GET, uri, headers, None).await
    }

    pub(crate) async fn post(&self, uri: &str, body: Value) -> TestResponse {
        self.request(Method::POST, uri, &[], Some(body)).await
    }

    pub(crate) async fn put(&self, uri: &str, body: Value) -> TestResponse {
        self.request(Method::PUT, uri, &[], Some(body)).await
    }

    pub(crate) async fn delete(&self, uri: &str) -> TestResponse {
        self.request(Method::DELETE, uri, &[], None).await
    }

    pub(crate) async fn patch(&self, uri: &str, body: Value) -> TestResponse {
        self.request(Method::PATCH, uri, &[], Some(body)).await
    }

    async fn upload(&self, query: &str, file_name: &str, content: &[u8]) -> TestResponse {
        self.upload_to(&format!("/api/upload?{query}"), file_name, content)
            .await
    }

    async fn upload_to(&self, uri: &str, file_name: &str, content: &[u8]) -> TestResponse {
        const BOUNDARY: &str = "test-boundary-1234";
        let mut body = format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());

        self.send(
            Request::post(uri)
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }
}

pub(crate) struct TestResponse {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    pub(crate) fn assert_status(self, status: StatusCode) -> Self {
        assert_eq!(self.status, status, "{}", self.text());
        self
    }

    pub(crate) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!("{e}: {}", self.text());
        })
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub(crate) fn header(&self, name: impl AsHeaderName + Display) -> &str {
        let missing = format!("missing {name}");
        self.headers
            .get(name)
            .unwrap_or_else(|| panic!("{missing}"))
            .to_str()
            .unwrap()
    }
}

pub(crate) fn has_testid(html: &str, testid: &str) -> bool {
    html.contains(&format!(r#"data-testid="{testid}""#))
}

fn ids(value: &Value) -> Vec<i64> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_i64().or_else(|| v.as_i64()).unwrap())
        .collect()
}
