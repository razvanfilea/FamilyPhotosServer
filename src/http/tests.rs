use crate::http::api::tests::{PASSWORD, TestServer};
use crate::http::asset_cache_control;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use sqlx::SqlitePool;

fn login_request(form: &str, htmx: bool) -> Request<Body> {
    let mut request = Request::post("/api/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if htmx {
        request = request.header("hx-request", "true");
    }
    request.body(Body::from(form.to_string())).unwrap()
}

#[sqlx::test]
async fn test_session_cookie_attributes(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();
    let response = anonymous
        .send(login_request(
            &format!("user_id=alice&password={PASSWORD}"),
            false,
        ))
        .await;
    let cookie = response.header("set-cookie");
    for attribute in ["SameSite=Lax", "Secure", "HttpOnly", "Max-Age="] {
        assert!(cookie.contains(attribute), "{attribute}: {cookie}");
    }
}

#[sqlx::test]
async fn test_pages_redirect_to_login(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous.get("/utilities?x=1").await;
    assert!(response.status.is_redirection());
    assert_eq!(
        response.header("location"),
        "/login?next=%2Futilities%3Fx%3D1"
    );
}

#[sqlx::test]
async fn test_fragments_answer_401_with_hx_redirect(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let request = Request::get("/ui/dialogs/shortcuts")
        .header("hx-request", "true")
        .header("hx-current-url", "http://localhost:8080/folders/3?photo=9")
        .body(Body::empty())
        .unwrap();
    let response = anonymous.send(request).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.header("hx-redirect"),
        "/login?next=%2Ffolders%2F3%3Fphoto%3D9"
    );

    let response = anonymous.get("/ui/dialogs/shortcuts").await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert_eq!(response.header("hx-redirect"), "/login");
}

#[sqlx::test]
async fn test_pages_and_fragments_render_when_logged_in(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;

    for (uri, heading) in [
        ("/", "Photos"),
        ("/folders", "Folders"),
        ("/favorites", "Favorites"),
        ("/utilities", "Utilities"),
        ("/trash", "Trash"),
        ("/duplicates", "Duplicates"),
        ("/large-files", "Large Files"),
        ("/settings", "Settings"),
        ("/upload", "Upload"),
    ] {
        let response = alice.get(uri).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        let body = response.text();
        assert!(
            body.contains(&format!(r#"fp-topbar__heading">{heading}</h1>"#)),
            "{uri}"
        );
        assert!(body.contains("Alice"), "{uri}");
    }

    let response = alice.get("/ui/dialogs/shortcuts").await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Keyboard shortcuts"));
}

#[sqlx::test]
async fn test_not_found(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous.get("/missing").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(
        response
            .header("content-security-policy")
            .contains("script-src 'self'")
    );
    let body = response.text();
    assert!(body.contains("Page not found"));
    assert!(!body.contains("fp-topbar"));

    let alice = server.login("alice").await;
    let response = alice.get("/missing").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(response.text().contains("fp-topbar"));

    let response = anonymous.get("/api/missing").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.text(), "");
}

#[sqlx::test]
async fn test_legacy_folder_redirect(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous.get("/folder/7").await;
    assert_eq!(response.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(response.header("location"), "/folders/7");

    let response = anonymous.get("/folder/abc").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(response.text().contains("Page not found"));

    let alice = server.login("alice").await;
    let response = alice.get("/folders/abc").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(response.text().contains("Page not found"));
}

#[sqlx::test]
async fn test_login_normalizes_the_user_id(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous
        .send(login_request(
            &format!("user_id=%20Alice%20&password={PASSWORD}"),
            false,
        ))
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.text(),
        r#"{"user_id":"alice","display_name":"Alice"}"#
    );
}

#[sqlx::test]
async fn test_login_htmx_redirects_to_safe_next(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous
        .send(login_request(
            &format!("user_id=alice&password={PASSWORD}&next=%2Ffolders%3Fq%3Da"),
            true,
        ))
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.header("hx-redirect"), "/folders?q=a");

    let response = anonymous
        .send(login_request(
            &format!("user_id=alice&password={PASSWORD}&next=%2F%2Fevil.com"),
            true,
        ))
        .await;
    assert_eq!(response.header("hx-redirect"), "/");

    let response = anonymous
        .send(login_request("user_id=alice&password=wrong", true))
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(!response.headers.contains_key("hx-redirect"));
    assert!(response.text().contains("Invalid username or password."));
}

#[sqlx::test]
async fn test_login_json_errors_are_unchanged(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous
        .send(login_request("user_id=alice&password=wrong", false))
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = anonymous
        .send(login_request("user_id=&password=x", false))
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[test]
fn test_asset_cache_control() {
    const IMMUTABLE: &str = "public, max-age=31536000, immutable";

    assert_eq!(
        asset_cache_control("/css/main.css", Some("v=abc"), "abc"),
        IMMUTABLE
    );
    assert_eq!(
        asset_cache_control("/icons/sprite.svg", Some("x=1&v=abc"), "abc"),
        IMMUTABLE
    );
    assert_eq!(
        asset_cache_control("/js/app.js", Some("v=abc"), "abc"),
        "no-cache"
    );
    assert_eq!(
        asset_cache_control("/css/main.css", None, "abc"),
        "no-cache"
    );
    assert_eq!(
        asset_cache_control("/css/main.css", Some("v=old"), "abc"),
        "no-cache"
    );
    assert_eq!(
        asset_cache_control("/css/main.css", Some("v=dev"), "dev"),
        "no-cache"
    );
}

#[sqlx::test]
async fn test_wasm_csp_only_on_upload_page_and_hash_worker(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();
    let alice = server.login("alice").await;

    for uri in ["/upload", "/assets/js/upload/hash-worker.js"] {
        let response = alice.get(uri).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        assert_eq!(
            response.header("content-security-policy"),
            crate::http::UPLOAD_CONTENT_SECURITY_POLICY,
            "{uri}"
        );
        assert!(
            response
                .header("content-security-policy")
                .contains("'wasm-unsafe-eval'"),
            "{uri}"
        );
    }

    for uri in [
        "/",
        "/login",
        "/folders",
        "/api/profile",
        "/assets/js/app.js",
        "/missing",
        "/assets/js/upload/missing.js",
    ] {
        let response = alice.get(uri).await;
        let csp = response.header("content-security-policy");
        assert!(csp.contains("script-src 'self';"), "{uri}: {csp}");
        assert!(!csp.contains("wasm-unsafe-eval"), "{uri}: {csp}");
    }

    let response = anonymous.get("/upload").await;
    assert!(
        !response
            .header("content-security-policy")
            .contains("wasm-unsafe-eval")
    );
}

#[sqlx::test]
async fn test_service_worker_script(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let anonymous = server.anonymous();

    let response = anonymous.get("/sw.js").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.header("content-type"),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(response.header("cache-control"), "no-cache");

    let body = response.text();
    assert!(body.contains("const VERSION = 'dev';"), "{body}");
    assert!(body.contains(r#"const PRECACHE = ["/assets/offline.html"];"#));
}
