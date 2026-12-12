use super::{TestServer, ids};
use crate::repo::tests::{Dataset, create_test_folder, insert_photo, photo};
use crate::repo::{FavoritesRepo, FolderPermissionsRepo, PhotosRepo};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use time::OffsetDateTime;

#[sqlx::test]
async fn test_permission_matrix(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let alice = server.login("alice").await;
    const OK: StatusCode = StatusCode::OK;
    const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;

    let cases = [
        ("own_1", OK, OK),
        ("own_2", OK, OK),
        ("own_trashed", OK, OK),
        ("public_a", OK, OK),
        ("shared_1", OK, NOT_FOUND),
        ("shared_trashed", OK, NOT_FOUND),
        ("shared_delete_1", OK, OK),
        ("expired_1", NOT_FOUND, NOT_FOUND),
        ("unshared_1", NOT_FOUND, NOT_FOUND),
        ("carol_root", NOT_FOUND, NOT_FOUND),
    ];
    for (name, read, delete) in cases {
        let id = data.id(name);
        let info = alice.get(&format!("/api/photos/{id}/info")).await;
        assert_eq!(info.status, read, "{name}");
        if read == OK {
            let json = info.json();
            assert_eq!(json["can_delete"], delete == OK, "{name}");
            assert_eq!(json["can_move"], delete == OK, "{name}");
        }

        let favorite_uri = format!("/api/favorite/{id}");
        let favorite = alice.request(Method::POST, &favorite_uri, &[], None);
        assert_eq!(favorite.await.status, read, "favorite {name}");

        let trashed = alice.post("/api/trash", json!([id])).await;
        assert_eq!(trashed.status, delete, "trash {name}");
        let restored = alice.post("/api/trash/restore", json!([id])).await;
        assert_eq!(restored.status, delete, "restore {name}");
        if delete == OK {
            assert!(trashed.json()[0]["trashed_on"].is_i64(), "{name}");
            assert_eq!(restored.json()[0]["trashed_on"], Value::Null, "{name}");
        }
    }

    let fresh = insert_photo(server.pool(), photo(Some("alice"), "fresh.jpg")).await;
    let trashed = alice.post("/api/trash", json!([fresh.id])).await.json();
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let trashed_on = trashed[0]["trashed_on"].as_i64().unwrap();
    assert!((trashed_on - now).abs() < 60, "{trashed_on}");
    let stored = server.pool().get_photo(fresh.id).await.unwrap().unwrap();
    assert_eq!(
        stored.trashed_on.map(|t| t.unix_timestamp()),
        Some(trashed_on)
    );
    let restored = alice
        .post("/api/trash/restore", json!([fresh.id]))
        .await
        .json();
    assert_eq!(restored[0]["trashed_on"], Value::Null);
    let stored = server.pool().get_photo(fresh.id).await.unwrap().unwrap();
    assert_eq!(stored.trashed_on, None);

    let ids = json!([data.id("own_1"), data.id("shared_1")]);
    let response = alice.post("/api/trash", ids).await;
    assert_eq!(response.status, NOT_FOUND);
    let own_1 = alice
        .get(&format!("/api/photos/{}/info", data.id("own_1")))
        .await;
    assert_eq!(own_1.json()["photo"]["trashed_on"], Value::Null);
}

#[sqlx::test]
async fn test_photo_info(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let alice = server.login("alice").await;
    let public = insert_photo(server.pool(), photo(None, "clip.mov")).await;
    server
        .pool()
        .insert_favorite(public.id, "alice")
        .await
        .unwrap();

    let json = alice
        .get(&format!("/api/photos/{}/info", data.id("shared_1")))
        .await
        .json();
    assert_eq!(json["photo"]["id"], data.id("shared_1"));
    assert_eq!(
        json["folder"],
        json!({"id": data.shared_folder, "name": "shared"})
    );
    assert_eq!(
        json["owner"],
        json!({"user_id": "bob", "display_name": "Bob"})
    );
    assert_eq!(json["is_favorite"], false);
    assert_eq!(json["details"]["media_label"], "Image");
    assert_eq!(json["details"]["width"], Value::Null);

    let json = alice
        .get(&format!("/api/photos/{}/info", public.id))
        .await
        .json();
    assert_eq!(
        (&json["folder"], &json["owner"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(json["is_favorite"], true);
    assert_eq!(json["details"]["media_label"], "Video (MOV)");
}

#[sqlx::test]
async fn test_favorites(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let alice = server.login("alice").await;
    let photo = insert_photo(server.pool(), photo(Some("alice"), "a.jpg")).await;
    let uri = format!("/api/favorite/{}", photo.id);

    for _ in 0..2 {
        let response = alice.request(Method::POST, &uri, &[], None).await;
        assert_eq!(response.status, StatusCode::OK);
    }
    assert_eq!(alice.get("/api/favorite").await.json(), json!([photo.id]));

    let response = alice.request(Method::DELETE, &uri, &[], None).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(alice.get("/api/favorite").await.json(), json!([]));
}

#[sqlx::test]
async fn test_move_photos(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let alice = server.login("alice").await;
    let (mine, shared_delete) = (data.own_folder, data.shared_delete_folder);
    let bobs_other = create_test_folder(server.pool(), Some("bob"), "other")
        .await
        .id;
    server
        .pool()
        .create_share(bobs_other, Some("alice"), true, false, None)
        .await
        .unwrap();

    let events = async |photo_id: i64, after: i64| {
        sqlx::query_as::<_, (i64, bool)>(
            "select folder_id, data is null from folder_event_log
            where photo_id = ? and event_id > ? order by event_id",
        )
        .bind(photo_id)
        .bind(after)
        .fetch_all(server.pool())
        .await
        .unwrap()
    };

    #[rustfmt::skip]
    let cases = [
        ("own_1", None, format!("target_folder_id={mine}"), Some(("alice", Some(mine))), vec![(mine, false)]),
        ("own_2", Some("mine"), String::new(), Some(("alice", None)), vec![(mine, true)]),
        ("own_old", None, "make_public=true".to_string(), Some(("", None)), vec![]),
        // Bob's photo stays Bob's: not into Alice's folders, her own photos or Family
        ("shared_delete_1", Some("shared-delete"), format!("target_folder_id={mine}"), None, vec![]),
        ("shared_delete_1", Some("shared-delete"), String::new(), None, vec![]),
        ("shared_delete_1", Some("shared-delete"), "make_public=true".to_string(), None, vec![]),
        ("shared_delete_1", Some("shared-delete"), format!("target_folder_id={bobs_other}"),
            Some(("bob", Some(bobs_other))), vec![(shared_delete, true), (bobs_other, false)]),
        ("shared_1", Some("shared"), format!("target_folder_id={mine}"), None, vec![]),
    ];
    for (name, folder_name, query, moved, expected_events) in cases {
        let id = data.id(name);
        let photo = server.pool().get_photo(id).await.unwrap().unwrap();
        server.write_file(&photo, folder_name, name.as_bytes());
        let after: i64 =
            sqlx::query_scalar("select coalesce(max(event_id), 0) from folder_event_log")
                .fetch_one(server.pool())
                .await
                .unwrap();

        let response = alice.post(&format!("/api/move?{query}"), json!([id])).await;
        let json = response.assert_status(StatusCode::OK).json();
        let stored = server.pool().get_photo(id).await.unwrap().unwrap();
        match moved {
            Some((owner, folder_id)) => {
                assert_eq!(ids(&json), [id], "{name}");
                let owner = (!owner.is_empty()).then(|| owner.to_string());
                assert_eq!(
                    (stored.user_id, stored.folder_id),
                    (owner, folder_id),
                    "{name}"
                );
            }
            None => {
                assert_eq!(json, json!([]), "{name}");
                assert_eq!(stored, photo, "{name}");
            }
        }
        assert_eq!(events(id, after).await, expected_events, "{name}");
    }

    for folder in [
        data.shared_folder,
        data.expired_folder,
        data.unshared_folder,
    ] {
        let uri = format!("/api/move?target_folder_id={folder}");
        let response = alice.post(&uri, json!([data.id("own_big")])).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{folder}");
    }
}

#[sqlx::test]
async fn test_move_photos_owner_change_sync(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let (alice, bob) = (server.login("alice").await, server.login("bob").await);
    let id = data.id("public_a");
    let photo = server.pool().get_photo(id).await.unwrap().unwrap();
    server.write_file(&photo, None, b"public_a");
    let cursor = bob.get("/api/sync/full").await.json()["event_log_id"].clone();

    alice
        .post("/api/move", json!([id]))
        .await
        .assert_status(StatusCode::OK);

    let uri = format!("/api/sync/partial?last_synced_event_id={cursor}");
    let events = bob.get(&uri).await.json()["events"].clone();
    assert_eq!(events, json!([{"photo_id": id, "data": null}]));
}

#[sqlx::test]
async fn test_update_photos_date(pool: SqlitePool) {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let alice = server.login("alice").await;
    let created_at = async |name: &str| {
        let photo = server.pool().get_photo(data.id(name)).await.unwrap();
        photo.unwrap().created_at.unix_timestamp()
    };
    let target = 1_600_000_000;

    let skipped = [
        "shared_1",
        "shared_delete_1",
        "own_trashed",
        "public_trashed",
        "expired_1",
        "unshared_1",
        "carol_root",
    ];
    let mut before = Vec::new();
    for name in skipped {
        before.push(created_at(name).await);
    }
    let cursor = alice.get("/api/sync/full").await.json()["event_log_id"]
        .as_i64()
        .unwrap();

    let mut names = vec!["own_1", "public_a"];
    names.extend(skipped);
    let photo_ids: Vec<i64> = names.iter().map(|n| data.id(n)).collect();
    let response = alice
        .post(
            "/api/photos/date",
            json!({"photo_ids": photo_ids, "created_at": target}),
        )
        .await
        .assert_status(StatusCode::OK);
    let json = response.json();
    let mut updated = data.names(ids(&json));
    updated.sort();
    assert_eq!(updated, ["own_1", "public_a"]);
    assert!(
        json.as_array()
            .unwrap()
            .iter()
            .all(|p| p["created_at"] == target)
    );
    for name in ["own_1", "public_a"] {
        assert_eq!(created_at(name).await, target, "{name}");
    }
    for (name, before) in skipped.iter().zip(before) {
        assert_eq!(created_at(name).await, before, "{name}");
    }

    let events = alice
        .get(&format!("/api/sync/partial?last_synced_event_id={cursor}"))
        .await
        .assert_status(StatusCode::OK)
        .json();
    let events = events["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    for event in events {
        let bytes = STANDARD.decode(event["data"].as_str().unwrap()).unwrap();
        let photo: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(photo["created_at"], target);
        assert_eq!(photo["id"], event["photo_id"]);
    }

    let own_1 = data.id("own_1");
    let response = alice
        .post(
            "/api/photos/date",
            json!({"photo_ids": [own_1, own_1], "created_at": target + 60}),
        )
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(ids(&response.json()), [own_1]);
    assert_eq!(created_at("own_1").await, target + 60);

    let response = alice
        .post(
            "/api/photos/date",
            json!({"photo_ids": [], "created_at": target}),
        )
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(response.json(), json!([]));
}

#[sqlx::test]
async fn test_update_photos_date_rejects_bad_requests(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let data = Dataset::create(server.pool()).await;
    let alice = server.login("alice").await;
    let own_1 = data.id("own_1");
    let before = server.pool().get_photo(own_1).await.unwrap().unwrap();
    let now = OffsetDateTime::now_utc().unix_timestamp();

    let cases = [
        (json!({"photo_ids": [own_1]}), "no date"),
        (json!({"created_at": 1_600_000_000}), "no ids"),
        (
            json!({"photo_ids": [own_1], "created_at": "yesterday"}),
            "text date",
        ),
        (
            json!({"photo_ids": [own_1], "created_at": 1.5}),
            "fractional date",
        ),
        (
            json!({"photo_ids": "own_1", "created_at": 1_600_000_000}),
            "ids not a list",
        ),
        (
            json!({"photo_ids": [own_1], "created_at": now + 3 * 86_400}),
            "future",
        ),
        (
            json!({"photo_ids": [own_1], "created_at": -9_000_000_000_i64}),
            "before photography",
        ),
        (
            json!({"photo_ids": [own_1], "created_at": i64::MAX}),
            "overflow",
        ),
        (
            json!({"photo_ids": vec![1; 1001], "created_at": 1_600_000_000}),
            "too many ids",
        ),
        (json!([own_1]), "not an object"),
    ];
    for (body, why) in cases {
        let response = alice.post("/api/photos/date", body).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{why}");
    }
    let empty = alice
        .request(Method::POST, "/api/photos/date", &[], None)
        .await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST, "no body");

    let after = server.pool().get_photo(own_1).await.unwrap().unwrap();
    assert_eq!(after, before);
}
