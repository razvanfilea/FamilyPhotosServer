use crate::http::AppStateRef;
use crate::http::api::links::owner_name;
use crate::http::context::PhotoListContext;
use crate::http::error::HttpResult;
use crate::http::page_context::{PageContext, ViewerLink};
use crate::http::pages::grid::{GridView, build_grid_view};
use crate::http::pages::not_found;
use crate::http::pages::upload::MAX_FILE_SIZE;
use crate::http::prefs::Prefs;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::utils::AuthSession;
use crate::http::views::{DateStyle, format_date, plural};
use crate::model::folder_permission::LinkToken;
use crate::repo::FolderPermissionsRepo;
use askama::Template;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::response::Response;

#[derive(Template)]
#[template(path = "sharing/link_page.html")]
struct LinkPageTemplate {
    ctx: PageContext,
    folder_name: String,
    owner_name: Option<String>,
    count_label: String,
    expiry_label: Option<String>,
    /// Where guests' photos go, for a link that can upload
    upload_url: Option<String>,
    max_file_size: u64,
    grid: GridView,
}

/// The page of a link share, for anyone with the link. Unknown, removed and expired links are the
/// same 404 as any missing page.
pub async fn link_page(
    State(state): State<AppStateRef>,
    auth: AuthSession,
    prefs: Prefs,
    Path(token): Path<String>,
    uri: Uri,
) -> HttpResult<Response> {
    let Ok(token) = token.parse::<LinkToken>() else {
        return Ok(not_found(auth, prefs).await);
    };
    let Some(link) = state.read_pool.get_link(token).await? else {
        return Ok(not_found(auth, prefs).await);
    };

    let context = PhotoListContext::Link(token);
    let grid = build_grid_view(state, "", &context, &prefs).await?;

    let mut ctx = PageContext::guest(prefs);
    // Only this link's photos open here, whatever `ctx=` says
    ctx.viewer = ViewerLink {
        photo_id: ViewerLink::from_query(uri.query().unwrap_or_default()).photo_id,
        context_key: None,
    };

    LinkPageTemplate {
        ctx: ctx.viewer_context(&context),
        owner_name: owner_name(state, &link).await,
        folder_name: link.folder_name,
        count_label: plural(grid.total, "photo"),
        expiry_label: link
            .expires_at
            .map(|expires_at| format!("Until {}", format_date(expires_at, DateStyle::Day))),
        upload_url: link.can_upload.then(|| format!("/api/s/{token}/upload")),
        max_file_size: MAX_FILE_SIZE,
        grid,
    }
    .try_into_response()
}
