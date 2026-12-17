use crate::http::api::tests::{TestServer, has_testid};
use crate::model::photo::Photo;
use crate::repo::FolderPermissionsRepo;
use crate::repo::tests::{create_test_folder, insert_photo, photo};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use time::{Duration, OffsetDateTime};

async fn new_folder(pool: &SqlitePool, owner: Option<&str>, name: &str) -> i64 {
    create_test_folder(pool, owner, name).await.id
}

async fn photo_in(
    pool: &SqlitePool,
    owner: Option<&str>,
    folder_id: i64,
    name: &str,
    trashed: bool,
) -> i64 {
    let photo = Photo {
        folder_id: Some(folder_id),
        trashed_on: trashed.then(OffsetDateTime::now_utc),
        ..photo(owner, name)
    };
    insert_photo(pool, photo).await.id
}

async fn folder_name(pool: &SqlitePool, id: i64) -> Option<String> {
    sqlx::query_scalar("select name from folders where id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn test_delete_folder(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let bob = server.login("bob").await;

    let empty = new_folder(server.pool(), Some("alice"), "empty").await;
    let trashed_only = new_folder(server.pool(), Some("alice"), "trashed").await;
    photo_in(server.pool(), Some("alice"), trashed_only, "t.jpg", true).await;
    let full = new_folder(server.pool(), Some("alice"), "full").await;
    photo_in(server.pool(), Some("alice"), full, "a.jpg", false).await;
    let shared = new_folder(server.pool(), Some("alice"), "shared").await;
    server
        .pool()
        .create_share(shared, Some("bob"), true, true, None)
        .await
        .unwrap();
    let family = new_folder(server.pool(), None, "family").await;

    let directory = server.dir().join("storage/alice/empty");
    std::fs::create_dir_all(&directory).unwrap();

    let response = server
        .anonymous()
        .send(
            Request::delete(format!("/api/folders/{empty}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = alice.delete(&format!("/api/folders/{}", full)).await;
    assert_eq!(response.status, StatusCode::CONFLICT);
    assert_eq!(
        response.text(),
        "Move or delete the photos in this folder first"
    );
    assert_eq!(
        alice
            .delete(&format!("/api/folders/{}", trashed_only))
            .await
            .status,
        StatusCode::CONFLICT
    );

    assert_eq!(
        bob.delete(&format!("/api/folders/{}", empty)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bob.delete(&format!("/api/folders/{}", shared)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        alice
            .delete(&format!("/api/folders/{}", 99999))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let response = alice.delete(&format!("/api/folders/{}", empty)).await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
    assert!(!directory.exists());
    assert_eq!(
        alice
            .delete(&format!("/api/folders/{}", empty))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        alice.get(&format!("/folders/{empty}")).await.status,
        StatusCode::NOT_FOUND
    );

    let response = alice.delete(&format!("/api/folders/{}", shared)).await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
    assert!(
        server
            .pool()
            .get_shares_for_folder(shared)
            .await
            .unwrap()
            .is_empty()
    );

    assert_eq!(
        bob.delete(&format!("/api/folders/{}", family)).await.status,
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test]
async fn test_delete_folder_without_a_directory(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let folder = new_folder(server.pool(), Some("alice"), "never-on-disk").await;

    let response = alice.delete(&format!("/api/folders/{folder}")).await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn test_share_expiry(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let bob = server.login("bob").await;
    let folder = new_folder(server.pool(), Some("alice"), "shared").await;

    let in_a_week = (OffsetDateTime::now_utc() + Duration::days(7)).unix_timestamp();
    let response = alice
        .post(
            "/api/sharing",
            json!({"folder_id": folder, "grantee_id": "bob", "expires_at": in_a_week}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let share = response.json();
    let id = share["id"].as_i64().unwrap();
    assert_eq!(share["expires_at"], in_a_week);
    assert_eq!(share["can_upload"], false);

    let response = alice
        .put(
            &format!("/api/sharing/{id}"),
            json!({"can_upload": true, "can_delete": false}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["expires_at"], in_a_week);
    assert_eq!(response.json()["can_upload"], true);

    let in_a_month = (OffsetDateTime::now_utc() + Duration::days(30)).unix_timestamp();
    let response = alice
        .put(
            &format!("/api/sharing/{id}"),
            json!({"can_upload": true, "can_delete": false, "expires_at": in_a_month}),
        )
        .await;
    assert_eq!(response.json()["expires_at"], in_a_month);

    let response = alice
        .put(
            &format!("/api/sharing/{id}"),
            json!({"can_upload": false, "can_delete": false, "expires_at": 1_000_000}),
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.text(), "Expiry must be in the future");
    let shares = alice
        .get(&format!("/api/sharing/folder/{folder}"))
        .await
        .json();
    assert_eq!(shares[0]["expires_at"], in_a_month);
    assert_eq!(shares[0]["can_upload"], true);

    let response = alice
        .put(
            &format!("/api/sharing/{id}"),
            json!({"can_upload": true, "can_delete": false, "expires_at": null}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["expires_at"], Value::Null);

    let response = bob
        .put(
            &format!("/api/sharing/{id}"),
            json!({"can_upload": true, "expires_at": in_a_week}),
        )
        .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    let response = alice
        .post(
            "/api/sharing",
            json!({"folder_id": folder, "grantee_id": "carol", "expires_at": 1_000_000}),
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.text(), "Expiry must be in the future");
}

#[sqlx::test]
async fn test_folders_page_lists_accessible_folders(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let bob = server.login("bob").await;

    let holiday = new_folder(server.pool(), Some("alice"), "Holiday").await;
    photo_in(server.pool(), Some("alice"), holiday, "a.jpg", false).await;
    photo_in(server.pool(), Some("alice"), holiday, "b.jpg", false).await;
    photo_in(server.pool(), Some("alice"), holiday, "c.jpg", true).await;
    server
        .pool()
        .create_share(holiday, Some("bob"), false, false, None)
        .await
        .unwrap();
    new_folder(server.pool(), Some("alice"), "Private").await;
    let trip = new_folder(server.pool(), None, "Trip").await;
    photo_in(server.pool(), None, trip, "t.jpg", false).await;
    new_folder(server.pool(), Some("bob"), "Vacanță").await;

    let response = bob.get("/folders").await;
    assert_eq!(response.status, StatusCode::OK);
    let html = response.text();
    assert!(html.contains("Holiday") && html.contains("Trip") && html.contains("Vacanță"));
    assert!(!html.contains("Private"));
    assert!(html.contains(&format!(r#"href="/folders/{holiday}""#)));
    assert!(html.contains("2 photos"));
    assert!(html.contains("0 photos"));
    assert!(has_testid(&html, "new-folder"));

    let html = bob.get("/folders?filter=shared&view=list").await.text();
    assert!(html.contains("Holiday") && !html.contains("Trip") && !html.contains("Vacanță"));
    assert!(html.contains("2 photos • Shared • Alice"));
    let html = bob.get("/folders?q=vacanta&sort=name_desc").await.text();
    assert!(html.contains(r#"value="vacanta""#));

    let request = Request::get("/folders")
        .header(
            header::COOKIE,
            format!("{}; fp_prefs=filter=family", bob.cookie()),
        )
        .body(Body::empty())
        .unwrap();
    let html = bob.send(request).await.text();
    assert!(html.contains("Trip") && !html.contains("Holiday"));
}

#[sqlx::test]
async fn test_folder_list_fragment(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let bob = server.login("bob").await;

    let holiday = new_folder(server.pool(), Some("alice"), "Holiday").await;
    server
        .pool()
        .create_share(holiday, Some("bob"), false, false, None)
        .await
        .unwrap();
    let editable = new_folder(server.pool(), Some("alice"), "Editable").await;
    server
        .pool()
        .create_share(editable, Some("bob"), true, false, None)
        .await
        .unwrap();
    new_folder(server.pool(), Some("bob"), "Mine").await;

    let html = bob.get("/ui/folders/list?sort=name_asc").await.text();
    let positions: Vec<_> = ["Editable", "Holiday", "Mine"]
        .iter()
        .map(|name| html.find(&format!(r#"data-name="{name}""#)).unwrap())
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(html.contains(r#" id="folder-list""#));
    assert!(html.contains("<a href="));

    let html = bob.get("/ui/folders/list?sort=name_desc").await.text();
    assert!(html.find("Mine").unwrap() < html.find("Editable").unwrap());

    let html = bob.get("/ui/folders/list?picker=true").await.text();
    assert!(html.contains("Editable") && html.contains("Mine") && !html.contains("Holiday"));
    assert!(html.contains("<button"));
    assert!(!html.contains(r#" id="folder-list""#));

    let html = bob
        .get("/ui/folders/list?filter=shared&picker=true")
        .await
        .text();
    assert!(html.contains("Editable") && !html.contains("Mine"));

    let html = bob.get("/ui/folders/list?filter=family").await.text();
    assert!(html.contains("No folders yet"));
    let html = bob
        .get("/ui/folders/list?filter=family&picker=true")
        .await
        .text();
    assert!(html.contains("No folders to choose"));

    let response = server
        .anonymous()
        .send(
            Request::get("/ui/folders/list")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert!(response.headers.contains_key("hx-redirect"));
}

#[sqlx::test]
async fn test_folder_page_controls_follow_permissions(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let bob = server.login("bob").await;
    let carol = server.login("carol").await;

    let holiday = new_folder(server.pool(), Some("alice"), "Holiday").await;
    photo_in(server.pool(), Some("alice"), holiday, "a.jpg", false).await;
    server
        .pool()
        .create_share(holiday, Some("bob"), false, false, None)
        .await
        .unwrap();
    let editable = new_folder(server.pool(), Some("alice"), "Editable").await;
    server
        .pool()
        .create_share(editable, Some("bob"), true, true, None)
        .await
        .unwrap();
    server
        .pool()
        .create_share(editable, Some("carol"), false, false, None)
        .await
        .unwrap();
    let family = new_folder(server.pool(), None, "Family trip").await;
    let empty = new_folder(server.pool(), Some("alice"), "Empty").await;

    let html = alice.get(&format!("/folders/{holiday}")).await.text();
    for testid in ["folder-share", "folder-edit", "folder-upload"] {
        assert!(has_testid(&html, testid), "{testid}");
    }
    for testid in ["folder-delete", "folder-access"] {
        assert!(!has_testid(&html, testid), "{testid}");
    }
    assert_eq!(html.matches(r#"data-testid="photo-tile""#).count(), 1);
    assert!(html.contains(r#"data-grid-empty hidden"#));
    assert!(has_testid(&html, "zoom-in"));
    assert!(html.contains("1 photo<"));
    assert!(html.contains("Shared (1)"));
    assert!(html.contains(&format!(r#"data-context="folder:{holiday}""#)));

    let html = alice.get(&format!("/folders/{empty}")).await.text();
    assert!(has_testid(&html, "folder-delete"));
    assert!(has_testid(&html, "grid-empty-upload"));
    assert!(!html.contains(r#"data-grid-empty hidden"#));
    assert!(html.contains("This folder is empty"));
    assert!(html.contains("Personal"));

    let html = bob.get(&format!("/folders/{holiday}")).await.text();
    for testid in [
        "folder-share",
        "folder-edit",
        "folder-delete",
        "folder-upload",
    ] {
        assert!(!has_testid(&html, testid), "{testid}");
    }
    assert!(has_testid(&html, "folder-access"));
    assert!(html.contains("Shared by Alice"));
    assert_eq!(html.matches(r#"data-testid="photo-tile""#).count(), 1);
    assert!(!has_testid(&html, "grid-empty-upload"));

    let html = bob.get(&format!("/folders/{editable}")).await.text();
    assert!(has_testid(&html, "folder-upload"));
    assert!(!has_testid(&html, "folder-edit") && !has_testid(&html, "folder-share"));
    assert!(html.contains(r#"data-can-delete="true""#));
    let html = carol.get(&format!("/folders/{editable}")).await.text();
    assert!(html.contains(r#"data-can-delete="false""#));

    let html = carol.get(&format!("/folders/{family}")).await.text();
    assert!(has_testid(&html, "folder-edit") && has_testid(&html, "folder-upload"));
    assert!(has_testid(&html, "folder-delete"));
    // Sharing a Family folder is only through links
    assert!(has_testid(&html, "folder-share") && !has_testid(&html, "folder-access"));
    assert!(html.contains("Family<"));

    assert_eq!(
        carol.get(&format!("/folders/{holiday}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bob.get(&format!("/folders/{empty}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bob.get("/folders/99999").await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn test_expired_share_hides_the_folder(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let bob = server.login("bob").await;
    let folder = new_folder(server.pool(), Some("alice"), "Holiday").await;
    let share = server
        .pool()
        .create_share(
            folder,
            Some("bob"),
            false,
            false,
            Some(OffsetDateTime::now_utc() + Duration::days(1)),
        )
        .await
        .unwrap();

    assert_eq!(
        bob.get(&format!("/folders/{folder}")).await.status,
        StatusCode::OK
    );

    sqlx::query("update folder_permissions set created_at = ?, expires_at = ? where id = ?")
        .bind(OffsetDateTime::now_utc() - Duration::days(10))
        .bind(OffsetDateTime::now_utc() - Duration::days(2))
        .bind(share.id)
        .execute(server.pool())
        .await
        .unwrap();

    assert_eq!(
        bob.get(&format!("/folders/{folder}")).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(!bob.get("/folders").await.text().contains("Holiday"));
}

#[sqlx::test]
async fn test_sharing_dialog(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let bob = server.login("bob").await;
    let carol = server.login("carol").await;

    let folder = new_folder(server.pool(), Some("alice"), "Holiday").await;
    let in_a_week = OffsetDateTime::now_utc() + Duration::days(7);
    server
        .pool()
        .create_share(folder, Some("bob"), true, true, Some(in_a_week))
        .await
        .unwrap();
    server
        .pool()
        .create_share(folder, None, false, false, None)
        .await
        .unwrap();
    let family = new_folder(server.pool(), None, "Trip").await;

    let owner_view = alice
        .get(&format!("/ui/dialogs/sharing/{folder}"))
        .await
        .text();
    assert!(owner_view.contains("Manage access"));
    assert!(has_testid(&owner_view, "sharing-owner") && owner_view.contains(">Owner<"));
    assert_eq!(
        owner_view
            .matches(r#"data-testid="sharing-member""#)
            .count(),
        1
    );
    assert!(owner_view.contains("Can upload &#38; delete"));
    assert!(owner_view.contains(&format!(
        "Expires on {}",
        crate::http::views::format_date(in_a_week, crate::http::views::DateStyle::Day)
    )));
    assert!(has_testid(&owner_view, "sharing-remove"));
    assert!(has_testid(&owner_view, "sharing-permission-upload"));
    assert!(has_testid(&owner_view, "sharing-add"));
    assert_eq!(
        owner_view
            .matches(r#"data-testid="sharing-add-user""#)
            .count(),
        1
    );
    assert!(owner_view.contains(r#""user_id": "carol""#));
    assert!(!owner_view.contains(r#""user_id": "alice""#));
    assert!(owner_view.contains(r#"data-member-count="1""#));

    let expired = server
        .pool()
        .create_share(folder, Some("carol"), false, false, Some(in_a_week))
        .await
        .unwrap();
    sqlx::query("update folder_permissions set created_at = ?, expires_at = ? where id = ?")
        .bind(OffsetDateTime::now_utc() - Duration::days(10))
        .bind(OffsetDateTime::now_utc() - Duration::seconds(30))
        .bind(expired.id)
        .execute(server.pool())
        .await
        .unwrap();
    let owner_view = alice
        .get(&format!("/ui/dialogs/sharing/{folder}"))
        .await
        .text();
    assert_eq!(
        owner_view
            .matches(r#"data-testid="sharing-member""#)
            .count(),
        2
    );
    assert!(owner_view.contains(">Expired<"));
    assert!(owner_view.contains(r#"data-member-count="1""#));
    let page = alice.get(&format!("/folders/{folder}")).await.text();
    assert!(page.contains("Shared (1)"));
    server
        .pool()
        .delete_share(expired.id, "alice")
        .await
        .unwrap();

    let grantee_view = bob
        .get(&format!("/ui/dialogs/sharing/{folder}"))
        .await
        .text();
    assert!(grantee_view.contains("Manage access") && grantee_view.contains(">Alice<"));
    assert_eq!(
        grantee_view
            .matches(r#"data-testid="sharing-member""#)
            .count(),
        1
    );
    for testid in [
        "sharing-remove",
        "sharing-add",
        "sharing-member-menu",
        "sharing-permission-view",
    ] {
        assert!(!has_testid(&grantee_view, testid), "{testid}");
    }

    assert_eq!(
        carol
            .get(&format!("/ui/dialogs/sharing/{folder}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let public_view = alice
        .get(&format!("/ui/dialogs/sharing/{family}"))
        .await
        .text();
    assert!(public_view.contains("Everyone in Family") && public_view.contains("Shared access"));
    assert!(!has_testid(&public_view, "sharing-add"));
}

#[sqlx::test]
async fn test_destination_picker_and_move_dialog(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let bob = server.login("bob").await;

    let view_only = new_folder(server.pool(), Some("alice"), "Read only").await;
    server
        .pool()
        .create_share(view_only, Some("bob"), false, false, None)
        .await
        .unwrap();
    let editable = new_folder(server.pool(), Some("alice"), "Editable").await;
    server
        .pool()
        .create_share(editable, Some("bob"), true, false, None)
        .await
        .unwrap();
    let mine = new_folder(server.pool(), Some("bob"), "Mine").await;

    let html = bob.get("/ui/destination-picker").await.text();
    assert!(html.contains(r#"data-mode="move""#));
    assert!(html.contains("destination-picker"));
    assert!(html.contains("Editable") && html.contains("Mine") && !html.contains("Read only"));
    assert!(has_testid(&html, "dest-new"));
    assert!(html.contains(r#"data-slot="showcase""#));
    assert!(!html.contains("data-initial-folder-id"));

    let html = bob
        .get(&format!(
            "/ui/destination-picker?mode=upload&folder_id={editable}"
        ))
        .await
        .text();
    assert!(html.contains(r#"data-mode="upload""#));
    assert!(html.contains(&format!(r#"data-initial-folder-id="{editable}""#)));
    assert!(html.contains(r#"data-initial-folder-type="shared""#));

    let html = bob
        .get(&format!("/ui/destination-picker?folder_id={view_only}"))
        .await
        .text();
    assert!(!html.contains("data-initial-folder-id"));
    let html = bob
        .get(&format!("/ui/destination-picker?folder_id={mine}"))
        .await
        .text();
    assert!(html.contains(r#"data-initial-folder-public="false""#));

    let html = bob.get("/ui/dialogs/move?count=3").await.text();
    assert!(html.contains("Move 3 photos"));
    assert!(has_testid(&html, "move-confirm"));
    assert!(html.contains("Move photos"));
    let html = bob.get("/ui/dialogs/move?count=1").await.text();
    assert!(html.contains("Move 1 photo<"));
    let html = bob.get("/ui/dialogs/move").await.text();
    assert!(html.contains(">Move photos<"));

    let response = server
        .anonymous()
        .send(
            Request::get("/ui/dialogs/move")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

/// Creating, renaming and deleting are covered end to end; here only who may change what
#[sqlx::test]
async fn test_ui_folder_writes_check_access(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let bob = server.login("bob").await;
    let mine = new_folder(server.pool(), Some("alice"), "Mine").await;
    let shared = new_folder(server.pool(), Some("alice"), "Shared").await;
    server
        .pool()
        .create_share(shared, Some("bob"), true, true, None)
        .await
        .unwrap();
    let family = new_folder(server.pool(), None, "Family").await;

    for id in [mine, shared, 9999] {
        let not_found = StatusCode::NOT_FOUND;
        bob.get(&format!("/ui/dialogs/folder-name?folder_id={id}"))
            .await
            .assert_status(not_found);
        bob.get(&format!("/ui/dialogs/folder-delete/{id}"))
            .await
            .assert_status(not_found);
        let uri = format!("/ui/folders/{id}");
        bob.form(Method::POST, &uri, "name=X&folder-visibility=family")
            .await
            .assert_status(not_found);
        bob.form(Method::DELETE, &uri, "")
            .await
            .assert_status(not_found);
    }
    assert_eq!(
        folder_name(server.pool(), mine).await.as_deref(),
        Some("Mine")
    );
    assert_eq!(
        folder_name(server.pool(), shared).await.as_deref(),
        Some("Shared")
    );

    bob.form(
        Method::POST,
        &format!("/ui/folders/{family}"),
        "name=Trip&folder-visibility=family",
    )
    .await
    .assert_status(StatusCode::OK);
    assert_eq!(
        folder_name(server.pool(), family).await.as_deref(),
        Some("Trip")
    );

    let response = server
        .anonymous()
        .form(
            Method::POST,
            "/ui/folders",
            "name=x&folder-visibility=personal",
        )
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    assert!(response.headers.contains_key("hx-redirect"));
}

#[sqlx::test]
async fn test_ui_writes_check_the_origin(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let post = |origin: Option<&str>| {
        let mut request = Request::post("/ui/folders")
            .header(header::HOST, "photos.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        alice.send(
            request
                .body(Body::from("name=Origin&folder-visibility=personal"))
                .unwrap(),
        )
    };

    assert_eq!(post(None).await.status, StatusCode::OK);
    assert_eq!(
        post(Some("https://photos.example")).await.status,
        StatusCode::OK
    );
    for origin in [
        "https://evil.example",
        "null",
        "https://photos.example.evil",
    ] {
        assert_eq!(
            post(Some(origin)).await.status,
            StatusCode::FORBIDDEN,
            "{origin}"
        );
    }

    let response = alice
        .send(
            Request::get("/ui/dialogs/folder-name")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK);
}
