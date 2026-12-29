use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{MailTrailer, ProtocolKind};
use crate::outbound::{
    GithubDiffSide, GithubReviewDecision, OutboundActionKind, OutboundPayloadDto, PreSendIssueDto,
    PreSendValidationOptionsDto,
};

/// Inline comment stored inside a reply draft (supports both manual notes and
/// adopted AI suggestions across Mailing List and GitHub PR workflows).
/// `user_edited` marks comments explicitly edited or targeted by the user so
/// remounts and cross-browser reloads never overwrite their text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DraftInlineCommentDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    pub file_path: String,
    pub diff_side: GithubDiffSide,
    #[ts(type = "number")]
    pub start_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<u32>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_suggestion_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub patch_index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user_edited: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub code_context: Option<String>,
}

/// Persisted reply draft returned by `GET /api/v1/items/:item_id/draft`.
///
/// `quote_block`, `manual_body`, and `closing_note` persist reversible Mailing
/// List section boundaries alongside the composed 72-column `body_text`;
/// `dismissed_inline_ids` records PR source IDs explicitly removed from the
/// draft so remounts and cross-browser reloads never resurrect them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ReplyDraftDto {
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
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_decision: Option<GithubReviewDecision>,
    pub body_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub quote_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manual_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub closing_note: Option<String>,
    #[serde(default)]
    pub inline_comments: Vec<DraftInlineCommentDto>,
    #[serde(default)]
    pub dismissed_inline_ids: Vec<String>,
    pub trim_context: bool,
    #[serde(default)]
    pub trailers: Vec<MailTrailer>,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Response body for `GET /api/v1/items/:item_id/draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GetReplyDraftResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub submitted_review_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft: Option<ReplyDraftDto>,
}

/// Request body for `PUT /api/v1/items/:item_id/draft`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SaveReplyDraftRequest {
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
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_decision: Option<GithubReviewDecision>,
    #[serde(default)]
    pub body_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub quote_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manual_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub closing_note: Option<String>,
    #[serde(default)]
    pub inline_comments: Vec<DraftInlineCommentDto>,
    #[serde(default)]
    pub dismissed_inline_ids: Vec<String>,
    #[serde(default)]
    pub trim_context: bool,
    #[serde(default)]
    pub trailers: Vec<MailTrailer>,
}

/// Response body for `PUT /api/v1/items/:item_id/draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SaveReplyDraftResponse {
    pub draft: ReplyDraftDto,
    #[ts(type = "number")]
    pub audit_id: i64,
}

/// Response body for `DELETE /api/v1/items/:item_id/draft`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DeleteReplyDraftResponse {
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub audit_id: Option<i64>,
}

/// Request body for `POST /api/v1/items/:item_id/draft/dry-run`.
///
/// Validates either the supplied unsaved draft snapshot or, when omitted, the
/// currently persisted SQLite draft for `item_id`, without sending anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DraftDryRunRequest {
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft: Option<SaveReplyDraftRequest>,
}

/// Response body for `POST /api/v1/items/:item_id/draft/dry-run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DraftDryRunResponse {
    pub ok: bool,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub dry_run_audit_id: i64,
    pub preview_text: String,
    pub payload: OutboundPayloadDto,
    pub errors: Vec<PreSendIssueDto>,
    pub warnings: Vec<PreSendIssueDto>,
    pub read_only_notice: String,
}
