use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{MailTrailer, ProtocolKind};

/// Kind of outbound action protected by pre-send validation and single-use approval tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OutboundActionKind {
    MailingListReply,
    MailingListSeries,
    GithubPrReview,
}

impl OutboundActionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MailingListReply => "mailing_list_reply",
            Self::MailingListSeries => "mailing_list_series",
            Self::GithubPrReview => "github_pr_review",
        }
    }

    pub const fn protocol(self) -> ProtocolKind {
        match self {
            Self::MailingListReply | Self::MailingListSeries => ProtocolKind::MailingList,
            Self::GithubPrReview => ProtocolKind::GithubPr,
        }
    }
}

impl fmt::Display for OutboundActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboundActionKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "mailing_list_reply" => Ok(Self::MailingListReply),
            "mailing_list_series" => Ok(Self::MailingListSeries),
            "github_pr_review" => Ok(Self::GithubPrReview),
            other => Err(format!("unknown outbound action kind `{other}`")),
        }
    }
}

/// Decision submitted for a GitHub PR review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum GithubReviewDecision {
    Comment,
    Approve,
    RequestChanges,
}

impl GithubReviewDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Approve => "approve",
            Self::RequestChanges => "request_changes",
        }
    }
}

impl fmt::Display for GithubReviewDecision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GithubReviewDecision {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "comment" => Ok(Self::Comment),
            "approve" => Ok(Self::Approve),
            "request_changes" => Ok(Self::RequestChanges),
            other => Err(format!("unknown GitHub review decision `{other}`")),
        }
    }
}

/// Diff side anchor for a GitHub inline review comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GithubDiffSide {
    Left,
    Right,
}

impl GithubDiffSide {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "LEFT",
            Self::Right => "RIGHT",
        }
    }
}

impl fmt::Display for GithubDiffSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GithubDiffSide {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "LEFT" => Ok(Self::Left),
            "RIGHT" => Ok(Self::Right),
            other => Err(format!("unknown GitHub diff side `{other}`")),
        }
    }
}

/// Single patch entry inside an outbound mailing-list series payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MailingListPatchDto {
    #[ts(type = "number")]
    pub index: u32,
    pub subject: String,
    pub body: String,
}

/// Inline review comment anchored to a GitHub PR diff line or range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubInlineCommentDto {
    pub file_path: String,
    pub diff_side: GithubDiffSide,
    #[ts(type = "number")]
    pub start_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<u32>,
    pub body: String,
}

/// Typed outbound payload covering all supported protocol mutations.
///
/// Every field participates in canonical SHA-256 hashing so any single-byte
/// change invalidates previously issued approval tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutboundPayloadDto {
    MailingListReply {
        item_id: String,
        subject: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        in_reply_to: Option<String>,
        #[serde(default)]
        references: Vec<String>,
        to: Vec<String>,
        #[serde(default)]
        cc: Vec<String>,
        body_72col: String,
        #[serde(default)]
        trailers: Vec<MailTrailer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        target_revision: Option<String>,
    },
    MailingListSeries {
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        cover_letter: Option<String>,
        patches: Vec<MailingListPatchDto>,
        to: Vec<String>,
        #[serde(default)]
        cc: Vec<String>,
        #[serde(default)]
        trailers: Vec<MailTrailer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        target_revision: Option<String>,
    },
    GithubPrReview {
        item_id: String,
        repo_slug: String,
        #[ts(type = "number")]
        pr_number: u64,
        head_sha: String,
        decision: GithubReviewDecision,
        summary: String,
        #[serde(default)]
        inline_comments: Vec<GithubInlineCommentDto>,
    },
}

impl OutboundPayloadDto {
    pub fn item_id(&self) -> &str {
        match self {
            Self::MailingListReply { item_id, .. }
            | Self::MailingListSeries { item_id, .. }
            | Self::GithubPrReview { item_id, .. } => item_id,
        }
    }

    pub const fn action_kind(&self) -> OutboundActionKind {
        match self {
            Self::MailingListReply { .. } => OutboundActionKind::MailingListReply,
            Self::MailingListSeries { .. } => OutboundActionKind::MailingListSeries,
            Self::GithubPrReview { .. } => OutboundActionKind::GithubPrReview,
        }
    }

    pub const fn protocol(&self) -> ProtocolKind {
        self.action_kind().protocol()
    }
}

/// Severity level for a pre-send validation finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PreSendIssueSeverity {
    Error,
    Warning,
}

/// Single diagnostic produced by the outbound pre-send validation pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PreSendIssueDto {
    pub code: String,
    pub field: String,
    pub severity: PreSendIssueSeverity,
    pub message: String,
}

/// Explicit human overrides controlling which restricted trailers are allowed
/// during pre-send validation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PreSendValidationOptionsDto {
    #[serde(default)]
    pub allow_human_signed_off_by: bool,
    #[serde(default)]
    pub allow_human_tested_by: bool,
}

/// Request body for `POST /api/v1/outbound/dry-run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PreSendCheckRequest {
    pub payload: OutboundPayloadDto,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
}

/// Response body for `POST /api/v1/outbound/dry-run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PreSendCheckResponse {
    pub ok: bool,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub dry_run_audit_id: i64,
    pub errors: Vec<PreSendIssueDto>,
    pub warnings: Vec<PreSendIssueDto>,
}

/// Request body for `POST /api/v1/outbound/approve`.
///
/// Requires explicit `human_confirmed: true` alongside a loopback Host, same-Origin
/// header, valid session cookie, and matching `X-Coranto-Csrf` token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct IssueApprovalTokenRequest {
    pub payload: OutboundPayloadDto,
    pub expected_payload_sha256: String,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub dry_run_audit_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub ttl_secs: Option<u64>,
    pub human_confirmed: bool,
}

/// Response body for `POST /api/v1/outbound/approve`.
///
/// The daemon stores only `SHA-256(approval_token)` in SQLite; the plaintext
/// token is returned once to the confirming UI client and never persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct IssueApprovalTokenResponse {
    pub token_id: String,
    pub approval_token: String,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub dry_run_audit_id: Option<i64>,
}

/// Request payload for the offline fake outbound sender harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FakeSendRequest {
    pub approval_token: String,
    pub payload: OutboundPayloadDto,
}

/// Response payload returned by the offline fake outbound sender harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FakeSendResponse {
    pub receipt_id: String,
    pub token_id: String,
    #[ts(type = "number")]
    pub audit_id: i64,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub consumed_at: i64,
}
