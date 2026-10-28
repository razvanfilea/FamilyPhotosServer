use crate::http::page_context::{PageContext, ViewerLink};
use crate::http::prefs::Prefs;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::utils::AuthSession;
use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(Template)]
#[template(path = "errors/404.html")]
struct NotFoundTemplate {
    ctx: PageContext,
}

#[derive(Template)]
#[template(path = "errors/404_minimal.html")]
struct NotFoundMinimalTemplate;

pub fn not_found_page(mut ctx: PageContext) -> Response {
    ctx.viewer = ViewerLink::default();
    (
        StatusCode::NOT_FOUND,
        NotFoundTemplate { ctx }.into_response(),
    )
        .into_response()
}

pub async fn not_found(auth: AuthSession, prefs: Prefs) -> Response {
    match auth.user().await {
        Some(user) => not_found_page(PageContext::new(&user, prefs)),
        None => (
            StatusCode::NOT_FOUND,
            NotFoundMinimalTemplate.into_response(),
        )
            .into_response(),
    }
}
