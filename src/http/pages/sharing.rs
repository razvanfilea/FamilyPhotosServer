use crate::http::AppStateRef;
use crate::http::api::sharing::{
    MAX_UPLOAD_LINK_DAYS, create_share_for, revoke_share_for, update_share_for,
};
use crate::http::auth::AuthenticatedUser;
use crate::http::error::{HttpError, HttpResult};
use crate::http::fragments::{ToastKind, toast_trigger};
use crate::http::template_into_response::TemplateIntoResponse;
use crate::http::views::{DateStyle, format_date};
use crate::model::folder_permission::FolderPermission;
use crate::model::folder_permission::{CreateShareRequest, UpdateShareRequest};
use crate::model::user::User;
use crate::repo::{FolderPermissionsRepo, FolderType, FoldersRepo};
use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::response::Response;
use serde::Deserialize;
use std::collections::HashMap;
use time::OffsetDateTime;
use time::macros::format_description;
use time::util::days_in_month;
use time::{Date, Month};

#[derive(Debug, Clone)]
struct MemberView {
    share_id: i64,
    user_id: String,
    display_name: String,
    permission: &'static str,
    permission_label: &'static str,
    expiry_label: Option<String>,
    expired: bool,
    open: bool,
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
    folder_name: String,
    is_public: bool,
    can_modify: bool,
    can_manage_links: bool,
    owner_label: String,
    members: Vec<MemberView>,
    links: Vec<LinkView>,
    active_member_count: usize,
    addable: Vec<UserView>,
    add_open: bool,
    today: String,
    max_upload_link_date: String,
}

/// What stays open when the dialog comes back after a change
#[derive(Debug, Clone, Copy, PartialEq)]
enum Open {
    Nothing,
    MemberMenu(i64),
    AddPeople,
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
        expiry_label: match share.expires_at {
            Some(expires_at) if expired => {
                format!("Expired {}", format_date(expires_at, DateStyle::Day))
            }
            Some(expires_at) => format!("Expires {}", format_date(expires_at, DateStyle::Day)),
            None => "No expiry".to_string(),
        },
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
        expiry_label: share.expires_at.map(|expires_at| {
            let verb = if expired { "Expired" } else { "Expires" };
            format!("{verb} {}", format_date(expires_at, DateStyle::Day))
        }),
        expired,
        open: false,
    }
}

pub async fn sharing_dialog(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(folder_id): Path<i64>,
) -> HttpResult<Response> {
    render_dialog(state, &user.id, folder_id, Open::Nothing).await
}

async fn render_dialog(
    state: AppStateRef,
    user_id: &str,
    folder_id: i64,
    open: Open,
) -> HttpResult<Response> {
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
            let mut member = member_view(share, grantee, &users, now);
            member.open = open == Open::MemberMenu(member.share_id);
            Some(member)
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

    let owner_label = match card.owner_id.as_deref() {
        None => "Everyone in Family".to_string(),
        Some(owner) => {
            let name = users.get(owner).map_or(owner, |u| u.name.as_str());
            let you = if owner == user_id { " (you)" } else { "" };
            format!("{name}{you} · owner")
        }
    };

    SharingDialogTemplate {
        folder_id,
        folder_name: card.name,
        is_public: card.owner_id.is_none(),
        can_modify: card.folder_type == FolderType::Personal,
        can_manage_links,
        owner_label,
        active_member_count: members.iter().filter(|m| !m.expired).count(),
        members,
        links,
        add_open: open == Open::AddPeople && !addable.is_empty(),
        addable,
        today: now.date().to_string(),
        max_upload_link_date: (now + time::Duration::days(MAX_UPLOAD_LINK_DAYS - 1))
            .date()
            .to_string(),
    }
    .try_into_response()
}

async fn changed(
    state: AppStateRef,
    user: &User,
    folder_id: i64,
    open: Open,
    message: &str,
) -> HttpResult<Response> {
    let dialog = render_dialog(state, &user.id, folder_id, open).await?;
    Ok((toast_trigger(message, ToastKind::Success), dialog).into_response())
}

fn parse_expiry(
    choice: &str,
    date: &str,
    now: OffsetDateTime,
) -> HttpResult<Option<Option<OffsetDateTime>>> {
    Ok(match choice {
        "keep" => None,
        "" | "none" => Some(None),
        "day" => Some(Some(now + time::Duration::days(1))),
        "week" => Some(Some(now + time::Duration::days(7))),
        "month" => Some(Some(one_month_later(now))),
        "custom" => {
            let date = Date::parse(date, format_description!("[year]-[month]-[day]"))
                .map_err(|_| HttpError::BadRequest("Pick an expiry date".to_string()))?;
            Some(Some(
                date.with_hms(23, 59, 59)
                    .map_err(|e| HttpError::Internal(e.to_string()))?
                    .assume_utc(),
            ))
        }
        _ => return Err(HttpError::BadRequest("Invalid expiry".to_string())),
    })
}

fn one_month_later(now: OffsetDateTime) -> OffsetDateTime {
    let (year, month) = match now.month() {
        Month::December => (now.year() + 1, Month::January),
        month => (now.year(), month.next()),
    };
    let day = now.day().min(days_in_month(month, year));
    Date::from_calendar_date(year, month, day).map_or(now, |date| now.replace_date(date))
}

/// Added view only and without expiry; both are changed in the member's menu
#[derive(Debug, Deserialize)]
pub struct AddMemberForm {
    user_id: String,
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
            expires_at: None,
        },
    )
    .await?;
    changed(state, &user, folder_id, Open::AddPeople, "Member added").await
}

#[derive(Debug, Deserialize)]
pub struct CreateLinkForm {
    /// `view`, or `upload` to also let guests add photos
    #[serde(default)]
    access: String,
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
    let can_upload = match form.access.as_str() {
        "" | "view" => false,
        "upload" => true,
        _ => return Err(HttpError::BadRequest("Invalid access".to_string())),
    };
    let expires_at =
        parse_expiry(&form.expiry, &form.expiry_date, OffsetDateTime::now_utc())?.flatten();
    create_share_for(
        state,
        &user,
        CreateShareRequest {
            folder_id,
            grantee_id: None,
            can_upload,
            can_delete: false,
            expires_at,
        },
    )
    .await?;
    changed(state, &user, folder_id, Open::Nothing, "Link created").await
}

/// A link of a folder whose sharing the user manages: their own, or a Family folder
async fn managed_link_folder(state: AppStateRef, user: &User, share_id: i64) -> HttpResult<i64> {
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
    let is_link = state
        .read_pool
        .get_shares_for_folder(folder.id)
        .await?
        .iter()
        .any(|share| share.id == share_id && share.grantee_id.is_none());
    if !is_link {
        return Err(HttpError::NotFound);
    }
    Ok(folder.id)
}

pub async fn remove_link(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
) -> HttpResult<Response> {
    let folder_id = managed_link_folder(state, &user, share_id).await?;
    revoke_share_for(state, &user, share_id).await?;
    changed(state, &user, folder_id, Open::Nothing, "Link removed").await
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
    changed(
        state,
        &user,
        folder_id,
        Open::MemberMenu(share_id),
        "Permissions updated",
    )
    .await
}

#[derive(Debug, Deserialize)]
pub struct ExpiryForm {
    expiry: String,
    #[serde(default)]
    expiry_date: String,
}

pub async fn set_expiry(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
    Form(form): Form<ExpiryForm>,
) -> HttpResult<Response> {
    let folder_id = owned_share_folder(state, &user, share_id).await?;
    let Some(expires_at) =
        parse_expiry(&form.expiry, &form.expiry_date, OffsetDateTime::now_utc())?
    else {
        return render_dialog(state, &user.id, folder_id, Open::MemberMenu(share_id)).await;
    };
    let share = state
        .read_pool
        .get_shares_for_folder(folder_id)
        .await?
        .into_iter()
        .find(|share| share.id == share_id)
        .ok_or(HttpError::NotFound)?;
    update_share_for(
        state,
        &user,
        share_id,
        UpdateShareRequest {
            can_upload: share.can_upload,
            can_delete: share.can_delete,
            expires_at: Some(expires_at.map(OffsetDateTime::unix_timestamp)),
        },
    )
    .await?;
    changed(
        state,
        &user,
        folder_id,
        Open::MemberMenu(share_id),
        "Permissions updated",
    )
    .await
}

pub async fn remove_member(
    AuthenticatedUser(user): AuthenticatedUser,
    State(state): State<AppStateRef>,
    Path(share_id): Path<i64>,
) -> HttpResult<Response> {
    let folder_id = owned_share_folder(state, &user, share_id).await?;
    revoke_share_for(state, &user, share_id).await?;
    changed(state, &user, folder_id, Open::Nothing, "Member removed").await
}

#[cfg(test)]
mod tests {
    use super::{parse_expiry, share_expired};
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
        let parse = |choice, date| parse_expiry(choice, date, now).unwrap();

        assert_eq!(parse("keep", ""), None);
        assert_eq!(parse("none", ""), Some(None));
        assert_eq!(
            parse("day", ""),
            Some(Some(datetime!(2026-02-01 12:00:00 UTC)))
        );
        assert_eq!(
            parse("week", ""),
            Some(Some(datetime!(2026-02-07 12:00:00 UTC)))
        );
        assert_eq!(
            parse("month", ""),
            Some(Some(datetime!(2026-02-28 12:00:00 UTC)))
        );
        assert_eq!(
            parse_expiry("month", "", datetime!(2026-12-15 08:00:00 UTC)).unwrap(),
            Some(Some(datetime!(2027-01-15 08:00:00 UTC)))
        );
        assert_eq!(
            parse("custom", "2026-10-12"),
            Some(Some(datetime!(2026-10-12 23:59:59 UTC)))
        );
        for bad in ["", "12/10/2026", "2026-13-45"] {
            assert!(parse_expiry("custom", bad, now).is_err(), "{bad:?}");
        }
        assert!(parse_expiry("year", "", now).is_err());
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
        let expiry = format!("/ui/sharing/share/{share}/expiry");

        for (uri, body, status, message) in [
            (&add, "user_id=bob", StatusCode::CONFLICT, ""),
            (&permission, "permission=admin", StatusCode::BAD_REQUEST, ""),
            (
                &expiry,
                "expiry=custom&expiry_date=2001-01-01",
                StatusCode::BAD_REQUEST,
                "Expiry must be in the future",
            ),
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
                (Method::POST, &expiry, "expiry=day"),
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
            (
                "access=admin&expiry=week",
                StatusCode::BAD_REQUEST,
                "Invalid access",
            ),
            (
                "access=upload&expiry=none",
                StatusCode::BAD_REQUEST,
                "must expire within 90 days",
            ),
            (
                "access=upload&expiry=custom&expiry_date=2099-01-01",
                StatusCode::BAD_REQUEST,
                "must expire within 90 days",
            ),
            (
                "access=upload&expiry=month",
                StatusCode::OK,
                "Can add photos",
            ),
            ("access=view&expiry=none", StatusCode::OK, ""),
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
        assert_eq!(links.len(), 2);
        assert!(links.contains(&(true, true)) && links.contains(&(false, false)));
    }
}
