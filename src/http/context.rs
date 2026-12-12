use crate::http::AppStateRef;
use crate::http::auth::AuthenticatedUser;
use crate::http::error::{HttpError, HttpResult};
use crate::http::utils::AuthSession;
use crate::model::folder_permission::LinkToken;
use crate::model::photo_filter::PhotoFilter;
use crate::model::user::User;
use crate::repo::{FolderPermissionsRepo, FoldersRepo};
use axum::extract::{FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use sqlx::SqliteExecutor;
use std::fmt;
use std::str::FromStr;

pub const MIN_MEMORIES_YEARS_AGO: u32 = 1;
pub const MAX_MEMORIES_YEARS_AGO: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoListContext {
    Timeline(PhotoFilter),
    Folder(i64),
    Favorites,
    Trash,
    LargeFiles,
    Memories {
        years_ago: u32,
        filter: PhotoFilter,
    },
    /// The folder of a link share, for anyone with the link
    Link(LinkToken),
}

impl PhotoListContext {
    pub fn key(&self) -> String {
        self.to_string()
    }

    /// Where the photos of this context are served from: guests of a link only reach its own routes.
    /// The same rule is `mediaBase` in assets/js/core/media.js.
    pub fn media_base(&self) -> String {
        match self {
            PhotoListContext::Link(token) => format!("/api/s/{token}"),
            _ => "/api".to_string(),
        }
    }

    /// Guests of a link see the photos, nothing about who they belong to, and can't select them
    pub fn is_link(&self) -> bool {
        matches!(self, PhotoListContext::Link(_))
    }

    pub fn is_month_sectioned(&self) -> bool {
        matches!(
            self,
            PhotoListContext::Timeline(_)
                | PhotoListContext::Folder(_)
                | PhotoListContext::Favorites
                | PhotoListContext::Link(_)
        )
    }

    pub async fn authorize<'c, E>(&self, user_id: &str, executor: E) -> HttpResult<()>
    where
        E: SqliteExecutor<'c>,
    {
        match *self {
            PhotoListContext::Folder(folder_id) => {
                executor
                    .get_accessible_folder(user_id, folder_id)
                    .await?
                    .ok_or(HttpError::NotFound)?;
            }
            PhotoListContext::Link(token) => {
                executor.get_link(token).await?.ok_or(HttpError::NotFound)?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl fmt::Display for PhotoListContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PhotoListContext::Timeline(filter) => write!(f, "timeline:{filter}"),
            PhotoListContext::Folder(id) => write!(f, "folder:{id}"),
            PhotoListContext::Favorites => f.write_str("favorites"),
            PhotoListContext::Trash => f.write_str("trash"),
            PhotoListContext::LargeFiles => f.write_str("large-files"),
            PhotoListContext::Memories {
                years_ago,
                filter: PhotoFilter::All,
            } => write!(f, "memories:{years_ago}"),
            PhotoListContext::Memories { years_ago, filter } => {
                write!(f, "memories:{years_ago}:{filter}")
            }
            PhotoListContext::Link(token) => write!(f, "link:{token}"),
        }
    }
}

impl FromStr for PhotoListContext {
    type Err = HttpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || HttpError::BadRequest(format!("Invalid context: {s}"));

        let mut parts = s.split(':');
        let kind = parts.next().unwrap_or_default();
        let arg = parts.next();
        let extra = parts.next();
        if parts.next().is_some() {
            return Err(invalid());
        }

        let context = match (kind, arg, extra) {
            ("timeline", Some(filter), None) => {
                PhotoListContext::Timeline(filter.parse().map_err(|_| invalid())?)
            }
            ("folder", Some(id), None) => {
                PhotoListContext::Folder(id.parse().map_err(|_| invalid())?)
            }
            ("favorites", None, None) => PhotoListContext::Favorites,
            ("trash", None, None) => PhotoListContext::Trash,
            ("large-files", None, None) => PhotoListContext::LargeFiles,
            ("memories", Some(years_ago), filter) => {
                let years_ago: u32 = years_ago.parse().map_err(|_| invalid())?;
                if !(MIN_MEMORIES_YEARS_AGO..=MAX_MEMORIES_YEARS_AGO).contains(&years_ago) {
                    return Err(invalid());
                }
                let filter = match filter {
                    Some(filter) => filter.parse().map_err(|_| invalid())?,
                    None => PhotoFilter::All,
                };
                PhotoListContext::Memories { years_ago, filter }
            }
            ("link", Some(token), None) => {
                PhotoListContext::Link(token.parse().map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        };

        Ok(context)
    }
}

pub fn is_valid_month(month: &str) -> bool {
    let bytes = month.as_bytes();
    bytes.len() == 7
        && bytes[4] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || b.is_ascii_digit())
}

#[derive(Deserialize)]
struct ContextParam {
    ctx: String,
}

/// The `ctx` query parameter, checked against who asks. Only `link:` contexts can be read without
/// a session: their user is `None`.
pub struct ContextQuery(pub PhotoListContext, pub Option<User>);

impl ContextQuery {
    /// The id the context queries use: nobody's for a guest
    pub fn user_id(&self) -> &str {
        self.1.as_ref().map_or("", |user| user.id.as_str())
    }
}

impl FromRequestParts<AppStateRef> for ContextQuery {
    type Rejection = HttpError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppStateRef,
    ) -> Result<Self, Self::Rejection> {
        let Query(param) = Query::<ContextParam>::from_request_parts(parts, state)
            .await
            .map_err(|_| HttpError::BadRequest("Missing context".to_string()))?;
        let context: PhotoListContext = param.ctx.parse()?;

        let user = match AuthenticatedUser::from_request_parts(parts, state).await {
            Ok(AuthenticatedUser(user)) => Some(user),
            Err(_) if matches!(context, PhotoListContext::Link(_)) => None,
            Err(e) => return Err(e),
        };
        let user_id = user.as_ref().map_or("", |user| user.id.as_str());
        context.authorize(user_id, &state.read_pool).await?;

        Ok(ContextQuery(context, user))
    }
}

/// Whether a request names a `link:` context, which guests may read: the login middlewares of the
/// routes taking a [`ContextQuery`] let these through, and the extractor checks the link.
pub fn has_link_context(query: Option<&str>) -> bool {
    form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .any(|(key, value)| key == "ctx" && value.starts_with("link:"))
}

/// The login middleware of the `/api` routes taking a [`ContextQuery`]
pub async fn require_login_unless_link(
    auth: AuthSession,
    request: Request,
    next: Next,
) -> Response {
    if has_link_context(request.uri().query()) || auth.user().await.is_some() {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_key_round_trip() {
        let contexts = [
            PhotoListContext::Timeline(PhotoFilter::All),
            PhotoListContext::Timeline(PhotoFilter::Personal),
            PhotoListContext::Timeline(PhotoFilter::Family),
            PhotoListContext::Timeline(PhotoFilter::Shared),
            PhotoListContext::Folder(12),
            PhotoListContext::Favorites,
            PhotoListContext::Trash,
            PhotoListContext::LargeFiles,
            PhotoListContext::Memories {
                years_ago: 3,
                filter: PhotoFilter::All,
            },
            PhotoListContext::Memories {
                years_ago: 10,
                filter: PhotoFilter::Family,
            },
            PhotoListContext::Link("0123456789abcdef0123456789abcdef".parse().unwrap()),
        ];

        for context in contexts {
            assert_eq!(context.key().parse::<PhotoListContext>().unwrap(), context);
        }

        assert_eq!(PhotoListContext::Folder(12).key(), "folder:12");
        assert_eq!(
            PhotoListContext::Memories {
                years_ago: 3,
                filter: PhotoFilter::All
            }
            .key(),
            "memories:3"
        );
        assert_eq!(PhotoListContext::LargeFiles.key(), "large-files");
    }

    #[test]
    fn test_invalid_keys() {
        for key in [
            "",
            "timeline",
            "timeline:",
            "timeline:everything",
            "timeline:all:x",
            "folder",
            "folder:abc",
            "favorites:1",
            "trash:",
            "memories",
            "memories:0",
            "memories:11",
            "memories:-1",
            "memories:3:nope",
            "memories:3:all:x",
            "link",
            "link:",
            "link:0123456789ABCDEF0123456789ABCDEF",
            "link:0123456789abcdef",
            "link:0123456789abcdef0123456789abcdef:x",
            "unknown",
        ] {
            assert!(
                matches!(
                    key.parse::<PhotoListContext>(),
                    Err(HttpError::BadRequest(_))
                ),
                "{key} should be invalid"
            );
        }
    }

    #[test]
    fn test_has_link_context() {
        for (query, expected) in [
            (None, false),
            (Some(""), false),
            (Some("ctx=folder:1"), false),
            (Some("ctx=link:abc"), true),
            (Some("month=2024-01&ctx=link%3Aabc"), true),
            (Some("ctxx=link:abc"), false),
            (Some("ctx=timeline:all&link=link:abc"), false),
        ] {
            assert_eq!(has_link_context(query), expected, "{query:?}");
        }
    }

    #[test]
    fn test_is_valid_month() {
        for (month, valid) in [
            ("2024-06", true),
            ("1999-12", true),
            ("2024-6", false),
            ("2024/06", false),
            ("24-06", false),
            ("2024-06-01", false),
            ("abcd-ef", false),
            ("", false),
            ("2024-0a", false),
        ] {
            assert_eq!(is_valid_month(month), valid, "{month}");
        }
    }

    #[test]
    fn test_is_month_sectioned() {
        let memories = PhotoListContext::Memories {
            years_ago: 1,
            filter: PhotoFilter::All,
        };
        for (context, sectioned) in [
            (PhotoListContext::Timeline(PhotoFilter::Shared), true),
            (PhotoListContext::Folder(1), true),
            (PhotoListContext::Favorites, true),
            (
                PhotoListContext::Link("0123456789abcdef0123456789abcdef".parse().unwrap()),
                true,
            ),
            (PhotoListContext::Trash, false),
            (PhotoListContext::LargeFiles, false),
            (memories, false),
        ] {
            assert_eq!(context.is_month_sectioned(), sectioned, "{}", context.key());
        }
    }
}
