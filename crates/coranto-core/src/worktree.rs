use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Lifecycle state of an isolated detached git worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStatus {
    Preparing,
    Ready,
    Error,
    Removing,
}

impl WorktreeStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::Error => "error",
            Self::Removing => "removing",
        }
    }
}

impl fmt::Display for WorktreeStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WorktreeStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "preparing" => Ok(Self::Preparing),
            "ready" => Ok(Self::Ready),
            "error" => Ok(Self::Error),
            "removing" => Ok(Self::Removing),
            other => Err(format!("unknown worktree status `{other}`")),
        }
    }
}

/// Persisted and live state of a single isolated review worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorktreeDto {
    pub id: String,
    pub item_id: String,
    pub repo_id: String,
    pub path: String,
    pub base_commit: String,
    pub applied_revision: String,
    pub status: WorktreeStatus,
    #[ts(type = "number")]
    pub disk_bytes: u64,
    #[ts(type = "number")]
    pub active_leases: u32,
    #[ts(type = "number")]
    pub last_used_at: i64,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Optional parameters accepted by `POST /api/v1/items/:item_id/worktree`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PrepareWorktreeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recreate: Option<bool>,
}

/// Aggregate disk usage across all tracked review worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorktreeDiskSummaryDto {
    #[ts(type = "number")]
    pub worktree_count: u64,
    #[ts(type = "number")]
    pub total_disk_bytes: u64,
}

/// Response returned by `GET /api/v1/worktrees`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WorktreeListResponse {
    pub worktrees: Vec<WorktreeDto>,
    pub disk_summary: WorktreeDiskSummaryDto,
}
