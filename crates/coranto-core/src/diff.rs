use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::ProtocolKind;

/// File change status parsed from a unified diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiffFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Binary,
}

/// Kind of line inside a unified diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Deletion,
    Addition,
}

/// Single line inside a parsed diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiffLineDto {
    pub kind: DiffLineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub old_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub new_line: Option<u32>,
    pub content: String,
    #[serde(default)]
    pub no_newline_at_eof: bool,
}

/// Parsed unified diff hunk with deletions strictly ordered before additions
/// inside every changed block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiffHunkDto {
    pub header: String,
    #[ts(type = "number")]
    pub old_start: u32,
    #[ts(type = "number")]
    pub old_lines: u32,
    #[ts(type = "number")]
    pub new_start: u32,
    #[ts(type = "number")]
    pub new_lines: u32,
    pub lines: Vec<DiffLineDto>,
}

/// Parsed per-file diff entry with `+add/-del` stats and `Viewed` state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiffFileDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub old_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_path: Option<String>,
    pub display_path: String,
    pub status: DiffFileStatus,
    #[ts(type = "number")]
    pub additions: u32,
    #[ts(type = "number")]
    pub deletions: u32,
    pub viewed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub old_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub patch_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    pub hunks: Vec<DiffHunkDto>,
}

/// Response returned by `GET /api/v1/items/:item_id/diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ItemDiffResponse {
    pub item_id: String,
    pub protocol: ProtocolKind,
    pub revision: String,
    pub available_revisions: Vec<String>,
    pub files: Vec<DiffFileDto>,
    #[ts(type = "number")]
    pub total_additions: u32,
    #[ts(type = "number")]
    pub total_deletions: u32,
    #[ts(type = "number")]
    pub viewed_count: u32,
}

/// Typed reason explaining why read-only local git inspection is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    LocalRepoUnset,
    LocalRepoMissing,
    NotGitRepository,
    MissingGitObjects,
    BinaryFile,
    FileTooLarge,
    SideUnavailable,
    MissingRangeMetadata,
    InvalidRevision,
    GitCommandFailed,
}

/// Side of the file inspected during hunk context expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DiffContextSide {
    Old,
    New,
}

/// Expansion direction relative to a hunk anchor line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ContextExpandDirection {
    Up,
    Down,
}

/// Single context line returned by `GET /api/v1/items/:item_id/diff/context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiffContextLineDto {
    #[ts(type = "number")]
    pub line_number: u32,
    pub content: String,
}

/// Response returned by `GET /api/v1/items/:item_id/diff/context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiffContextResponse {
    pub available: bool,
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    pub side: DiffContextSide,
    #[ts(type = "number")]
    pub start_line: u32,
    #[ts(type = "number")]
    pub end_line: u32,
    pub has_more: bool,
    pub lines: Vec<DiffContextLineDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<UnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_message: Option<String>,
}

/// Commit comparison status symbol emitted by `git range-diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RangeDiffEntryStatus {
    Equal,
    Modified,
    Removed,
    Added,
}

/// Single entry parsed from `git range-diff --no-color`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RangeDiffEntryDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub old_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub old_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub new_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_sha: Option<String>,
    pub status: RangeDiffEntryStatus,
    pub title: String,
    pub raw_diff: String,
}

/// Response returned by `GET /api/v1/items/:item_id/range-diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RangeDiffResponse {
    pub available: bool,
    pub item_id: String,
    pub from_revision: String,
    pub to_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to_range: Option<String>,
    pub entries: Vec<RangeDiffEntryDto>,
    pub raw_output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_reason: Option<UnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unavailable_message: Option<String>,
}

/// Request payload for `PUT /api/v1/items/:item_id/viewed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SetFileViewedRequest {
    pub revision: String,
    pub file_path: String,
    pub viewed: bool,
}

/// Response returned by `PUT /api/v1/items/:item_id/viewed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SetFileViewedResponse {
    pub item_id: String,
    pub revision: String,
    pub file_path: String,
    pub viewed: bool,
    #[ts(type = "number")]
    pub updated_at: i64,
}
