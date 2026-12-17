use crate::http::AppStateRef;
use crate::http::api::sharing::{
    MAX_UPLOAD_LINK_DAYS, create_share_for, revoke_share_for, update_share_for,
};
use crate::http::auth::AuthenticatedUser;
use crate::http::error::{HttpError, HttpResult};
use crate::http::fragments::{ToastKind, toast_trigger};
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::views::{DateStyle, format_date, server_time};
use crate::model::folder_permission::FolderPermission;
use crate::model::folder_permission::{CreateShareRequest, UpdateShareRequest};
use crate::model::user::User;
use crate::repo::{FolderPermissionsRepo, FolderType, FoldersRepo};
use crate::tasks::server_time_zone;
use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::response::Response;
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Deserialize;
use std::collections::HashMap;
use std::fmt::Write;
use time::macros::format_description;
use time::{Date, OffsetDateTime};

#[derive(Debug, Clone)]
struct MemberView {
    share_id: i64,
    user_id: String,
    display_name: String,
    permission: &'static str,
    permission_label: &'static str,
    expiry_label: Option<String>,
    expired: bool,
}

#[derive(Debug, Clone)]
struct LinkView {
    share_id: i64,
    path: String,
    can_upload: bool,
    expiry_label: String,
    expired: bool,
}

#[derive(Debug, Clone)]
struct UserView {
    id: String,
    display_name: String,
}

#[derive(Template)]
#[template(path = "sharing/dialog.html")]
struct SharingDialogTemplate {
    folder_id: i64,
    can_modify: bool,
    can_manage_links: bool,
    owner_name: String,
    owner_role: &'static str,
    members: Vec<MemberView>,
    links: Vec<LinkView>,
    active_member_count: usize,
    addable: Vec<UserView>,
    expiry_options: Vec<ExpiryOptionView>,
    /// The earliest and latest custom dates (UTC), the latter for links that can add photos
    today: String,
    max_upload_date: String,
}

struct ExpiryOptionView {
    value: &'static str,
    label: &'static str,
    allows_upload: bool,
}

/// The preset expiry choices, as in the app: (form value, label, days)
const EXPIRY_OPTIONS: [(&str, &str, Option<i64>); 5] = [
    ("1", "In 1 day", Some(1)),
    ("7", "In 7 days", Some(7)),
    ("30", "In 30 days", Some(30)),
    ("90", "In 90 days", Some(90)),
    ("none", "No expiry", None),
];
/// The choice that comes with an `expiry_date`
const CUSTOM_EXPIRY: &str = "custom";

fn expiry_label(expires_at: OffsetDateTime, expired: bool) -> String {
    if expired {
        "Expired".to_string()
    } else {
        format!("Expires on {}", format_date(expires_at, DateStyle::Day))
    }
}

fn permission_of(can_upload: bool, can_delete: bool) -> (&'static str, &'static str) {
    match (can_upload, can_delete) {
        (true, true) => ("upload-delete", "Can upload & delete"),
        (true, false) => ("upload", "Can upload"),
        // Deleting without uploading isn't offered, so the flag is ignored
        _ => ("view", "View only"),
    }
}

fn share_expired(expires_at: OffsetDateTime, now: OffsetDateTime) -> bool {
    expires_at.unix_timestamp() <= now.unix_timestamp()
}

fn link_view(share: &FolderPermission, token: &str, now: OffsetDateTime) -> LinkView {
    let expired = share
        .expires_at
        .is_some_and(|expires_at| share_expired(expires_at, now));
    LinkView {
        share_id: share.id,
        path: format!("/s/{token}"),
        can_upload: share.can_upload,
        expiry_label: share.expires_at.map_or_else(
            || "No expiry".to_string(),
            |expires_at| expiry_label(expires_at, expired),
        ),
        expired,
    }
}

fn member_view(
    share: FolderPermission,
    user_id: String,
    users: &HashMap<&str, &User>,
    now: OffsetDateTime,
) -> MemberView {
    let (permission, permission_label) = permission_of(share.can_upload, share.can_delete);
    let expired = share
        .expires_at
        .is_some_and(|expires_at| share_expired(expires_at, now));

    MemberView {
        share_id: share.id,
        display_name: users
            .get(user_id.as_str())
            .map_or_else(|| user_id.clone(), |user| user.name.clone()),
        user_id,
        permission,
        permission_label,
        expiry_label: share
            .expires_at
            .map(|expires_at| expiry_label(expires_at, expired)),
        expired,
    }
}

pub async fn sharing_dialog(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(folder_id): Path<i64>,
) -> HttpResult<Response> {
    render_dialog(state, &user.id, folder_id).await
}

async fn render_dialog(state: AppStateRef, user_id: &str, folder_id: i64) -> HttpResult<Response> {
    let card = state
        .read_pool
        .get_folder_card(user_id, folder_id)
        .await?
        .ok_or(HttpError::NotFound)?;
    let shares = state.read_pool.get_shares_for_folder(folder_id).await?;
    let all_users = state.users_repo.get_users().await?;
    let users: HashMap<&str, &User> = all_users.iter().map(|u| (u.id.as_str(), u)).collect();

    let now = OffsetDateTime::now_utc();
    // Whoever manages the folder's sharing manages its links; the people it is shared with never
    // see them (the tokens are the links)
    let can_manage_links = card.folder_type != FolderType::Shared;
    let links = if can_manage_links {
        shares
            .iter()
            .filter(|share| share.grantee_id.is_none())
            .filter_map(|share| Some(link_view(share, share.token.as_deref()?, now)))
            .collect()
    } else {
        Vec::new()
    };
    let members: Vec<MemberView> = shares
        .into_iter()
        .filter_map(|share| {
            let grantee = share.grantee_id.clone()?;
            Some(member_view(share, grantee, &users, now))
        })
        .collect();

    let addable: Vec<UserView> = all_users
        .iter()
        .filter(|u| {
            card.owner_id.as_deref() != Some(u.id.as_str())
                && !members.iter().any(|m| m.user_id == u.id)
        })
        .map(|u| UserView {
            id: u.id.clone(),
            display_name: u.name.clone(),
        })
        .collect();

    let (owner_name, owner_role) = match card.owner_id.as_deref() {
        None => ("Everyone in Family".to_string(), "Shared access"),
        Some(owner) => (
            users
                .get(owner)
                .map_or_else(|| owner.to_string(), |u| u.name.clone()),
            "Owner",
        ),
    };

    SharingDialogTemplate {
        folder_id,
        can_modify: card.folder_type == FolderType::Personal,
        can_manage_links,
        owner_name,
        owner_role,
        active_member_count: members.iter().filter(|m| !m.expired).count(),
        members,
        links,
        addable,
        expiry_options: expiry_options(),
        today: server_time(now).date().to_string(),
        max_upload_date: server_time(now + time::Duration::days(MAX_UPLOAD_LINK_DAYS - 1))
            .date()
            .to_string(),
    }
    .try_into_response()
}

async fn changed(
    state: AppStateRef,
    user: &User,
    folder_id: i64,
    message: &str,
) -> HttpResult<Response> {
    let dialog = render_dialog(state, &user.id, folder_id).await?;
    Ok((toast_trigger(message, ToastKind::Success), dialog).into_response())
}

/// The presets, with "Custom date…" before "No expiry" as in the app. A custom date can always allow uploads:
/// the date input's `max` keeps it within the cap.
fn expiry_options() -> Vec<ExpiryOptionView> {
    let mut options: Vec<_> = EXPIRY_OPTIONS
        .iter()
        .map(|&(value, label, days)| ExpiryOptionView {
            value,
            label,
            allows_upload: days.is_some_and(|days| days <= MAX_UPLOAD_LINK_DAYS),
        })
        .collect();
    options.insert(
        options.len() - 1,
        ExpiryOptionView {
            value: CUSTOM_EXPIRY,
            label: "Custom date…",
            allows_upload: true,
        },
    );
    options
}

/// One of `EXPIRY_OPTIONS` (`none`, or a number of days from now), or `custom`: the end of `date` in the server's `TZ`,
/// like every date on the web. A date in the past is refused when the share is saved.
fn parse_expiry(
    choice: &str,
    date: &str,
    now: OffsetDateTime,
) -> HttpResult<Option<OffsetDateTime>> {
    if choice == CUSTOM_EXPIRY {
        let date = Date::parse(date, format_description!("[year]-[month]-[day]"))
            .map_err(|_| HttpError::BadRequest("Pick an expiry date".to_string()))?;
        let end_of_day =
            jiff::civil::date(date.year() as i16, date.month() as i8, date.day() as i8)
                .at(23, 59, 59, 0);
        let end_of_day = server_time_zone()
            .to_timestamp(end_of_day)
            .map_err(|e| HttpError::Internal(e.to_string()))?;
        return OffsetDateTime::from_unix_timestamp(end_of_day.as_second())
            .map(Some)
            .map_err(|e| HttpError::Internal(e.to_string()));
    }
    let choice = if choice.is_empty() { "none" } else { choice };
    EXPIRY_OPTIONS
        .iter()
        .find(|(value, _, _)| *value == choice)
        .map(|(_, _, days)| days.map(|days| now + time::Duration::days(days)))
        .ok_or_else(|| HttpError::BadRequest("Invalid expiry".to_string()))
}

/// Added view only; the permission is changed in the member's menu
#[derive(Debug, Deserialize)]
pub struct AddMemberForm {
    user_id: String,
    #[serde(default)]
    expiry: String,
    #[serde(default)]
    expiry_date: String,
}

pub async fn add_member(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(folder_id): Path<i64>,
    Form(form): Form<AddMemberForm>,
) -> HttpResult<Response> {
    create_share_for(
        state,
        &user,
        CreateShareRequest {
            folder_id,
            grantee_id: Some(form.user_id),
            can_upload: false,
            can_delete: false,
            expires_at: parse_expiry(&form.expiry, &form.expiry_date, OffsetDateTime::now_utc())?,
        },
    )
    .await?;
    changed(state, &user, folder_id, "Member added").await
}

#[derive(Debug, Deserialize)]
pub struct CreateLinkForm {
    /// Lets guests add photos too
    #[serde(default)]
    can_upload: bool,
    #[serde(default)]
    expiry: String,
    #[serde(default)]
    expiry_date: String,
}

pub async fn create_link(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(folder_id): Path<i64>,
    Form(form): Form<CreateLinkForm>,
) -> HttpResult<Response> {
    let expires_at = parse_expiry(&form.expiry, &form.expiry_date, OffsetDateTime::now_utc())?;
    create_share_for(
        state,
        &user,
        CreateShareRequest {
            folder_id,
            grantee_id: None,
            can_upload: form.can_upload,
            can_delete: false,
            expires_at,
        },
    )
    .await?;
    changed(state, &user, folder_id, "Link created").await
}

/// A link of a folder whose sharing the user manages (their own, or a Family folder), and the folder
async fn managed_link(
    state: AppStateRef,
    user: &User,
    share_id: i64,
) -> HttpResult<(i64, FolderPermission)> {
    let folder = state
        .read_pool
        .get_folder_by_share_id(share_id)
        .await?
        .filter(|folder| {
            folder
                .owner_id
                .as_deref()
                .is_none_or(|owner_id| owner_id == user.id)
        })
        .ok_or(HttpError::NotFound)?;
    let link = state
        .read_pool
        .get_shares_for_folder(folder.id)
        .await?
        .into_iter()
        .find(|share| share.id == share_id && share.grantee_id.is_none())
        .ok_or(HttpError::NotFound)?;
    Ok((folder.id, link))
}

pub async fn remove_link(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
) -> HttpResult<Response> {
    let (folder_id, _) = managed_link(state, &user, share_id).await?;
    revoke_share_for(state, &user, share_id).await?;
    changed(state, &user, folder_id, "Link deleted").await
}

#[derive(Debug, Deserialize)]
pub struct QrQuery {
    /// The site's address as the browser sees it (behind a proxy, the server may not know it)
    origin: String,
}

#[derive(Template)]
#[template(path = "sharing/qr.html")]
struct QrTemplate {
    url: String,
    svg: String,
}

pub async fn link_qr(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
    Query(query): Query<QrQuery>,
) -> HttpResult<Response> {
    let (_, link) = managed_link(state, &user, share_id).await?;
    let token = link.token.ok_or(HttpError::NotFound)?;
    if !is_origin(&query.origin) {
        return Err(HttpError::BadRequest("Invalid origin".to_string()));
    }
    let url = format!("{}/s/{token}", query.origin);
    let svg = qr_svg(&url)?;
    QrTemplate { url, svg }.try_into_response()
}

/// `http(s)://host[:port]`, nothing more
fn is_origin(origin: &str) -> bool {
    let host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    host.is_some_and(|host| {
        !host.is_empty()
            && host.len() <= 255
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
    })
}

/// The QR code as an SVG path of its dark modules, with a quiet zone of two modules like the app
fn qr_svg(text: &str) -> HttpResult<String> {
    const QUIET_ZONE: i32 = 2;
    let qr = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|_| HttpError::BadRequest("The link is too long for a QR code".to_string()))?;
    let size = qr.size() + QUIET_ZONE * 2;
    let mut path = String::new();
    // One rectangle per horizontal run of dark modules
    for y in 0..qr.size() {
        let mut x = 0;
        while x < qr.size() {
            if !qr.get_module(x, y) {
                x += 1;
                continue;
            }
            let start = x;
            while x < qr.size() && qr.get_module(x, y) {
                x += 1;
            }
            let run = x - start;
            let _ = write!(
                path,
                "M{},{}h{run}v1h-{run}z",
                start + QUIET_ZONE,
                y + QUIET_ZONE
            );
        }
    }
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" shape-rendering="crispEdges" role="img" aria-label="QR code"><rect width="{size}" height="{size}" fill="#fff"/><path d="{path}" fill="#000"/></svg>"##
    ))
}

#[derive(Debug, Deserialize)]
pub struct PermissionForm {
    permission: String,
}

async fn owned_share_folder(state: AppStateRef, user: &User, share_id: i64) -> HttpResult<i64> {
    let folder = state
        .read_pool
        .get_folder_by_share_id(share_id)
        .await?
        .filter(|folder| folder.owner_id.as_deref() == Some(user.id.as_str()))
        .ok_or(HttpError::NotFound)?;
    Ok(folder.id)
}

pub async fn set_permission(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
    Form(form): Form<PermissionForm>,
) -> HttpResult<Response> {
    let (can_upload, can_delete) = match form.permission.as_str() {
        "view" => (false, false),
        "upload" => (true, false),
        "upload-delete" => (true, true),
        _ => return Err(HttpError::BadRequest("Invalid permission".to_string())),
    };
    let folder_id = owned_share_folder(state, &user, share_id).await?;
    update_share_for(
        state,
        &user,
        share_id,
        UpdateShareRequest {
            can_upload,
            can_delete,
            expires_at: None,
        },
    )
    .await?;
    changed(state, &user, folder_id, "Permissions updated").await
}

pub async fn remove_member(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
) -> HttpResult<Response> {
    let folder_id = owned_share_folder(state, &user, share_id).await?;
    revoke_share_for(state, &user, share_id).await?;
    changed(state, &user, folder_id, "Member removed").await
}

#[cfg(test)]
mod tests {
    use super::{is_origin, parse_expiry, qr_svg, share_expired};
    use sqlx::SqlitePool;
    use time::OffsetDateTime;
    use time::macros::datetime;

    #[sqlx::test]
    async fn test_share_expired_matches_sql(pool: SqlitePool) {
        let now = datetime!(2026-10-12 10:00:00.400 UTC);
        let cases: [(OffsetDateTime, bool); 6] = [
            (datetime!(2026-10-12 09:59:59.900 UTC), true),
            (datetime!(2026-10-12 10:00:00 UTC), true),
            (datetime!(2026-10-12 10:00:00.900 UTC), true),
            (datetime!(2026-10-12 10:00:01 UTC), false),
            (datetime!(2026-10-12 18:00:00 UTC), false),
            (datetime!(2026-10-12 11:00:00 +02:00), true),
        ];
        for (expires_at, expired) in cases {
            let sql_valid: bool = sqlx::query_scalar("select datetime(?) > datetime(?)")
                .bind(expires_at)
                .bind(now)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(sql_valid, !expired, "SQL, {expires_at}");
            assert_eq!(
                share_expired(expires_at, now),
                expired,
                "Rust, {expires_at}"
            );
        }
    }

    #[test]
    fn test_parse_expiry() {
        let now = datetime!(2026-01-31 12:00:00 UTC);
        for (choice, date, expected) in [
            ("", "", Some(None)),
            ("none", "2026-10-12", Some(None)),
            ("1", "", Some(Some(datetime!(2026-02-01 12:00:00 UTC)))),
            ("7", "", Some(Some(datetime!(2026-02-07 12:00:00 UTC)))),
            ("30", "", Some(Some(datetime!(2026-03-02 12:00:00 UTC)))),
            ("90", "", Some(Some(datetime!(2026-05-01 12:00:00 UTC)))),
            (
                "custom",
                "2026-10-12",
                Some(Some(datetime!(2026-10-12 23:59:59 UTC))),
            ),
            // In the past: refused when the share is saved
            (
                "custom",
                "2001-01-01",
                Some(Some(datetime!(2001-01-01 23:59:59 UTC))),
            ),
            ("custom", "", None),
            ("custom", "12/10/2026", None),
            ("custom", "2026-13-45", None),
            ("2", "", None),
            ("week", "", None),
            ("-1", "", None),
        ] {
            assert_eq!(
                parse_expiry(choice, date, now).ok(),
                expected,
                "{choice:?} {date:?}"
            );
        }
    }

    #[test]
    fn test_is_origin() {
        for (origin, expected) in [
            ("https://photos.example", true),
            ("http://localhost:8080", true),
            ("http://[::1]:8080", true),
            ("https://", false),
            ("ftp://photos.example", false),
            ("https://photos.example/", false),
            ("https://photos.example/path", false),
            ("https://evil.example\"><script>", false),
            ("photos.example", false),
        ] {
            assert_eq!(is_origin(origin), expected, "{origin}");
        }
    }

    #[test]
    fn test_qr_svg() {
        let svg = qr_svg("https://photos.example/s/0123456789abcdef0123456789abcdef").unwrap();
        // Version 4 (33 modules) with the quiet zone on both sides
        assert!(svg.starts_with("<svg"), "{svg}");
        assert!(svg.contains(r#"viewBox="0 0 37 37""#), "{svg}");
        assert!(
            svg.contains("M2,2h7v1h-7z"),
            "the top left finder pattern: {svg}"
        );
        assert!(qr_svg(&"x".repeat(5000)).is_err());
    }
}

#[cfg(test)]
mod ui_tests {
    use crate::http::api::tests::TestServer;
    use crate::repo::FolderPermissionsRepo;
    use crate::repo::tests::create_test_folder;
    use axum::http::{Method, StatusCode};
    use sqlx::SqlitePool;

    /// Adding, changing and removing members are covered end to end; here only who may change
    /// what and the inputs that are rejected
    #[sqlx::test]
    async fn test_ui_sharing_checks_access_and_input(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let alice = server.login("alice").await;
        let folder = create_test_folder(server.pool(), Some("alice"), "Holiday")
            .await
            .id;
        let share = server
            .pool()
            .create_share(folder, Some("bob"), true, false, None)
            .await
            .unwrap()
            .id;
        let add = format!("/ui/sharing/folder/{folder}/members");
        let permission = format!("/ui/sharing/share/{share}/permission");

        for (uri, body, status, message) in [
            (&add, "user_id=bob", StatusCode::CONFLICT, ""),
            (
                &add,
                "user_id=carol&expiry=week",
                StatusCode::BAD_REQUEST,
                "Invalid expiry",
            ),
            (
                &add,
                "user_id=carol&expiry=custom&expiry_date=2001-01-01",
                StatusCode::BAD_REQUEST,
                "Expiry must be in the future",
            ),
            (
                &add,
                "user_id=carol&expiry=custom",
                StatusCode::BAD_REQUEST,
                "Pick an expiry date",
            ),
            (&permission, "permission=admin", StatusCode::BAD_REQUEST, ""),
        ] {
            let response = alice.form(Method::POST, uri, body).await;
            assert_eq!(response.status, status, "{uri} {body}");
            assert!(response.text().contains(message), "{uri} {body}");
        }

        let before = server.pool().get_shares_for_folder(folder).await.unwrap();
        for user in ["bob", "carol"] {
            let client = server.login(user).await;
            for (method, uri, body) in [
                (Method::POST, &add, "user_id=carol"),
                (Method::POST, &permission, "permission=view"),
                (Method::DELETE, &format!("/ui/sharing/share/{share}"), ""),
            ] {
                let response = client.form(method, uri, body).await;
                assert_eq!(response.status, StatusCode::NOT_FOUND, "{user} {uri}");
            }
        }
        let after = server.pool().get_shares_for_folder(folder).await.unwrap();
        assert_eq!(format!("{after:?}"), format!("{before:?}"));

        let family = create_test_folder(server.pool(), None, "Trip").await.id;
        alice
            .form(
                Method::POST,
                &format!("/ui/sharing/folder/{family}/members"),
                "user_id=bob",
            )
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }

    #[sqlx::test]
    async fn test_ui_create_link_access(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let alice = server.login("alice").await;
        let folder = create_test_folder(server.pool(), Some("alice"), "Party")
            .await
            .id;
        let create = format!("/ui/sharing/folder/{folder}/links");

        for (body, status, message) in [
            ("expiry=week", StatusCode::BAD_REQUEST, "Invalid expiry"),
            (
                "can_upload=true&expiry=none",
                StatusCode::BAD_REQUEST,
                "must expire within 90 days",
            ),
            (
                "can_upload=true&expiry=custom&expiry_date=2099-01-01",
                StatusCode::BAD_REQUEST,
                "must expire within 90 days",
            ),
            (
                "can_upload=true&expiry=90",
                StatusCode::OK,
                "Can view and add photos",
            ),
            ("expiry=none", StatusCode::OK, "No expiry"),
            (
                "expiry=custom&expiry_date=2099-01-01",
                StatusCode::OK,
                "Expires on 1 Jan 2099",
            ),
        ] {
            let response = alice.form(Method::POST, &create, body).await;
            assert_eq!(response.status, status, "{body}");
            assert!(response.text().contains(message), "{body}");
        }

        let links: Vec<(bool, bool)> = server
            .pool()
            .get_shares_for_folder(folder)
            .await
            .unwrap()
            .into_iter()
            .map(|share| (share.can_upload, share.expires_at.is_some()))
            .collect();
        assert_eq!(links.len(), 3);
        assert!(
            links.contains(&(true, true))
                && links.contains(&(false, false))
                && links.contains(&(false, true))
        );
    }

    #[sqlx::test]
    async fn test_ui_link_qr(pool: SqlitePool) {
        let server = TestServer::new(pool).await;
        let folder = create_test_folder(server.pool(), Some("alice"), "Party")
            .await
            .id;
        let link = server
            .pool()
            .create_share(folder, None, false, false, None)
            .await
            .unwrap();
        let token = link.token.unwrap();
        let qr = format!("/ui/sharing/link/{}/qr", link.id);

        let html = server
            .login("alice")
            .await
            .get(&format!("{qr}?origin=https://photos.example"))
            .await
            .assert_status(StatusCode::OK)
            .text();
        assert!(html.contains("<svg"), "{html}");
        assert!(html.contains(&format!("https://photos.example/s/{token}")));

        server
            .login("alice")
            .await
            .get(&format!("{qr}?origin=javascript:alert(1)"))
            .await
            .assert_status(StatusCode::BAD_REQUEST);
        server
            .login("bob")
            .await
            .get(&format!("{qr}?origin=https://photos.example"))
            .await
            .assert_status(StatusCode::NOT_FOUND);
    }
}
