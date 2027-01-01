use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::build::{BuildRecipeKind, BuildRecipeStepDto};
use crate::domain::{FileLineRef, ItemRole, ProtocolKind, TriageState};

/// Inbox view filter matching the left icon rail (`与我相关 / 全部信箱`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum InboxView {
    #[default]
    All,
    ToReview,
    Authored,
    Involved,
}

impl InboxView {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::ToReview => "to_review",
            Self::Authored => "authored",
            Self::Involved => "involved",
        }
    }
}

impl fmt::Display for InboxView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for InboxView {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "all" => Ok(Self::All),
            "to_review" => Ok(Self::ToReview),
            "authored" => Ok(Self::Authored),
            "involved" => Ok(Self::Involved),
            other => Err(format!("unknown inbox view `{other}`")),
        }
    }
}

/// Triage filter applied when listing the unified inbox.
///
/// `Active` (the default) includes `inbox` items plus `snoozed` items whose
/// `snooze_until` timestamp has already passed (`<= now`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum InboxTriageFilter {
    #[default]
    Active,
    Snoozed,
    Muted,
    Archived,
    All,
}

impl InboxTriageFilter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Snoozed => "snoozed",
            Self::Muted => "muted",
            Self::Archived => "archived",
            Self::All => "all",
        }
    }
}

impl fmt::Display for InboxTriageFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for InboxTriageFilter {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(Self::Active),
            "snoozed" => Ok(Self::Snoozed),
            "muted" => Ok(Self::Muted),
            "archived" => Ok(Self::Archived),
            "all" => Ok(Self::All),
            other => Err(format!("unknown inbox triage filter `{other}`")),
        }
    }
}

/// Supported subscription source kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionKind {
    LeiQuery,
    B4Mbox,
    GithubPrQuery,
    GithubPrNumber,
}

impl SubscriptionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LeiQuery => "lei_query",
            Self::B4Mbox => "b4_mbox",
            Self::GithubPrQuery => "github_pr_query",
            Self::GithubPrNumber => "github_pr_number",
        }
    }

    pub const fn protocol(self) -> ProtocolKind {
        match self {
            Self::LeiQuery | Self::B4Mbox => ProtocolKind::MailingList,
            Self::GithubPrQuery | Self::GithubPrNumber => ProtocolKind::GithubPr,
        }
    }
}

impl fmt::Display for SubscriptionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SubscriptionKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "lei_query" | "lei" => Ok(Self::LeiQuery),
            "b4_mbox" => Ok(Self::B4Mbox),
            "github_pr_query" | "github_pr" => Ok(Self::GithubPrQuery),
            "github_pr_number" => Ok(Self::GithubPrNumber),
            other => Err(format!("unknown subscription kind `{other}`")),
        }
    }
}

/// Execution state for repository/subscription read-only sync.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SyncStatus {
    #[default]
    Idle,
    Running,
    Succeeded,
    Cancelled,
    Failed,
}

/// Triage mutation action invoked from queue cards or archived view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TriageAction {
    Snooze,
    Mute,
    Archive,
    Restore,
}

/// Kind of entry in the read-only Author Feedback Checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AuthorFeedbackKind {
    FailingCheck,
    ReviewerComment,
    ReviewerReply,
}

/// Repository record returned by `/api/v1/repos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RepositoryDto {
    pub id: String,
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_git_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub managed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mainline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pinned_slot: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Request payload for `POST /api/v1/repos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CreateRepositoryRequest {
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_git_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub managed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pinned_slot: Option<i64>,
}

/// Request payload for `PATCH /api/v1/repos/:repo_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateRepositoryRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_git_path: Option<String>,
    #[serde(default)]
    pub clear_local_git_path: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pinned_slot: Option<i64>,
    #[serde(default)]
    pub clear_pinned_slot: bool,
}

/// Summary tile for a pinned repository slot (2x2 Arc-style grid).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PinnedRepoTileDto {
    #[ts(type = "number")]
    pub slot: i64,
    pub repo_id: String,
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    #[ts(type = "number")]
    pub to_review_count: u64,
    #[ts(type = "number")]
    pub authored_count: u64,
    #[ts(type = "number")]
    pub active_count: u64,
    #[ts(type = "number")]
    pub snoozed_count: u64,
    #[ts(type = "number")]
    pub archived_count: u64,
    #[ts(type = "number")]
    pub muted_count: u64,
    #[ts(type = "number")]
    pub failing_checks_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_synced_at: Option<i64>,
    pub sync_status: SyncStatus,
}

/// Response returned by `GET /api/v1/repos/pinned`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PinnedRepoTilesResponse {
    pub tiles: Vec<PinnedRepoTileDto>,
}

/// Subscription configuration returned by `/api/v1/subscriptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SubscriptionDto {
    pub id: String,
    pub repo_id: String,
    pub kind: SubscriptionKind,
    pub query: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_synced_at: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Request payload for `POST /api/v1/subscriptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CreateSubscriptionRequest {
    pub repo_id: String,
    pub kind: SubscriptionKind,
    pub query: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Request payload for `PATCH /api/v1/subscriptions/:sub_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateSubscriptionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
}

/// Aggregated CI check rollup state for a GitHub pull request row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PrChecksState {
    Passing,
    Failing,
    Running,
    #[default]
    None,
}

/// Unified queue row interleaving Mailing List series and GitHub PRs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct InboxItemSummaryDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail_pending: Option<bool>,
    // Last stored diff for read-only preview while a newer listing awaits hydration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cached_revision: Option<String>,
    pub id: String,
    pub repo_id: String,
    pub repo_slug: String,
    pub repo_display_name: String,
    pub protocol: ProtocolKind,
    pub external_id: String,
    pub role: ItemRole,
    pub title: String,
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_email: Option<String>,
    pub latest_revision: String,
    pub status: String,
    pub triage_state: TriageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub snooze_until: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ci_summary: Option<String>,
    #[ts(type = "number")]
    pub message_or_comment_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub search_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pr_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub is_draft: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_conflicts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub additions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub deletions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checks_state: Option<PrChecksState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub checks_passed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub checks_total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub approval_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_requested_for_me: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_unread_updates: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub unread_comment_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_new_commits: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_seen_updated_at: Option<i64>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Paginated response returned by `GET /api/v1/inbox`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct InboxListResponse {
    pub items: Vec<InboxItemSummaryDto>,
    #[ts(type = "number")]
    pub total: u64,
    #[ts(type = "number")]
    pub limit: u32,
    #[ts(type = "number")]
    pub offset: u32,
    pub has_more: bool,
}

/// Single read-only feedback checklist item aggregated for `authored` work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorChecklistEntryDto {
    pub id: String,
    pub kind: AuthorFeedbackKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author: Option<String>,
    pub body: String,
    pub source_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub start_line: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub details_url: Option<String>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub file_refs: Vec<FileLineRef>,
    #[ts(type = "number")]
    pub timestamp: i64,
}

/// Read-only Author Feedback Checklist response for an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorFeedbackChecklistDto {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub entries: Vec<AuthorChecklistEntryDto>,
    #[ts(type = "number")]
    pub failing_check_count: u32,
    #[ts(type = "number")]
    pub feedback_comment_count: u32,
}

/// Single flattened floor inside an item's discussion tree (supports both
/// Mailing List threads and GitHub PR root body / issue comments / review threads).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiscussionMessageDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff_hunk: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    #[ts(type = "number")]
    pub depth: u32,
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subject: Option<String>,
    pub body: String,
    #[ts(type = "number")]
    pub sent_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub patch_index: Option<i64>,
    pub is_reply: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff_side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub start_line: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<i64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    #[serde(default)]
    pub file_refs: Vec<FileLineRef>,
}

/// Discussion thread payload returned by `GET /api/v1/items/:item_id/discussion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ItemDiscussionResponse {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub messages: Vec<DiscussionMessageDto>,
}

/// Ordered patch or diff-file target used by `[` / `]` keyboard navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NavigationTargetDto {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub patch_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_path: Option<String>,
}

/// Unified item detail returned by `GET /api/v1/items/:item_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ItemDetailResponse {
    pub item: InboxItemSummaryDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_body_markdown: Option<String>,
    // Stable account identity, independent of the display name and local inbox role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_author_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub head_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mergeable_state: Option<String>,
    #[ts(type = "number")]
    pub mail_message_count: u32,
    #[ts(type = "number")]
    pub pr_comment_count: u32,
    #[ts(type = "number")]
    pub pr_check_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author_checklist: Option<AuthorFeedbackChecklistDto>,
    #[serde(default)]
    pub navigation_targets: Vec<NavigationTargetDto>,
}

/// Request payload for `POST /api/v1/items/:item_id/triage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TriageActionRequest {
    pub action: TriageAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub snooze_until: Option<i64>,
}

/// Response returned after mutating an item's local triage state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TriageMutationResponse {
    pub item: InboxItemSummaryDto,
}

/// Request payload for `PATCH /api/v1/items/:item_id/role`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateItemRoleRequest {
    pub role: ItemRole,
}

/// Request payload for `POST /api/v1/items/:item_id/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateItemReadStateRequest {
    pub read: bool,
}

/// Response returned by `POST /api/v1/items/:item_id/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct UpdateItemReadStateResponse {
    pub item_id: String,
    pub has_unread_updates: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_seen_updated_at: Option<i64>,
}

/// Outcome returned by manual read-only sync trigger endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SyncRunResultDto {
    pub repo_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subscription_id: Option<String>,
    pub status: SyncStatus,
    #[ts(type = "number")]
    pub items_touched: u64,
    #[ts(type = "number")]
    pub records_processed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    #[ts(type = "number")]
    pub synced_at: i64,
}

/// Repository configuration entry in local state JSON export (no credentials).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportRepositoryDto {
    pub id: String,
    pub slug: String,
    pub display_name: String,
    pub protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_git_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub pinned_slot: Option<i64>,
}

/// Subscription configuration entry in local state JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportSubscriptionDto {
    pub id: String,
    pub repo_id: String,
    pub kind: SubscriptionKind,
    pub query: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_synced_at: Option<i64>,
}

/// Draft entry in local state JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportDraftDto {
    pub id: String,
    pub item_id: String,
    pub protocol: ProtocolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reply_to_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subject: Option<String>,
    pub to_json: String,
    pub cc_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_decision: Option<String>,
    pub body_text: String,
    #[serde(default)]
    pub quote_block: String,
    #[serde(default)]
    pub manual_body: String,
    #[serde(default)]
    pub closing_note: String,
    pub inline_comments_json: String,
    #[serde(default)]
    pub dismissed_inline_ids: Vec<String>,
    pub trim_context: bool,
    pub trailers_json: String,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Per-file `Viewed` progress entry in local state JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportViewedFileDto {
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    pub viewed: bool,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Non-default triage override entry in local state JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportTriageOverrideDto {
    pub item_id: String,
    pub repo_id: String,
    pub external_id: String,
    pub triage_state: TriageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub snooze_until: Option<i64>,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Manual role override entry in local state JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportRoleOverrideDto {
    pub item_id: String,
    pub repo_id: String,
    pub external_id: String,
    pub role: ItemRole,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Build recipe entry included in JSON exports with sensitive env values redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportBuildRecipeDto {
    pub id: String,
    pub repo_id: String,
    pub name: String,
    pub kind: BuildRecipeKind,
    pub command: String,
    pub steps: Vec<BuildRecipeStepDto>,
    pub enabled: bool,
}

/// Deterministic local state JSON backup returned by `GET /api/v1/export`.
///
/// Never includes bootstrap secrets, session cookies, CSRF tokens, `GH_TOKEN`,
/// SSH/GPG material, or SMTP credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct StateExportDto {
    #[ts(type = "number")]
    pub schema_version: u32,
    pub repositories: Vec<ExportRepositoryDto>,
    pub subscriptions: Vec<ExportSubscriptionDto>,
    pub drafts: Vec<ExportDraftDto>,
    pub viewed_files: Vec<ExportViewedFileDto>,
    pub triage_overrides: Vec<ExportTriageOverrideDto>,
    pub role_overrides: Vec<ExportRoleOverrideDto>,
    pub build_recipes: Vec<ExportBuildRecipeDto>,
}

/// Active browser demand. Intervals are seconds and validated by the daemon.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PrRefreshRequest {
    pub item_id: Option<String>,
    pub active_seconds: u32,
    pub settled_seconds: u32,
    pub personal_seconds: u32,
    pub inbox_seconds: u32,
    pub reconcile_seconds: u32,
    pub detail_seconds: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct PrRefreshStatus {
    #[ts(type = "number | null")]
    pub last_success: Option<u64>,
    pub remaining: Option<u32>,
    pub limit: Option<u32>,
    pub spent: u32,
    #[ts(type = "number | null")]
    pub paused_until: Option<u64>,
    pub failed: bool,
}

/// Structured remote scope. Never forward arbitrary GitHub search expressions.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, deny_unknown_fields)]
pub struct PrPageRequest {
    pub labels: Vec<String>,
    pub author: Option<String>,
    pub draft: Option<bool>,
    pub review: Option<String>,
    pub checks: Option<String>,
    pub text: Option<String>,
    pub number: Option<u32>,
    pub sort: Option<String>,
    pub cursor: Option<String>,
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PrPageResponse {
    pub next: Option<String>,
    pub total: u32,
    pub count: u32,
    pub cached: bool,
    pub limited: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PrLabelDto {
    pub name: String,
    pub color: String,
    // Cached open and draft PRs in this repository with this exact label.
    #[serde(default)]
    pub local_count: u32,
}

/// Estimated logical bytes attributable to a connected project, excluding external clones.
#[derive(Debug, Clone, Serialize, Deserialize, TS, Default)]
pub struct ProjectStorageDto {
    pub repo_id: String,
    #[ts(type = "number")]
    pub git_bytes: u64,
    #[ts(type = "number")]
    pub cache_bytes: u64,
    #[ts(type = "number")]
    pub index_bytes: u64,
    #[ts(type = "number")]
    pub worktree_bytes: u64,
    #[ts(type = "number")]
    pub artifact_bytes: u64,
    #[ts(type = "number")]
    pub metadata_bytes: u64,
    pub worktree_count: u32,
    pub partial: bool,
    #[ts(type = "number")]
    pub measured_at: u64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct StorageDetailsDto {
    pub artifact_limit_mb: u32,
    pub compilations: Vec<CompilationStatsDto>,
    pub limit_mb: u32,
    pub managed: bool,
    pub busy: bool,
    pub trees: Vec<StorageTreeDto>,
    pub caches: Vec<StorageEntryDto>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct StorageTreeDto {
    #[ts(type = "number")]
    pub artifact_bytes: u64,
    pub artifact_snapshot: String,
    pub approved: bool,
    pub active: bool,
    pub id: String,
    pub title: String,
    pub revision: String,
    pub pinned: bool,
    pub protection: String,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub last_used_at: i64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct StorageEntryDto {
    pub key: String,
    #[ts(type = "number")]
    pub bytes: u64,
    #[ts(type = "number")]
    pub modified_at: u64,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StorageAction {
    Limit {
        limit_mb: u32,
    },
    Pin {
        id: String,
        pinned: bool,
    },
    Evict {
        key: String,
    },
    Artifacts {
        limit_mb: u32,
        snapshots: Vec<String>,
    },
    CleanOutput {
        id: String,
        snapshot: String,
    },
    Probe {
        id: String,
        key: String,
    },
}

#[derive(Debug, Serialize, Deserialize, TS)]
pub struct CompilationStatsDto {
    pub label: String,
    pub hits: u32,
    pub misses: u32,
    pub reads: u32,
    #[ts(type = "number")]
    pub measured_at: i64,
}
