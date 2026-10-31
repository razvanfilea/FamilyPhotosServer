use crate::http::AppStateRef;
use crate::http::api::users::change_password_for;
use crate::http::auth::AuthenticatedUser;
use crate::http::error::{HttpError, HttpResult};
use crate::http::fragments::{ToastKind, toast_trigger};
use crate::http::page_context::{Nav, PageContext};
use crate::http::pages::folders::sort_label;
use crate::http::prefs::FolderSort;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::utils::AuthSession;
use askama::Template;
use axum::Form;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

const ZOOM_PREVIEW_COLUMNS: [u8; 4] = [3, 4, 5, 7];

struct ZoomOption {
    level: usize,
    columns: u8,
    checked: bool,
}

#[derive(Template)]
#[template(path = "settings/settings_page.html")]
struct SettingsTemplate {
    ctx: PageContext,
    filters: [(&'static str, &'static str); 4],
    folder_sorts: Vec<(&'static str, &'static str)>,
    zoom_options: Vec<ZoomOption>,
    version: &'static str,
}

pub async fn settings_page(ctx: PageContext) -> HttpResult<Response> {
    let folder_sorts = [
        FolderSort::NameAsc,
        FolderSort::NameDesc,
        FolderSort::DateDesc,
        FolderSort::CountDesc,
    ]
    .into_iter()
    .map(|sort| (sort.as_str(), sort_label(sort)))
    .collect();

    let zoom_options = ZOOM_PREVIEW_COLUMNS
        .into_iter()
        .enumerate()
        .map(|(level, columns)| ZoomOption {
            level,
            columns,
            checked: level == usize::from(ctx.prefs.zoom),
        })
        .collect();

    SettingsTemplate {
        zoom_options,
        ctx: ctx.nav(Nav::Utilities),
        filters: [
            ("all", "All"),
            ("personal", "Personal"),
            ("family", "Family"),
            ("shared", "Shared"),
        ],
        folder_sorts,
        version: env!("CARGO_PKG_VERSION"),
    }
    .try_into_response()
}

#[derive(Template)]
#[template(path = "settings/password_form.html")]
struct PasswordFormTemplate {
    error: Option<String>,
    field: &'static str,
}

#[derive(Deserialize)]
pub struct PasswordForm {
    current_password: String,
    new_password: String,
    confirm_password: String,
}

pub async fn change_password(
    auth: AuthSession,
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Form(form): Form<PasswordForm>,
) -> HttpResult<Response> {
    let result = if form.new_password != form.confirm_password {
        Err(HttpError::BadRequest(
            "The passwords don't match".to_string(),
        ))
    } else {
        change_password_for(
            state,
            &auth,
            &user,
            form.current_password,
            form.new_password,
        )
        .await
    };

    match result {
        Ok(()) => {
            let body = PasswordFormTemplate {
                error: None,
                field: "",
            }
            .try_into_response()?;
            Ok((toast_trigger("Password changed", ToastKind::Success), body).into_response())
        }
        Err(HttpError::BadRequest(message)) => {
            let field = if message.starts_with("The passwords") {
                "confirm_password"
            } else if message.starts_with("Current") {
                "current_password"
            } else {
                "new_password"
            };
            let body = PasswordFormTemplate {
                error: Some(message),
                field,
            }
            .try_into_response()?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, body).into_response())
        }
        Err(error) => Err(error),
    }
}
