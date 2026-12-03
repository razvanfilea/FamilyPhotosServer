use crate::utils::media::is_video;
use serde::Serialize;
use sqlx::{SqliteExecutor, query};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CountSize {
    pub count: i64,
    pub size: i64,
}

impl CountSize {
    fn add(&mut self, size: i64) {
        self.count += 1;
        self.size += size;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PhotoStatistics {
    pub family: CountSize,
    pub personal: CountSize,
    pub images: CountSize,
    pub videos: CountSize,
    pub total: CountSize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserStorage {
    pub user_id: String,
    pub display_name: String,
    pub count: i64,
    pub size: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StorageStatistics {
    pub family: CountSize,
    pub users: Vec<UserStorage>,
}

pub trait StatsRepo<'c>: SqliteExecutor<'c> {
    async fn photo_statistics(self, me: &str) -> sqlx::Result<PhotoStatistics> {
        let rows = query!(
            "select user_id, name, file_size from photos
            where (user_id is null or user_id = $1) and trashed_on is null",
            me
        )
        .fetch_all(self)
        .await?;

        let mut stats = PhotoStatistics::default();
        for row in rows {
            if row.user_id.is_none() {
                stats.family.add(row.file_size);
            } else {
                stats.personal.add(row.file_size);
            }

            if is_video(&row.name) {
                stats.videos.add(row.file_size);
            } else {
                stats.images.add(row.file_size);
            }

            stats.total.add(row.file_size);
        }

        Ok(stats)
    }

    async fn storage_statistics(self) -> sqlx::Result<StorageStatistics> {
        let rows = query!(
            r#"select s.user_id as "user_id?", u.name as "display_name?",
                s.count as "count!: i64", s.size as "size!: i64"
            from (
                select user_id, count(*) as count, coalesce(sum(file_size), 0) as size
                from photos not indexed
                where trashed_on is null
                group by user_id
            ) s
            left join users u on u.id = s.user_id"#
        )
        .fetch_all(self)
        .await?;

        let mut stats = StorageStatistics::default();
        for row in rows {
            match row.user_id {
                None => {
                    stats.family = CountSize {
                        count: row.count,
                        size: row.size,
                    }
                }
                Some(user_id) => stats.users.push(UserStorage {
                    display_name: row.display_name.unwrap_or_else(|| user_id.clone()),
                    user_id,
                    count: row.count,
                    size: row.size,
                }),
            }
        }
        stats
            .users
            .sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.user_id.cmp(&b.user_id)));

        Ok(stats)
    }
}

impl<'c, E> StatsRepo<'c> for E where E: SqliteExecutor<'c> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::photo::Photo;
    use crate::repo::FolderPermissionsRepo;
    use crate::repo::tests::{create_test_folder, insert_photo, insert_users, photo};
    use sqlx::SqlitePool;
    use time::OffsetDateTime;

    #[sqlx::test]
    async fn test_photo_statistics(pool: SqlitePool) -> sqlx::Result<()> {
        insert_users(&pool).await;
        assert_eq!(
            pool.photo_statistics("alice").await?,
            PhotoStatistics::default()
        );

        let bobs_folder = create_test_folder(&pool, Some("bob"), "shared").await;
        pool.create_share(bobs_folder.id, Some("alice"), true, true, None)
            .await?;

        let photos = [
            (Some("alice"), None, "a.jpg", 100, false),
            (Some("alice"), None, "b.MP4", 1000, false),
            (Some("alice"), None, "trashed.jpg", 5, true),
            (None, None, "family.heic", 200, false),
            (None, None, "family.mov", 2000, false),
            (None, None, "family_trashed.mov", 7, true),
            (Some("bob"), Some(bobs_folder.id), "bob.jpg", 9, false),
        ];
        for (user_id, folder_id, name, file_size, trashed) in photos {
            let photo = Photo {
                folder_id,
                file_size,
                trashed_on: trashed.then(OffsetDateTime::now_utc),
                ..photo(user_id, name)
            };
            insert_photo(&pool, photo).await;
        }

        let cs = |count, size| CountSize { count, size };
        assert_eq!(
            pool.photo_statistics("alice").await?,
            PhotoStatistics {
                personal: cs(2, 1100),
                family: cs(2, 2200),
                images: cs(2, 300),
                videos: cs(2, 3000),
                total: cs(4, 3300),
            }
        );
        let stats = pool.photo_statistics("bob").await?;
        assert_eq!((stats.personal, stats.family), (cs(1, 9), cs(2, 2200)));

        Ok(())
    }

    #[sqlx::test]
    async fn test_storage_statistics(pool: SqlitePool) -> sqlx::Result<()> {
        insert_users(&pool).await;
        assert_eq!(
            pool.storage_statistics().await?,
            StorageStatistics::default()
        );

        let bobs_folder = create_test_folder(&pool, Some("bob"), "shared").await;
        pool.create_share(bobs_folder.id, Some("alice"), true, true, None)
            .await?;

        let photos = [
            (Some("alice"), None, "a.jpg", 100, false),
            (Some("alice"), None, "b.mp4", 1000, false),
            (Some("alice"), None, "trashed.jpg", 5, true),
            (None, None, "family.heic", 200, false),
            (None, None, "family.mov", 2000, false),
            (None, None, "family_trashed.mov", 7, true),
            (
                Some("bob"),
                Some(bobs_folder.id),
                "bob_shared.jpg",
                9,
                false,
            ),
            (Some("bob"), None, "bob.jpg", 2000, false),
            (Some("carol"), None, "carol_trashed.jpg", 70, true),
        ];
        for (user_id, folder_id, name, file_size, trashed) in photos {
            let photo = Photo {
                folder_id,
                file_size,
                trashed_on: trashed.then(OffsetDateTime::now_utc),
                ..photo(user_id, name)
            };
            insert_photo(&pool, photo).await;
        }

        let user = |user_id: &str, display_name: &str, count, size| UserStorage {
            user_id: user_id.to_string(),
            display_name: display_name.to_string(),
            count,
            size,
        };
        assert_eq!(
            pool.storage_statistics().await?,
            StorageStatistics {
                family: CountSize {
                    count: 2,
                    size: 2200
                },
                users: vec![user("bob", "Bob", 2, 2009), user("alice", "Alice", 2, 1100),],
            }
        );

        Ok(())
    }
}
