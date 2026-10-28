use crate::http::AppState;
use crate::http::auth::AuthenticatedUser;
use crate::http::error::HttpError;
use crate::http::prefs::Prefs;
use crate::model::user::User;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Nav {
    #[default]
    None,
    Photos,
    Folders,
    Utilities,
    Favorites,
    Trash,
    Upload,
}

impl Nav {
    pub fn key(&self) -> &'static str {
        match self {
            Self::None => "",
            Self::Photos => "photos",
            Self::Folders => "folders",
            Self::Utilities => "utilities",
            Self::Favorites => "favorites",
            Self::Trash => "trash",
            Self::Upload => "upload",
        }
    }

    pub fn tab(&self) -> &'static str {
        match self {
            Self::Photos => "photos",
            Self::Folders => "folders",
            Self::Utilities | Self::Favorites | Self::Trash => "utilities",
            Self::None | Self::Upload => "",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageContext {
    pub user_id: String,
    pub user_display_name: String,
    #[expect(dead_code, reason = "Read by the pages of later packages")]
    pub asset_version: &'static str,
    pub nav_active: Nav,
    #[expect(dead_code, reason = "Read by the pages of later packages")]
    pub prefs: Prefs,
}

impl PageContext {
    pub fn new(user: &User, prefs: Prefs) -> Self {
        Self {
            user_id: user.id.clone(),
            user_display_name: user.name.clone(),
            asset_version: AppState::ASSET_VERSION,
            nav_active: Nav::None,
            prefs,
        }
    }

    pub fn nav(mut self, nav: Nav) -> Self {
        self.nav_active = nav;
        self
    }
}

impl<S> FromRequestParts<S> for PageContext
where
    S: Send + Sync,
{
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let AuthenticatedUser(user) = AuthenticatedUser::from_request_parts(parts, state).await?;
        let prefs = Prefs::from_headers(&parts.headers);
        Ok(Self::new(&user, prefs))
    }
}
