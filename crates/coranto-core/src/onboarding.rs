use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::ProtocolKind;
use crate::inbox::SubscriptionKind;

/// Single repository match returned by `GET /api/v1/onboarding/github-repos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubRepoSearchItemDto {
    pub full_name: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    pub url: String,
    #[ts(type = "number")]
    pub stargazers_count: u64,
    pub is_private: bool,
}

/// Response payload for `GET /api/v1/onboarding/github-repos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubRepoSearchResponse {
    pub query: String,
    pub items: Vec<GithubRepoSearchItemDto>,
}

/// Request payload for `POST /api/v1/onboarding/inspect-local-repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct InspectLocalRepoRequest {
    pub local_git_path: String,
}

/// Configured Git remote discovered inside a local checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct LocalGitRemoteDto {
    pub name: String,
    pub fetch_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub github_slug: Option<String>,
}

/// Mailing list suggestion discovered from the built-in catalog or a local checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiscoveredMailingListDto {
    pub id: String,
    pub name: String,
    pub list_address: String,
    pub description: String,
    pub kind: SubscriptionKind,
    pub query_expr: String,
    pub source: String,
    pub subscribed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subscription_id: Option<String>,
}

/// Response payload for mailing list discovery endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiscoveredMailingListsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_git_path: Option<String>,
    pub items: Vec<DiscoveredMailingListDto>,
}

/// Response payload for `POST /api/v1/onboarding/inspect-local-repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct InspectLocalRepoResponse {
    pub local_path: String,
    pub remotes: Vec<LocalGitRemoteDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detected_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub upstream_slug: Option<String>,
    pub is_fork: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_display_name: Option<String>,
    pub suggested_protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gh_lookup_note: Option<String>,
    pub discovered_mailing_lists: Vec<DiscoveredMailingListDto>,
}

/// Authenticated GitHub CLI (`gh`) account entry returned by `GET /api/v1/auth/github`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubAuthAccountDto {
    pub host: String,
    pub username: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// Response payload for `GET /api/v1/auth/github` and `POST /api/v1/auth/github/switch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubAuthStatusResponse {
    pub gh_available: bool,
    pub accounts: Vec<GithubAuthAccountDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub active_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// Request payload for `POST /api/v1/auth/github/switch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SwitchGithubAccountRequest {
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}
