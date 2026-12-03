use super::TestServer;
use crate::model::photo::Photo;
use crate::repo::FolderPermissionsRepo;
use crate::repo::tests::{create_test_folder, insert_photo, photo};
use axum::http::StatusCode;
use serde_json::json;
use sqlx::SqlitePool;
use time::OffsetDateTime;

#[sqlx::test]
async fn test_storage_statistics(pool: SqlitePool) {
    let server = TestServer::new(pool).await;
    let pool = server.pool();
    let bobs_folder = create_test_folder(pool, Some("bob"), "shared").await;
    pool.create_share(bobs_folder.id, Some("alice"), true, true, None)
        .await
        .unwrap();

    let photos = [
        (Some("alice"), None, "a.jpg", 100, false),
        (Some("alice"), None, "trashed.jpg", 5, true),
        (None, None, "family.jpg", 300, false),
        (Some("bob"), None, "private.jpg", 1000, false),
        (Some("bob"), Some(bobs_folder.id), "shared.jpg", 20, false),
    ];
    for (user_id, folder_id, name, file_size, trashed) in photos {
        let photo = Photo {
            folder_id,
            file_size,
            trashed_on: trashed.then(OffsetDateTime::now_utc),
            ..photo(user_id, name)
        };
        insert_photo(pool, photo).await;
    }

    let alice = server.login("alice").await;
    let mut body = alice
        .get("/api/stats")
        .await
        .assert_status(StatusCode::OK)
        .json();
    assert!(body["available"].is_u64(), "{body}");
    body.as_object_mut().unwrap().remove("available");
    assert_eq!(
        body,
        json!({
            "family": {"count": 1, "size": 300},
            "users": [
                {"user_id": "bob", "display_name": "Bob", "count": 2, "size": 1020},
                {"user_id": "alice", "display_name": "Alice", "count": 1, "size": 100},
            ],
        })
    );

    let anonymous = server.anonymous();
    anonymous
        .get("/api/stats")
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
}
