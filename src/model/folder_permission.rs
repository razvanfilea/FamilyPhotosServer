use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use time::OffsetDateTime;
use time::serde::timestamp;

#[derive(Debug, Clone)]
pub struct FolderPermission {
    pub id: i64,
    pub folder_id: i64,
    pub grantee_id: Option<String>,
    pub token: Option<String>,
    pub can_upload: bool,
    pub can_delete: bool,
    pub created_at: OffsetDateTime,
    pub expires_at: Option<OffsetDateTime>,
}

/// A link share that hasn't expired, with its folder
#[derive(Debug, Clone)]
pub struct LinkShare {
    pub folder_id: i64,
    pub folder_name: String,
    pub owner_id: Option<String>,
    pub expires_at: Option<OffsetDateTime>,
    pub can_upload: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateShareRequest {
    pub folder_id: i64,
    pub grantee_id: Option<String>,
    #[serde(default)]
    pub can_upload: bool,
    #[serde(default)]
    pub can_delete: bool,
    #[serde(default, with = "timestamp::option")]
    pub expires_at: Option<OffsetDateTime>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateShareRequest {
    #[serde(default)]
    pub can_upload: bool,
    #[serde(default)]
    pub can_delete: bool,
    #[serde(default, with = "crate::utils::serde_helpers::double_option")]
    pub expires_at: Option<Option<i64>>,
}

#[derive(Debug, Serialize)]
pub struct ShareResponse {
    pub id: i64,
    pub folder_id: i64,
    pub folder_name: String,
    pub grantee_id: Option<String>,
    pub token: Option<String>,
    pub can_upload: bool,
    pub can_delete: bool,
    #[serde(with = "timestamp")]
    pub created_at: OffsetDateTime,
    #[serde(with = "timestamp::option")]
    pub expires_at: Option<OffsetDateTime>,
}

impl ShareResponse {
    pub fn from_permission(p: FolderPermission, folder_map: &HashMap<i64, String>) -> Self {
        let folder_name = folder_map
            .get(&p.folder_id)
            .cloned()
            .unwrap_or_else(|| p.folder_id.to_string());
        Self {
            id: p.id,
            folder_id: p.folder_id,
            folder_name,
            grantee_id: p.grantee_id,
            token: p.token,
            can_upload: p.can_upload,
            can_delete: p.can_delete,
            created_at: p.created_at,
            expires_at: p.expires_at,
        }
    }
}

/// The token of a link share: 32 lowercase hex characters (a UUID v4 without dashes), kept as a
/// number so that [`crate::http::context::PhotoListContext`] stays `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkToken(u128);

impl std::fmt::Display for LinkToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl std::str::FromStr for LinkToken {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // The canonical form only, so that a token has exactly one URL
        if s.len() != 32 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(());
        }
        u128::from_str_radix(s, 16).map(Self).map_err(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_link_token() {
        let token = "0123456789abcdef0123456789abcdef";
        assert_eq!(token.parse::<LinkToken>().unwrap().to_string(), token);
        let leading_zeros = "00000000000000000000000000000001";
        assert_eq!(
            leading_zeros.parse::<LinkToken>().unwrap().to_string(),
            leading_zeros
        );

        for invalid in [
            "",
            "0123456789abcdef",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdeg",
            "+123456789abcdef0123456789abcdef",
            "0123456789abcdef0123456789abcdef0",
        ] {
            assert!(invalid.parse::<LinkToken>().is_err(), "{invalid}");
        }
    }
}
