use crate::http::AppStateRef;
use crate::http::auth::AuthenticatedUser;
use crate::http::context::{ContextQuery, PhotoListContext, is_valid_month};
use crate::http::error::{HttpError, HttpResult};
use crate::http::prefs::Prefs;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::views::{DateStyle, PhotoTileView, format_bytes, format_date, plural};
use crate::model::photo::Photo;
use crate::repo::{ContextPhoto, ContextRepo};
use askama::Template;
use axum::extract::{Query, State};
use axum::response::Response;
use serde::Deserialize;
use time::{Date, Month, OffsetDateTime, Time};

pub const PAGE_SIZE: i64 = 200;

const TRASH_RETENTION_DAYS: i64 = 30;

const TRASH_WARNING_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileView {
    pub photo: PhotoTileView,
    pub index: i64,
    pub badge: String,
    pub badge_kind: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionView {
    pub month: Option<String>,
    pub label: String,
    pub label_with_year: String,
    pub count: i64,
    /// First photo of the section in context order, 0 for flat contexts
    pub cover_photo_id: i64,
    pub start_index: i64,
    pub tiles: Vec<TileView>,
}

impl SectionView {
    pub fn next_offset(&self) -> Option<i64> {
        let loaded = self.tiles.len() as i64;
        (loaded > 0 && loaded < self.count).then_some(loaded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridView {
    pub context_key: String,
    pub flat: bool,
    pub zoom: u8,
    pub sections: Vec<SectionView>,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub error: bool,
}

fn tile_badge(ctx: &PhotoListContext, photo: &Photo, now: OffsetDateTime) -> Option<Badge> {
    match ctx {
        PhotoListContext::Trash => {
            let days_left = (TRASH_RETENTION_DAYS - (now - photo.trashed_on?).whole_days()).max(0);
            Some(Badge {
                text: plural(days_left, "day"),
                error: days_left <= TRASH_WARNING_DAYS,
            })
        }
        PhotoListContext::LargeFiles => Some(Badge {
            text: format_bytes(photo.file_size),
            error: false,
        }),
        _ => None,
    }
}

fn build_tiles(
    ctx: &PhotoListContext,
    photos: &[ContextPhoto],
    first_index: i64,
    now: OffsetDateTime,
) -> Vec<TileView> {
    photos
        .iter()
        .zip(first_index..)
        .map(|(context_photo, index)| {
            let badge = tile_badge(ctx, &context_photo.photo, now);
            TileView {
                photo: PhotoTileView::from_photo(&context_photo.photo, context_photo.deletable),
                index,
                badge_kind: if badge.as_ref().is_some_and(|badge| badge.error) {
                    "error"
                } else {
                    ""
                },
                badge: badge.map(|badge| badge.text).unwrap_or_default(),
            }
        })
        .collect()
}

fn month_start(month: &str) -> Option<OffsetDateTime> {
    let (year, month) = month.split_once('-')?;
    let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
    let date = Date::from_calendar_date(year.parse().ok()?, month, 1).ok()?;
    Some(date.with_time(Time::MIDNIGHT).assume_utc())
}

fn month_labels(month: &str) -> (String, String) {
    match month_start(month) {
        Some(date) => (
            format_date(date, DateStyle::MonthHeader),
            format_date(date, DateStyle::MonthWithYear),
        ),
        None => (month.to_string(), month.to_string()),
    }
}

/// into reserved heights, and the first [`PAGE_SIZE`] tiles. The user must be allowed to see `ctx`
/// (checked here, a missing folder is a 404).
pub async fn build_grid_view(
    state: AppStateRef,
    user_id: &str,
    ctx: &PhotoListContext,
    prefs: &Prefs,
) -> HttpResult<GridView> {
    ctx.authorize(user_id, &state.read_pool).await?;

    // One transaction, so the counts and the photos come from the same snapshot
    let mut tx = state.read_pool.begin().await?;
    let flat = !ctx.is_month_sectioned();

    let summaries = if flat {
        let count = tx.context_count(user_id, ctx).await?;
        vec![(None, count, 0)]
    } else {
        tx.context_month_summaries(user_id, ctx)
            .await?
            .into_iter()
            .map(|summary| (Some(summary.month), summary.count, summary.cover_photo_id))
            .collect()
    };
    let total: i64 = summaries.iter().map(|(_, count, _)| count).sum();

    let inline = tx
        .context_slice(user_id, ctx, 0, PAGE_SIZE.min(total))
        .await?;
    let now = OffsetDateTime::now_utc();

    let mut sections = Vec::with_capacity(summaries.len());
    let mut start_index = 0;
    for (month, count, cover_photo_id) in summaries {
        if count == 0 {
            continue;
        }

        let (label, label_with_year) = month.as_deref().map(month_labels).unwrap_or_default();
        let first = (start_index as usize).min(inline.len());
        let last = ((start_index + count) as usize).min(inline.len());

        sections.push(SectionView {
            month,
            label,
            label_with_year,
            count,
            cover_photo_id,
            start_index,
            tiles: build_tiles(ctx, &inline[first..last], start_index, now),
        });
        start_index += count;
    }

    Ok(GridView {
        context_key: ctx.key(),
        flat,
        zoom: prefs.zoom,
        sections,
        total,
    })
}

#[derive(Template)]
#[template(path = "grid/month_page.html")]
struct MonthPageTemplate {
    tiles: Vec<TileView>,
    next_offset: Option<i64>,
}

#[derive(Deserialize)]
pub struct MonthPageQuery {
    month: Option<String>,
    #[serde(default)]
    offset: i64,
}

pub async fn month_page(
    State(state): State<AppStateRef>,
    AuthenticatedUser(user): AuthenticatedUser,
    ContextQuery(ctx): ContextQuery,
    Query(query): Query<MonthPageQuery>,
) -> HttpResult<Response> {
    if query.offset < 0 {
        return Err(HttpError::BadRequest("Invalid offset".to_string()));
    }

    let month = if ctx.is_month_sectioned() {
        let month = query
            .month
            .filter(|month| is_valid_month(month))
            .ok_or_else(|| HttpError::BadRequest("Invalid month".to_string()))?;
        Some(month)
    } else {
        None
    };

    let mut tx = state.read_pool.begin().await?;

    // The section's first index and size are recomputed here, never taken from the client
    let (start_index, count) = match month.as_deref() {
        Some(month) => {
            let mut start_index = 0;
            let mut count = 0;
            for summary in tx.context_month_summaries(&user.id, &ctx).await? {
                if summary.month == month {
                    count = summary.count;
                    break;
                }
                start_index += summary.count;
            }
            (start_index, count)
        }
        None => (0, tx.context_count(&user.id, &ctx).await?),
    };

    let photos = tx
        .context_month_page(&user.id, &ctx, month.as_deref(), query.offset, PAGE_SIZE)
        .await?;
    let loaded_until = query.offset + photos.len() as i64;

    MonthPageTemplate {
        tiles: build_tiles(
            &ctx,
            &photos,
            start_index + query.offset,
            OffsetDateTime::now_utc(),
        ),
        next_offset: (loaded_until < count && !photos.is_empty()).then_some(loaded_until),
    }
    .try_into_response()
}

struct MonthPickerRow {
    month: String,
    label_with_year: String,
    count_label: String,
    cover_photo_id: i64,
}

#[derive(Template)]
#[template(path = "grid/month_picker.html")]
struct MonthPickerTemplate {
    rows: Vec<MonthPickerRow>,
}

pub async fn month_picker(
    State(state): State<AppStateRef>,
    AuthenticatedUser(user): AuthenticatedUser,
    ContextQuery(ctx): ContextQuery,
) -> HttpResult<Response> {
    if !ctx.is_month_sectioned() {
        return Err(HttpError::BadRequest("This list has no months".to_string()));
    }

    let rows = state
        .read_pool
        .context_month_summaries(&user.id, &ctx)
        .await?
        .into_iter()
        .map(|summary| MonthPickerRow {
            label_with_year: month_labels(&summary.month).1,
            month: summary.month,
            count_label: plural(summary.count, "photo"),
            cover_photo_id: summary.cover_photo_id,
        })
        .collect();

    MonthPickerTemplate { rows }.try_into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::api::tests::TestServer;
    use crate::model::photo_filter::PhotoFilter;
    use crate::repo::PhotosTransactionRepo;
    use crate::repo::tests::{create_test_folder, photo};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use sqlx::SqlitePool;
    use time::Duration;
    use time::macros::datetime;

    async fn insert_photos(
        pool: &SqlitePool,
        times: &[OffsetDateTime],
        folder_id: Option<i64>,
    ) -> Vec<i64> {
        let mut tx = pool.begin().await.unwrap();
        let mut ids = Vec::new();
        for (i, time) in times.iter().enumerate() {
            let photo = Photo {
                folder_id,
                created_at: *time,
                ..photo(Some("alice"), &format!("photo-{i}.jpg"))
            };
            ids.push(tx.insert_photo(&photo).await.unwrap().id);
        }
        tx.commit().await.unwrap();
        ids
    }

    fn timeline() -> PhotoListContext {
        PhotoListContext::Timeline(PhotoFilter::All)
    }

    fn sample_times() -> Vec<OffsetDateTime> {
        vec![
            datetime!(2024-06-08 14:03:29 UTC),
            datetime!(2024-06-08 14:03:29 UTC),
            datetime!(2024-06-01 09:00:00 UTC),
            datetime!(2024-05-31 23:59:59 UTC),
            datetime!(2022-12-25 12:00:00 UTC),
            datetime!(2022-12-24 12:00:00 UTC),
        ]
    }

    #[sqlx::test]
    async fn test_build_grid_view_indices_and_inline_tiles(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let ids = insert_photos(server.pool(), &sample_times(), None).await;

        let grid = build_grid_view(server.state, "alice", &timeline(), &Prefs::default())
            .await
            .unwrap();

        assert_eq!(grid.context_key, "timeline:all");
        assert!(!grid.flat);
        assert_eq!(grid.zoom, 1);
        assert_eq!(grid.total, 6);

        let months: Vec<_> = grid
            .sections
            .iter()
            .map(|s| (s.month.as_deref().unwrap(), s.count, s.start_index))
            .collect();
        assert_eq!(
            months,
            [("2024-06", 3, 0), ("2024-05", 1, 3), ("2022-12", 2, 4)]
        );

        assert_eq!(grid.sections[2].label, "December 2022");
        assert_eq!(grid.sections[2].label_with_year, "December 2022");
        assert_eq!(grid.sections[0].label_with_year, "June 2024");

        let tiles: Vec<_> = grid
            .sections
            .iter()
            .flat_map(|s| s.tiles.iter().map(|t| (t.index, t.photo.id)))
            .collect();
        assert_eq!(
            tiles.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            (0..6).collect::<Vec<_>>()
        );
        assert_eq!(tiles[0].1, ids[1]);
        assert_eq!(tiles[1].1, ids[0]);
        assert_eq!(tiles[2].1, ids[2]);
        assert_eq!(grid.sections[0].cover_photo_id, ids[1]);
        assert!(grid.sections.iter().all(|s| s.next_offset().is_none()));
    }

    #[sqlx::test]
    async fn test_build_grid_view_renders_only_the_first_page(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let mut times: Vec<_> = (0..250)
            .map(|i| datetime!(2024-06-30 00:00:00 UTC) - Duration::minutes(i))
            .collect();
        times.extend([
            datetime!(2024-05-03 10:00:00 UTC),
            datetime!(2024-05-02 10:00:00 UTC),
            datetime!(2024-05-01 10:00:00 UTC),
        ]);
        insert_photos(server.pool(), &times, None).await;

        let grid = build_grid_view(server.state, "alice", &timeline(), &Prefs::default())
            .await
            .unwrap();

        assert_eq!(grid.total, 253);
        assert_eq!(grid.sections[0].tiles.len(), 200);
        assert_eq!(grid.sections[0].next_offset(), Some(200));
        assert_eq!(grid.sections[1].start_index, 250);
        assert!(grid.sections[1].tiles.is_empty());
        assert_eq!(grid.sections[1].next_offset(), None);
    }

    #[sqlx::test]
    async fn test_build_grid_view_splits_the_inline_page_between_sections(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let mut times: Vec<_> = (0..150)
            .map(|i| datetime!(2024-06-30 00:00:00 UTC) - Duration::minutes(i))
            .collect();
        times.extend((0..100).map(|i| datetime!(2024-05-30 00:00:00 UTC) - Duration::minutes(i)));
        insert_photos(server.pool(), &times, None).await;

        let grid = build_grid_view(server.state, "alice", &timeline(), &Prefs::default())
            .await
            .unwrap();

        assert_eq!(grid.sections[0].tiles.len(), 150);
        assert_eq!(grid.sections[0].next_offset(), None);
        assert_eq!(grid.sections[1].tiles.len(), 50);
        assert_eq!(grid.sections[1].tiles[0].index, 150);
        assert_eq!(grid.sections[1].next_offset(), Some(50));
    }

    #[sqlx::test]
    async fn test_build_grid_view_flat_and_empty(pool: SqlitePool) {
        let server = TestServer::new(pool).await;

        let grid = build_grid_view(server.state, "alice", &timeline(), &Prefs::default())
            .await
            .unwrap();
        assert_eq!(grid.total, 0);
        assert!(grid.sections.is_empty());

        let grid = build_grid_view(
            server.state,
            "alice",
            &PhotoListContext::LargeFiles,
            &Prefs::default(),
        )
        .await
        .unwrap();
        assert!(grid.flat);
        assert_eq!(grid.total, 0);
        assert!(grid.sections.is_empty());
    }

    #[sqlx::test]
    async fn test_build_grid_view_is_flat_for_trash(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let photo = Photo {
            created_at: datetime!(2024-06-08 14:00:00 UTC),
            trashed_on: Some(OffsetDateTime::now_utc() - Duration::days(26)),
            ..photo(Some("alice"), "trashed.jpg")
        };
        let mut tx = server.state.write_pool.begin().await.unwrap();
        tx.insert_photo(&photo).await.unwrap();
        tx.commit().await.unwrap();

        let grid = build_grid_view(
            server.state,
            "alice",
            &PhotoListContext::Trash,
            &Prefs::default(),
        )
        .await
        .unwrap();

        assert!(grid.flat);
        assert_eq!(grid.sections.len(), 1);
        assert_eq!(grid.sections[0].month, None);
        assert_eq!(grid.sections[0].count, 1);
        let tile = &grid.sections[0].tiles[0];
        assert_eq!(tile.badge, "4 days");
        assert_eq!(tile.badge_kind, "error");
    }

    #[sqlx::test]
    async fn test_build_grid_view_unknown_folder_is_not_found(pool: SqlitePool) {
        let app = TestApp::new(pool).await;

        let result = build_grid_view(
            app.state,
            "alice",
            &PhotoListContext::Folder(999),
            &Prefs::default(),
        )
        .await;
        assert!(matches!(result, Err(HttpError::NotFound)));
    }

    #[test]
    fn test_tile_badge() {
        let now = datetime!(2024-07-01 12:00:00 UTC);
        let photo = |trashed_on, file_size| Photo {
            id: 1,
            user_id: None,
            name: "a.jpg".to_string(),
            created_at: now,
            file_size,
            folder_id: None,
            thumb_hash: None,
            trashed_on,
        };

        let days_left = |days_ago: i64| {
            tile_badge(
                &PhotoListContext::Trash,
                &photo(Some(now - Duration::days(days_ago)), 1),
                now,
            )
            .unwrap()
        };
        assert_eq!(
            days_left(0),
            Badge {
                text: "30 days".into(),
                error: false
            }
        );
        assert_eq!(
            days_left(22),
            Badge {
                text: "8 days".into(),
                error: false
            }
        );
        assert_eq!(
            days_left(23),
            Badge {
                text: "7 days".into(),
                error: true
            }
        );
        assert_eq!(
            days_left(29),
            Badge {
                text: "1 day".into(),
                error: true
            }
        );
        assert_eq!(
            days_left(45),
            Badge {
                text: "0 days".into(),
                error: true
            }
        );

        assert_eq!(
            tile_badge(
                &PhotoListContext::LargeFiles,
                &photo(None, 1_258_291 * 100),
                now
            ),
            Some(Badge {
                text: "120 MB".into(),
                error: false
            })
        );
        assert_eq!(tile_badge(&timeline(), &photo(None, 1), now), None);
        assert_eq!(
            tile_badge(&PhotoListContext::Trash, &photo(None, 1), now),
            None
        );
    }

    #[test]
    fn test_month_labels() {
        let (label, with_year) = month_labels("2022-03");
        assert_eq!(label, "March 2022");
        assert_eq!(with_year, "March 2022");
        let (label, _) = month_labels(&format!("{}-03", OffsetDateTime::now_utc().year()));
        assert_eq!(label, "March");
        assert_eq!(
            month_labels("garbage"),
            ("garbage".into(), "garbage".into())
        );
        assert_eq!(month_labels("2024-13").0, "2024-13");
    }

    #[sqlx::test]
    async fn test_month_fragment_pages_and_indices(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let times: Vec<_> = (0..250)
            .map(|i| datetime!(2024-06-30 00:00:00 UTC) - Duration::minutes(i))
            .chain([datetime!(2024-05-03 10:00:00 UTC)])
            .collect();
        insert_photos(server.pool(), &times, None).await;
        let alice = server.login("alice").await;

        let body = alice
            .get("/ui/grid/month?ctx=timeline:all&month=2024-06&offset=0")
            .await
            .assert_status(StatusCode::OK)
            .text();
        assert_eq!(body.matches(r#"data-testid="photo-tile""#).count(), 200);
        assert!(body.contains(r#"data-index="0""#));
        assert!(body.contains(r#"data-index="199""#));
        assert!(body.contains(r#"<div class="month__more" data-next-offset="200"></div>"#));

        let body = alice
            .get("/ui/grid/month?ctx=timeline:all&month=2024-06&offset=200")
            .await
            .text();
        assert_eq!(body.matches(r#"data-testid="photo-tile""#).count(), 50);
        assert!(body.contains(r#"data-index="200""#));
        assert!(body.contains(r#"data-index="249""#));
        assert!(!body.contains("month__more"));

        let body = alice
            .get("/ui/grid/month?ctx=timeline:all&month=2024-05&offset=0&start_index=7")
            .await
            .text();
        assert_eq!(body.matches(r#"data-testid="photo-tile""#).count(), 1);
        assert!(body.contains(r#"data-index="250""#));

        let body = alice
            .get("/ui/grid/month?ctx=timeline:all&month=1999-01")
            .await
            .assert_status(StatusCode::OK)
            .text();
        assert!(!body.contains("photo-tile"));
    }

    #[sqlx::test]
    async fn test_month_fragment_rejects_bad_input(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let alice = server.login("alice").await;

        for uri in [
            "/ui/grid/month?ctx=timeline:all&month=2024-6",
            "/ui/grid/month?ctx=timeline:all&month=2024-06-01",
            "/ui/grid/month?ctx=timeline:all",
            "/ui/grid/month?ctx=timeline:all&month=2024-06&offset=-1",
            "/ui/grid/month?ctx=nonsense&month=2024-06",
            "/ui/grid/month",
            "/ui/grid/month-picker?ctx=trash",
        ] {
            alice.get(uri).await.assert_status(StatusCode::BAD_REQUEST);
        }
    }

    #[sqlx::test]
    async fn test_fragments_check_access(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let folder_id = create_test_folder(&server.state.write_pool, Some("alice"), "Private")
            .await
            .id;
        insert_photos(
            server.pool(),
            &[datetime!(2024-06-08 14:00:00 UTC)],
            Some(folder_id),
        )
        .await;
        let alice = server.login("alice").await;
        let bob = server.login("bob").await;

        let uri = format!("/ui/grid/month?ctx=folder:{folder_id}&month=2024-06");
        let body = alice.get(&uri).await.assert_status(StatusCode::OK).text();
        assert_eq!(body.matches(r#"data-testid="photo-tile""#).count(), 1);

        bob.get(&uri).await.assert_status(StatusCode::NOT_FOUND);
        bob.get(&format!("/ui/grid/month-picker?ctx=folder:{folder_id}"))
            .await
            .assert_status(StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn test_fragments_redirect_to_login_when_logged_out(pool: SqlitePool) {
        let server = TestServer::new(pool).await;

        for uri in [
            "/ui/grid/month?ctx=timeline:all&month=2024-06",
            "/ui/grid/month-picker?ctx=timeline:all",
        ] {
            let request = Request::get(uri)
                .header("hx-current-url", "http://localhost:8080/?filter=family")
                .body(Body::empty())
                .unwrap();
            let response = server.anonymous().send(request).await;
            assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(
                response.headers["hx-redirect"],
                "/login?next=%2F%3Ffilter%3Dfamily"
            );
        }
    }

    #[sqlx::test]
    async fn test_month_picker_lists_every_month(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let ids = insert_photos(server.pool(), &sample_times(), None).await;
        let alice = server.login("alice").await;

        let body = alice
            .get("/ui/grid/month-picker?ctx=timeline:all")
            .await
            .assert_status(StatusCode::OK)
            .text();
        assert!(body.contains("Select a Month"));
        assert_eq!(body.matches(r#"data-testid="month-picker-row""#).count(), 3);
        assert!(body.contains(r#"data-month="2024-06""#));
        assert!(body.contains("June 2024"));
        assert!(body.contains("3 photos"));
        assert!(body.contains("1 photo<"));
        assert!(body.contains(&format!("/api/preview/{}", ids[1])));
        let june = body.find("2024-06").unwrap();
        let december = body.find("2022-12").unwrap();
        assert!(june < december, "newest month first");
    }
}
