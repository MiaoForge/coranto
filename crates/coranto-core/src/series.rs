use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::MailTrailer;
use crate::outbound::{OutboundPayloadDto, PreSendIssueDto, PreSendValidationOptionsDto};

/// Availability status for a series preparation tool (`b4`, `get_maintainer.pl`, `checkpatch.pl`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesToolStatusDto {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// Combined availability snapshot for tools used during Mailing List series preparation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesToolAvailabilityDto {
    pub b4: SeriesToolStatusDto,
    pub get_maintainer: SeriesToolStatusDto,
    pub checkpatch: SeriesToolStatusDto,
}

/// Single commit inside a prepared Mailing List patch series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesCommitDto {
    pub oid: String,
    #[ts(type = "number")]
    pub index: u32,
    #[ts(type = "number")]
    pub total: u32,
    pub subject: String,
    pub author: String,
    #[serde(default)]
    pub trailers: Vec<MailTrailer>,
}

/// Cross-version changelog entry rendered inside a series Cover Letter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesChangelogEntryDto {
    pub version: String,
    pub notes: String,
}

/// Editable Cover Letter and series metadata draft persisted in SQLite `drafts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CoverLetterDraftDto {
    pub subject: String,
    #[ts(type = "number")]
    pub version: u32,
    pub body_72col: String,
    #[serde(default)]
    pub changelog: Vec<SeriesChangelogEntryDto>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub trailers: Vec<MailTrailer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub updated_at: Option<i64>,
}

impl Default for CoverLetterDraftDto {
    fn default() -> Self {
        Self {
            subject: String::new(),
            version: 1,
            body_72col: String::new(),
            changelog: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            trailers: Vec::new(),
            base_ref: None,
            updated_at: None,
        }
    }
}

/// Structured recipient entry resolved by `scripts/get_maintainer.pl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesRecipientDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    pub email: String,
    pub formatted: String,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// Response returned by `POST /api/v1/items/:item_id/series/maintainers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesMaintainersResponse {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[serde(default)]
    pub to: Vec<SeriesRecipientDto>,
    #[serde(default)]
    pub cc: Vec<SeriesRecipientDto>,
    #[ts(type = "number")]
    pub raw_count: u32,
}

/// Severity emitted by `scripts/checkpatch.pl --strict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CheckpatchSeverity {
    Error,
    Warning,
    Check,
}

/// Single diagnostic parsed from `scripts/checkpatch.pl --strict`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct CheckpatchDiagnosticDto {
    #[ts(type = "number")]
    pub patch_index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub line: Option<u32>,
    pub severity: CheckpatchSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule: Option<String>,
    pub message: String,
}

/// Response returned by `POST /api/v1/items/:item_id/series/checkpatch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesCheckpatchResponse {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[ts(type = "number")]
    pub patches_checked: u32,
    #[ts(type = "number")]
    pub error_count: u32,
    #[ts(type = "number")]
    pub warning_count: u32,
    #[ts(type = "number")]
    pub check_count: u32,
    #[serde(default)]
    pub diagnostics: Vec<CheckpatchDiagnosticDto>,
}

/// Response returned by `GET /api/v1/items/:item_id/series/prep`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesPrepResponse {
    pub item_id: String,
    pub worktree_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktree_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub commits: Vec<SeriesCommitDto>,
    pub cover_letter: CoverLetterDraftDto,
    pub tools: SeriesToolAvailabilityDto,
}

/// Request body for `PUT /api/v1/items/:item_id/series/cover-letter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SaveCoverLetterRequest {
    pub subject: String,
    #[ts(type = "number")]
    pub version: u32,
    pub body_72col: String,
    #[serde(default)]
    pub changelog: Vec<SeriesChangelogEntryDto>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub trailers: Vec<MailTrailer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_ref: Option<String>,
}

/// Response body for `PUT /api/v1/items/:item_id/series/cover-letter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SaveCoverLetterResponse {
    pub draft_id: String,
    #[ts(type = "number")]
    pub audit_id: i64,
    pub cover_letter: CoverLetterDraftDto,
    #[serde(default)]
    pub line_warnings: Vec<PreSendIssueDto>,
}

/// Request body for `POST /api/v1/items/:item_id/series/reorder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesReorderRequest {
    pub ordered_oids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
}

/// Response body for `POST /api/v1/items/:item_id/series/reorder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesReorderResponse {
    pub commits: Vec<SeriesCommitDto>,
    pub method: String,
    #[serde(default)]
    pub b4_prep_detected: bool,
    #[ts(type = "number")]
    pub audit_id: i64,
}

/// Request body for `POST /api/v1/items/:item_id/series/maintainers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesMaintainersRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
}

/// Request body for `POST /api/v1/items/:item_id/series/checkpatch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesCheckpatchRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
}

/// Request body for `POST /api/v1/items/:item_id/series/preflight`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesPreflightRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub options: Option<PreSendValidationOptionsDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_maintainers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_checkpatch: Option<bool>,
}

/// Response body for `POST /api/v1/items/:item_id/series/preflight`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SeriesPreflightResponse {
    pub ok: bool,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub dry_run_audit_id: i64,
    #[serde(default)]
    pub errors: Vec<PreSendIssueDto>,
    #[serde(default)]
    pub warnings: Vec<PreSendIssueDto>,
    pub payload: OutboundPayloadDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub maintainers: Option<SeriesMaintainersResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checkpatch: Option<SeriesCheckpatchResponse>,
}
