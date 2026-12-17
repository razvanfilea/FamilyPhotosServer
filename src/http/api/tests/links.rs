use super::{TestServer, has_testid, ids};
use crate::model::photo::Photo;
use crate::repo::tests::{Dataset, create_test_folder, insert_photo, photo};
use crate::repo::{FolderPermissionsRepo, PhotosRepo};
use axum::http::{Method, StatusCode, header};
use serde_json::json;
use sqlx::SqlitePool;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

async fn create_link(pool: &SqlitePool, folder_id: i64) -> String {
    pool.create_share(folder_id, None, false, false, None)
        .await
        .unwrap()
        .token
        .unwrap()
}

#[sqlx::test]
async fn test_link_page(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let folder = create_test_folder(server.pool(), Some("bob"), "Holiday").await;
    let photo = insert_photo(
        server.pool(),
        Photo {
            folder_id: Some(folder.id),
            created_at: datetime!(2024-06-20 10:00 UTC),
            ..photo(Some("bob"), "beach.jpg")
        },
    )
    .await;
    let token = create_link(server.pool(), folder.id).await;
    let guest = server.anonymous();

    let response = guest
        .get(&format!("/s/{token}"))
        .await
        .assert_status(StatusCode::OK);
    let html = response.text();
    assert!(has_testid(&html, "link-page"));
    assert!(html.contains("Holiday"));
    assert!(html.contains("Shared by Bob"));
    assert!(html.contains(&format!(r#"data-context="link:{token}""#)));
    assert!(html.contains(&format!(r#"src="/api/s/{token}/preview/{}""#, photo.id)));
    assert!(!html.contains("/api/preview/"));
    assert!(!html.contains(r#"data-owner="bob""#));
    assert!(!has_testid(&html, "month-select"));
    assert_eq!(response.header(header::REFERRER_POLICY), "no-referrer");
    assert_eq!(response.header("x-robots-tag"), "noindex, nofollow");

    // A deep link opens the photo in this link's photos only
    let html = guest
        .get(&format!("/s/{token}?photo={}&ctx=timeline:all", photo.id))
        .await
        .text();
    assert!(html.contains(&format!(r#"data-initial-photo="{}""#, photo.id)));
    assert!(!html.contains("timeline:all"));

    // Signed in or not, the page is the same
    let html = server
        .login("alice")
        .await
        .get(&format!("/s/{token}"))
        .await
        .text();
    assert!(has_testid(&html, "link-page"));

    let expired = create_link(server.pool(), folder.id).await;
    let now = OffsetDateTime::now_utc();
    sqlx::query("update folder_permissions set created_at = ?, expires_at = ? where token = ?")
        .bind(now - Duration::days(2))
        .bind(now - Duration::days(1))
        .bind(&expired)
        .execute(server.pool())
        .await
        .unwrap();
    for uri in [
        format!("/s/{expired}"),
        "/s/0123456789abcdef0123456789abcdef".to_string(),
        format!("/s/{}", token.to_uppercase()),
        "/s/nope".to_string(),
    ] {
        guest.get(&uri).await.assert_status(StatusCode::NOT_FOUND);
    }
}

#[sqlx::test]
async fn test_link_fragments_and_neighbors(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let token = create_link(server.pool(), data.shared_folder).await;
    let guest = server.anonymous();
    let shared_1 = data.id("shared_1");

    let html = guest
        .get(&format!("/ui/grid/month?ctx=link:{token}&month=2024-06"))
        .await
        .assert_status(StatusCode::OK)
        .text();
    assert!(html.contains(&format!(r#"src="/api/s/{token}/preview/{shared_1}""#)));
    assert!(!html.contains(r#"data-owner="bob""#));

    let json = guest
        .get(&format!(
            "/api/context/neighbors?ctx=link:{token}&photo_id={shared_1}"
        ))
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(ids(&json["photos"]), [shared_1]);
    let photo = &json["photos"][0];
    assert_eq!(
        (&photo["user_id"], &photo["folder_id"], &photo["deletable"]),
        (&json!(null), &json!(null), &json!(false))
    );
    // Signed in, a link's photos still don't say whose they are
    let json = server
        .login("bob")
        .await
        .get(&format!(
            "/api/context/neighbors?ctx=link:{token}&photo_id={shared_1}"
        ))
        .await
        .json();
    assert_eq!(json["photos"][0]["user_id"], json!(null));

    for uri in [
        "/ui/grid/month?ctx=timeline:all&month=2024-06".to_string(),
        format!(
            "/ui/grid/month?ctx=folder:{}&month=2024-06",
            data.shared_folder
        ),
        format!("/api/context/neighbors?ctx=folder:{}", data.shared_folder),
        "/api/context/ids?ctx=timeline:all".to_string(),
        format!("/api/context/ids?ctx=timeline:all&x=link:{token}"),
    ] {
        guest
            .get(&uri)
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }
    for uri in [
        "/ui/grid/month?ctx=link:0123456789abcdef0123456789abcdef&month=2024-06",
        "/api/context/neighbors?ctx=link:0123456789abcdef0123456789abcdef",
    ] {
        guest.get(uri).await.assert_status(StatusCode::NOT_FOUND);
    }
}

#[sqlx::test]
async fn test_link_media(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let token = create_link(server.pool(), data.shared_folder).await;
    let guest = server.anonymous();
    let shared = Photo {
        id: data.id("shared_1"),
        folder_id: Some(data.shared_folder),
        ..photo(Some("bob"), "shared_1")
    };
    server.write_file(&shared, Some("shared"), b"0123456789");

    let response = guest
        .get(&format!("/api/s/{token}/download/{}", shared.id))
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(response.text(), "0123456789");
    assert_eq!(response.header(header::REFERRER_POLICY), "no-referrer");

    // Only the photos of the link's folder that aren't in the trash
    for name in ["shared_trashed", "own_1", "unshared_1", "public_a"] {
        for kind in ["download", "preview", "screen"] {
            let uri = format!("/api/s/{token}/{kind}/{}", data.id(name));
            guest.get(&uri).await.assert_status(StatusCode::NOT_FOUND);
        }
    }
    // The link's routes are read-only
    for method in [Method::POST, Method::PUT, Method::DELETE] {
        let response = guest
            .request(
                method.clone(),
                &format!("/api/s/{token}/download/{}", shared.id),
                &[],
                None,
            )
            .await;
        assert_eq!(response.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }

    let json = guest
        .get(&format!("/api/s/{token}"))
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert_eq!(json["folder_name"], "shared");
    assert_eq!(json["total"], 1);
    assert_eq!(ids(&json["photos"]), [shared.id]);
}

#[sqlx::test]
async fn test_link_info_panel(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let token = create_link(server.pool(), data.shared_folder).await;
    let guest = server.anonymous();
    let shared = data.id("shared_1");

    let response = guest
        .get(&format!("/s/{token}/info/{shared}"))
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(response.header(header::REFERRER_POLICY), "no-referrer");
    let html = response.text();
    assert!(has_testid(&html, "viewer-info-content"));
    assert!(html.contains("shared_1"));
    assert!(html.contains("Shared by Bob"));
    // The guest can't open the folder page or change the date
    assert!(!html.contains("/folders/"));
    assert!(!has_testid(&html, "viewer-info-change-date"));

    for name in ["shared_trashed", "own_1", "unshared_1", "public_a"] {
        let uri = format!("/s/{token}/info/{}", data.id(name));
        guest.get(&uri).await.assert_status(StatusCode::NOT_FOUND);
    }
    guest
        .get(&format!(
            "/s/0123456789abcdef0123456789abcdef/info/{shared}"
        ))
        .await
        .assert_status(StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn test_link_folder_pages(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let folder = create_test_folder(server.pool(), Some("bob"), "Big")
        .await
        .id;
    for i in 0..250 {
        insert_photo(
            server.pool(),
            Photo {
                folder_id: Some(folder),
                ..photo(Some("bob"), &format!("{i}.jpg"))
            },
        )
        .await;
    }
    let token = create_link(server.pool(), folder).await;
    let guest = server.anonymous();

    for (offset, count) in [(0, 200), (200, 50), (250, 0)] {
        let json = guest
            .get(&format!("/api/s/{token}?offset={offset}"))
            .await
            .assert_status(StatusCode::OK)
            .json();
        assert_eq!(json["total"], 250, "{offset}");
        assert_eq!(json["photos"].as_array().unwrap().len(), count, "{offset}");
    }
    guest
        .get(&format!("/api/s/{token}?offset=-1"))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn test_link_sharing_dialog(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let bob = server.login("bob").await;
    let folder = create_test_folder(server.pool(), Some("alice"), "Holiday")
        .await
        .id;
    server
        .pool()
        .create_share(folder, Some("bob"), false, false, None)
        .await
        .unwrap();
    let dialog = format!("/ui/dialogs/sharing/{folder}");
    let create = format!("/ui/sharing/folder/{folder}/links");

    let html = alice
        .form(Method::POST, &create, "expiry=7")
        .await
        .assert_status(StatusCode::OK)
        .text();
    assert!(has_testid(&html, "sharing-link"));
    assert!(html.contains("Expires on "));
    let links: Vec<_> = server
        .pool()
        .get_shares_for_folder(folder)
        .await
        .unwrap()
        .into_iter()
        .filter(|share| share.grantee_id.is_none())
        .collect();
    let [link] = links.as_slice() else {
        panic!("{links:?}")
    };
    assert!(!link.can_upload && !link.can_delete && link.expires_at.is_some());
    let token = link.token.clone().unwrap();
    assert!(
        alice
            .get(&dialog)
            .await
            .text()
            .contains(&format!("/s/{token}"))
    );

    // The people it is shared with don't see the links, nor manage them
    let html = bob.get(&dialog).await.assert_status(StatusCode::OK).text();
    assert!(!html.contains(&token) && !has_testid(&html, "sharing-link-add"));
    bob.form(Method::POST, &create, "expiry=none")
        .await
        .assert_status(StatusCode::NOT_FOUND);
    let remove = format!("/ui/sharing/link/{}", link.id);
    bob.form(Method::DELETE, &remove, "")
        .await
        .assert_status(StatusCode::NOT_FOUND);

    // A member is not removed as a link
    let member = server
        .pool()
        .get_shares_for_folder(folder)
        .await
        .unwrap()
        .into_iter()
        .find(|share| share.grantee_id.is_some())
        .unwrap();
    alice
        .form(
            Method::DELETE,
            &format!("/ui/sharing/link/{}", member.id),
            "",
        )
        .await
        .assert_status(StatusCode::NOT_FOUND);

    let html = alice
        .form(Method::DELETE, &remove, "")
        .await
        .assert_status(StatusCode::OK)
        .text();
    assert!(!has_testid(&html, "sharing-link"));
    server
        .anonymous()
        .get(&format!("/s/{token}"))
        .await
        .assert_status(StatusCode::NOT_FOUND);

    // Any member manages the links of a Family folder
    let family = create_test_folder(server.pool(), None, "Trip").await.id;
    let carol = server.login("carol").await;
    let html = carol
        .form(
            Method::POST,
            &format!("/ui/sharing/folder/{family}/links"),
            "expiry=none",
        )
        .await
        .assert_status(StatusCode::OK)
        .text();
    assert!(html.contains("No expiry"));
    let link = server
        .pool()
        .get_shares_for_folder(family)
        .await
        .unwrap()
        .remove(0);
    alice
        .form(Method::DELETE, &format!("/ui/sharing/link/{}", link.id), "")
        .await
        .assert_status(StatusCode::OK);
}

#[sqlx::test]
async fn test_api_link_permissions(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let folder = create_test_folder(server.pool(), Some("alice"), "Holiday")
        .await
        .id;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let day = 24 * 60 * 60;

    for (body, status) in [
        (json!({"can_delete": true}), StatusCode::BAD_REQUEST),
        (json!({"can_upload": true}), StatusCode::BAD_REQUEST),
        (
            json!({"can_upload": true, "expires_at": now + 91 * day}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"expires_at": now - day}), StatusCode::BAD_REQUEST),
        (json!({"expires_at": now + 365 * day}), StatusCode::OK),
        (
            json!({"can_upload": true, "expires_at": now + 89 * day}),
            StatusCode::OK,
        ),
    ] {
        let mut request = body.clone();
        request["folder_id"] = json!(folder);
        alice
            .post("/api/sharing", request)
            .await
            .assert_status(status);
    }

    let json = alice
        .post(
            "/api/sharing",
            json!({"folder_id": folder, "can_upload": true, "expires_at": now + day}),
        )
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert!(json["token"].is_string());
    assert_eq!(json["can_upload"], json!(true));
    let uri = format!("/api/sharing/{}", json["id"]);

    // Updates are checked against the share as it will be, so the expiry can't be dropped later
    for (body, status) in [
        (
            json!({"can_upload": true, "expires_at": null}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"can_upload": true, "can_delete": true}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"can_upload": true, "expires_at": now + 120 * day}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"can_upload": true}), StatusCode::OK),
        (
            json!({"can_upload": false, "expires_at": null}),
            StatusCode::OK,
        ),
        (json!({"can_upload": true}), StatusCode::BAD_REQUEST),
    ] {
        alice.put(&uri, body.clone()).await.assert_status(status);
    }

    let json = alice
        .post(
            "/api/sharing",
            json!({"folder_id": folder, "grantee_id": "bob", "can_upload": true, "can_delete": true}),
        )
        .await
        .json();
    assert_eq!(
        (&json["can_upload"], &json["can_delete"]),
        (&json!(true), &json!(true))
    );

    let bob = server.login("bob").await;
    let uri = format!("/api/sharing/folder/{folder}");
    for (client, count) in [(&alice, 4), (&bob, 1)] {
        let json = client.get(&uri).await.assert_status(StatusCode::OK).json();
        let shares = json.as_array().unwrap();
        assert_eq!(shares.len(), count);
        let links = shares.iter().filter(|s| s["token"].is_string()).count();
        assert_eq!(links, count - 1);
    }
}

#[sqlx::test]
async fn test_link_upload(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let guest = server.anonymous();
    let folder = create_test_folder(server.pool(), Some("alice"), "Party")
        .await
        .id;
    let in_a_week = Some(OffsetDateTime::now_utc() + Duration::days(7));
    let link = async |can_upload, expires_at| {
        server
            .pool()
            .create_share(folder, None, can_upload, false, expires_at)
            .await
            .unwrap()
            .token
            .unwrap()
    };
    let upload_link = link(true, in_a_week).await;
    let uri = format!("/api/s/{upload_link}/upload?fallback_time=1600000000");

    let json = guest
        .upload_to(&uri, "party.jpg", b"party")
        .await
        .assert_status(StatusCode::OK)
        .json();
    // The owner's user id isn't the guest's business
    assert_eq!(json.as_object().unwrap().keys().collect::<Vec<_>>(), ["id"]);
    let id = json["id"].as_i64().unwrap();
    let photo = server.pool().get_photo(id).await.unwrap().unwrap();
    assert_eq!(
        (
            photo.user_id.as_deref(),
            photo.folder_id,
            photo.created_at.unix_timestamp()
        ),
        (Some("alice"), Some(folder), 1_600_000_000)
    );
    let stored = server.state.storage.resolve_photo("alice/Party/party.jpg");
    assert_eq!(std::fs::read(stored).unwrap(), b"party");

    // The same file again is the photo already there
    let json = guest.upload_to(&uri, "again.jpg", b"party").await.json();
    assert_eq!(json["id"], id);

    guest
        .upload_to(&uri, "notes.txt", b"notes")
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    // Links that can't upload, expired, removed and unknown ones: all the same 404
    let expired = link(true, None).await;
    sqlx::query(
        "update folder_permissions set created_at = '2001-01-01T00:00:00Z',
            expires_at = '2001-01-02T00:00:00Z' where token = ?",
    )
    .bind(&expired)
    .execute(server.pool())
    .await
    .unwrap();
    for token in [
        link(false, None).await,
        expired,
        "0".repeat(32),
        "not-a-token".to_string(),
    ] {
        guest
            .upload_to(&format!("/api/s/{token}/upload"), "x.jpg", b"x")
            .await
            .assert_status(StatusCode::NOT_FOUND);
    }
    let count: i64 = sqlx::query_scalar("select count(*) from photos")
        .fetch_one(server.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);

    // Only a link that can upload shows "Add photos"
    let html = guest.get(&format!("/s/{upload_link}")).await.text();
    assert!(has_testid(&html, "link-add-photos"));
    let view_link = link(false, None).await;
    let html = guest.get(&format!("/s/{view_link}")).await.text();
    assert!(!has_testid(&html, "link-add-photos"));
}
