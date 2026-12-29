use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::ProtocolKind;
use crate::inbox::AuthorFeedbackKind;

/// Explicit provenance source for a commit or reply trailer.
///
/// Community-supplied `Tested-by:` trailers collected via `b4 trailers -u` MUST
/// remain `CommunityCollectedViaB4` and must never be confused with locally
/// daemon-verified `LocalDaemonVerified` evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TrailerProvenance {
    CommunityCollectedViaB4,
    LocalDaemonVerified,
    HumanManual,
}

impl TrailerProvenance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommunityCollectedViaB4 => "community_collected_via_b4",
            Self::LocalDaemonVerified => "local_daemon_verified",
            Self::HumanManual => "human_manual",
        }
    }
}

impl fmt::Display for TrailerProvenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TrailerProvenance {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "community_collected_via_b4" => Ok(Self::CommunityCollectedViaB4),
            "local_daemon_verified" => Ok(Self::LocalDaemonVerified),
            "human_manual" => Ok(Self::HumanManual),
            other => Err(format!("unknown trailer provenance `{other}`")),
        }
    }
}

/// A single collected trailer tagged with explicit provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CollectedTrailerDto {
    pub key: String,
    pub value: String,
    pub provenance: TrailerProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_detail: Option<String>,
}

/// Reviewer feedback item or failing CI check selected by the author for iteration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorFeedbackSelectionDto {
    pub id: String,
    pub kind: AuthorFeedbackKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub start_line: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<i64>,
}

/// Structured outcome of a daemon-executed local verification hook inside the worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorVerificationOutcomeDto {
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub exit_code: Option<i32>,
    pub command_label: String,
    pub digest_sha256: String,
    pub summary: String,
    pub provenance: TrailerProvenance,
}

/// Version bump computed for a Mailing List series (`vN -> v(N+1)`) or GitHub PR
/// (`Commit #N -> #(N+1)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorVersionBumpDto {
    pub protocol: ProtocolKind,
    pub previous_revision: String,
    pub next_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub previous_commit_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_commit_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_head_sha: Option<String>,
}

/// Request body for `POST /api/v1/items/:item_id/author/iterate`.
///
/// Binary paths and verification shell commands are intentionally NOT accepted
/// over HTTP; they are supplied solely via daemon Rust configuration or
/// pre-configured repository build recipes referenced by `recipe_id`.
/// `explicit_confirm` is required when the item's role is not `authored`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorIterationRequest {
    #[serde(default)]
    pub selected_feedback_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub extra_instruction: Option<String>,
    #[serde(default)]
    pub explicit_confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recipe_id: Option<String>,
}

/// Response body for `POST /api/v1/items/:item_id/author/iterate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AuthorIterationResultDto {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub version_bump: AuthorVersionBumpDto,
    pub changelog_text: String,
    pub draft_id: String,
    #[ts(type = "number")]
    pub human_edit_audit_id: i64,
    #[ts(type = "number")]
    pub ai_suggestion_audit_id: i64,
    pub worktree_path: String,
    #[serde(default)]
    pub modified_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verification: Option<AuthorVerificationOutcomeDto>,
    pub agent_summary: String,
    #[ts(type = "number")]
    pub addressed_feedback_count: u32,
    #[serde(default)]
    pub rejected_actions: Vec<String>,
    #[serde(default)]
    pub trailers: Vec<CollectedTrailerDto>,
    pub never_pushed_or_sent: bool,
}

/// Request body for `POST /api/v1/items/:item_id/author/trailers/update`.
///
/// The `b4` executable path is configured strictly in Rust (`DaemonConfig::b4_bin`)
/// and is never accepted from HTTP clients. `explicit_confirm` is required when
/// the item's role is not `authored`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct B4TrailersUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub since_commit: Option<String>,
    #[serde(default)]
    pub explicit_confirm: bool,
}

/// Response body for `POST /api/v1/items/:item_id/author/trailers/update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct B4TrailersUpdateResponse {
    pub item_id: String,
    pub worktree_path: String,
    #[serde(default)]
    pub trailers: Vec<CollectedTrailerDto>,
    #[ts(type = "number")]
    pub community_count: u32,
    #[ts(type = "number")]
    pub local_verified_count: u32,
    #[ts(type = "number")]
    pub human_manual_count: u32,
    pub raw_output_summary: String,
    #[ts(type = "number")]
    pub audit_id: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}
