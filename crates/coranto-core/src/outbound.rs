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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum GithubThreadOperation {
    Reply,
    Resolve,
    Reopen,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        total_patches: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        in_reply_to: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        references: Vec<String>,
    },
    GithubPrComment {
        item_id: String,
        repo_slug: String,
        #[ts(type = "number")]
        pr_number: u64,
        head_sha: String,
        body: String,
    },
    GithubReviewThread {
        item_id: String,
        repo_slug: String,
        #[ts(type = "number")]
        pr_number: u64,
        head_sha: String,
        thread_id: String,
        operation: GithubThreadOperation,
        body: String,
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
            | Self::GithubPrComment { item_id, .. }
            | Self::GithubReviewThread { item_id, .. }
            | Self::GithubPrReview { item_id, .. } => item_id,
        }
    }

    pub const fn action_kind(&self) -> OutboundActionKind {
        match self {
            Self::MailingListReply { .. } => OutboundActionKind::MailingListReply,
            Self::MailingListSeries { .. } => OutboundActionKind::MailingListSeries,
            Self::GithubPrComment { .. }
            | Self::GithubReviewThread { .. }
            | Self::GithubPrReview { .. } => OutboundActionKind::GithubPrReview,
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

/// Lifecycle state of a persisted GitHub PR batched review submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum GithubReviewSubmissionStatus {
    InProgress,
    Submitted,
    Indeterminate,
    Failed,
}

impl GithubReviewSubmissionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Submitted => "submitted",
            Self::Indeterminate => "indeterminate",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for GithubReviewSubmissionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GithubReviewSubmissionStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "in_progress" => Ok(Self::InProgress),
            "submitted" => Ok(Self::Submitted),
            "indeterminate" => Ok(Self::Indeterminate),
            "failed" => Ok(Self::Failed),
            other => Err(format!("unknown GitHub review submission status `{other}`")),
        }
    }
}

/// Persisted record of a GitHub PR batched review submission attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubReviewSubmissionDto {
    pub id: String,
    pub item_id: String,
    pub repo_slug: String,
    #[ts(type = "number")]
    pub pr_number: u64,
    pub head_sha: String,
    pub decision: GithubReviewDecision,
    pub payload_sha256: String,
    pub approval_token_id: String,
    pub status: GithubReviewSubmissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub github_review_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub github_html_url: Option<String>,
    #[ts(type = "number")]
    pub inline_comment_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_message: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
}

/// Result of comparing a review payload's `head_sha` against cached SQLite and
/// optional live GitHub pull request HEAD state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GithubHeadFreshnessDto {
    pub payload_head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub db_head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub live_head_sha: Option<String>,
    pub is_fresh: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub warning: Option<String>,
}

/// Request body for `POST /api/v1/outbound/github/review`.
///
/// Requires a single-use `approval_token` bound to the canonical SHA-256 of
/// `payload`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SubmitGithubPrReviewRequest {
    pub approval_token: String,
    pub payload: OutboundPayloadDto,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
}

/// Response body for `POST /api/v1/outbound/github/review`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SubmitGithubPrReviewResponse {
    pub submission: GithubReviewSubmissionDto,
    pub head_freshness: GithubHeadFreshnessDto,
    #[ts(type = "number")]
    pub approval_audit_id: i64,
    #[ts(type = "number")]
    pub result_audit_id: i64,
}

/// System CLI transport used for Mailing List outbound delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OutboundMailTransport {
    GitSendEmail,
    B4Send,
}

impl OutboundMailTransport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitSendEmail => "git_send_email",
            Self::B4Send => "b4_send",
        }
    }
}

impl fmt::Display for OutboundMailTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboundMailTransport {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "git_send_email" => Ok(Self::GitSendEmail),
            "b4_send" => Ok(Self::B4Send),
            other => Err(format!("unknown outbound mail transport `{other}`")),
        }
    }
}

/// Aggregate lifecycle status of an outbound mailing list delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OutboundMailDeliveryStatus {
    InProgress,
    Sent,
    PartialFailure,
    Indeterminate,
    Failed,
}

impl OutboundMailDeliveryStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Sent => "sent",
            Self::PartialFailure => "partial_failure",
            Self::Indeterminate => "indeterminate",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for OutboundMailDeliveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboundMailDeliveryStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "in_progress" => Ok(Self::InProgress),
            "sent" => Ok(Self::Sent),
            "partial_failure" => Ok(Self::PartialFailure),
            "indeterminate" => Ok(Self::Indeterminate),
            "failed" => Ok(Self::Failed),
            other => Err(format!("unknown outbound mail delivery status `{other}`")),
        }
    }
}

/// Per-message delivery status inside an outbound mailing list delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum OutboundMailMessageStatus {
    Pending,
    Sent,
    Indeterminate,
    Failed,
    SkippedAfterFailure,
}

impl OutboundMailMessageStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sent => "sent",
            Self::Indeterminate => "indeterminate",
            Self::Failed => "failed",
            Self::SkippedAfterFailure => "skipped_after_failure",
        }
    }
}

impl fmt::Display for OutboundMailMessageStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OutboundMailMessageStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "sent" => Ok(Self::Sent),
            "indeterminate" => Ok(Self::Indeterminate),
            "failed" => Ok(Self::Failed),
            "skipped_after_failure" => Ok(Self::SkippedAfterFailure),
            other => Err(format!("unknown outbound mail message status `{other}`")),
        }
    }
}

/// Per-message status record exposed in outbound mail delivery responses and history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct OutboundMailMessageRecordDto {
    pub id: String,
    pub delivery_id: String,
    #[ts(type = "number")]
    pub sequence_index: u32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    pub subject: String,
    pub recipients: Vec<String>,
    pub status: OutboundMailMessageStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub sent_at: Option<i64>,
}

/// Full delivery ledger record including ordered per-message statuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct OutboundMailDeliveryDto {
    pub id: String,
    pub item_id: String,
    pub action_kind: OutboundActionKind,
    pub transport: OutboundMailTransport,
    pub payload_sha256: String,
    pub approval_token_id: String,
    pub status: OutboundMailDeliveryStatus,
    #[ts(type = "number")]
    pub total_messages: u32,
    #[ts(type = "number")]
    pub sent_count: u32,
    #[ts(type = "number")]
    pub failed_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_summary: Option<String>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
    pub messages: Vec<OutboundMailMessageRecordDto>,
}

/// Request body for `POST /api/v1/outbound/mail/send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendOutboundMailRequest {
    pub approval_token: String,
    pub transport: OutboundMailTransport,
    pub payload: OutboundPayloadDto,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
}

/// Request body for `POST /api/v1/outbound/mail/deliveries/:delivery_id/resume`.
///
/// Supplies the full original `mailing_list_series` payload whose canonical
/// SHA-256 must match the `partial_failure` delivery record, together with a
/// fresh single-use `approval_token` bound strictly to the unsent subset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ResumeOutboundMailRequest {
    pub approval_token: String,
    pub transport: OutboundMailTransport,
    pub payload: OutboundPayloadDto,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
}

/// Request body for `POST /api/v1/outbound/mail/deliveries/:delivery_id/resume/preflight`.
///
/// When `payload` is omitted, the daemon recovers the original full
/// `mailing_list_series` payload from its matching `dry_run_snapshot` row in
/// `audit_log` so partial-failure resume works across browser reloads and
/// daemon restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ResumeOutboundMailPreflightRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub payload: Option<OutboundPayloadDto>,
    #[serde(default)]
    pub options: PreSendValidationOptionsDto,
}

/// Response body for `POST /api/v1/outbound/mail/deliveries/:delivery_id/resume/preflight`.
///
/// Exposes the exact original payload matching the `partial_failure` delivery
/// and the daemon-computed reduced unsent-subset payload whose SHA-256 must be
/// approved with a fresh single-use `approval_token` before resuming.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ResumeOutboundMailPreflightResponse {
    pub delivery_id: String,
    pub transport: OutboundMailTransport,
    pub original_payload: OutboundPayloadDto,
    pub unsent_payload: OutboundPayloadDto,
    pub ok: bool,
    pub payload_sha256: String,
    #[ts(type = "number")]
    pub dry_run_audit_id: i64,
    pub errors: Vec<PreSendIssueDto>,
    pub warnings: Vec<PreSendIssueDto>,
}

/// Response body for `POST /api/v1/outbound/mail/send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendOutboundMailResponse {
    pub delivery: OutboundMailDeliveryDto,
    #[ts(type = "number")]
    pub approval_audit_id: i64,
    #[ts(type = "number")]
    pub outcome_audit_id: i64,
}

/// Canonical length in hexadecimal characters of a full Git SHA-1 commit ID.
pub const COMMIT_SHA_HEX_LEN: usize = 40;

/// Returns `true` when `raw` is a full 40-character ASCII hexadecimal commit SHA.
pub fn is_valid_commit_sha_40(raw: &str) -> bool {
    raw.len() == COMMIT_SHA_HEX_LEN && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns `true` when `value` contains ASCII control bytes (`< 0x20`, `0x7f`)
/// or Unicode line separators (`U+0085`, `U+2028`, `U+2029`).
pub fn has_header_control_chars(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7f)
        || value
            .chars()
            .any(|c| matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
}

/// Splits an optional leading `Subject:` header line from a cover letter body.
///
/// Mirrors how `coranto-series` emits cover letters and `coranto-outbound-mail`
/// strips the leading `Subject:` header before rendering RFC 2822 messages.
pub fn split_optional_cover_subject(cover: &str) -> Option<(&str, &str)> {
    let normalized_first_line = if let Some((first, rest)) = cover.split_once('\n') {
        (first.trim_end_matches('\r'), rest)
    } else {
        (cover.trim_end_matches('\r'), "")
    };
    let subject = normalized_first_line.0.strip_prefix("Subject:")?;
    let body = normalized_first_line
        .1
        .strip_prefix("\r\n")
        .or_else(|| normalized_first_line.1.strip_prefix('\n'))
        .unwrap_or(normalized_first_line.1);
    Some((subject.trim(), body))
}

/// Strips leading reply prefixes (`Re:`, `Aw:`, `Fwd:`) and consecutive
/// `[PATCH ...]` / `[RFC ... PATCH ...]` / `[RESEND ...]` tags (plus any
/// mailing-list tag such as `[Qemu-devel]` immediately preceding a patch tag)
/// from a mailing-list subject line while preserving non-patch brackets that
/// appear after the patch tag (e.g. `[PATCH v2] [API] rename foo` -> `[API] rename foo`).
pub fn strip_patch_subject_prefix(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = collapsed.as_str();

    loop {
        let lower = rest.to_ascii_lowercase();
        if let Some(after) = strip_reply_prefix_token(rest, &lower) {
            rest = after.trim_start();
        } else {
            break;
        }
    }

    let mut cursor = rest;
    let mut after_last_patch_prefix = cursor;
    let mut saw_patch_tag = false;
    loop {
        if let Some(after_open) = cursor.strip_prefix('[') {
            let Some((tag, after_close)) = after_open.split_once(']') else {
                break;
            };
            if is_patch_subject_tag(tag) {
                saw_patch_tag = true;
                cursor = after_close.trim_start();
                after_last_patch_prefix = cursor;
            } else if saw_patch_tag {
                break;
            } else {
                cursor = after_close.trim_start();
            }
        } else if !saw_patch_tag {
            let lower = cursor.to_ascii_lowercase();
            if let Some(after) = strip_reply_prefix_token(cursor, &lower) {
                cursor = after.trim_start();
            } else {
                break;
            }
        } else {
            break;
        }
    }

    if saw_patch_tag {
        after_last_patch_prefix.to_owned()
    } else {
        rest.to_owned()
    }
}

fn strip_reply_prefix_token<'a>(original: &'a str, lower: &str) -> Option<&'a str> {
    for prefix in ["re:", "aw:", "fwd:"] {
        if lower.starts_with(prefix) {
            return Some(&original[prefix.len()..]);
        }
    }
    None
}

fn is_patch_subject_tag(tag: &str) -> bool {
    tag.split_whitespace().any(|tok| {
        tok.eq_ignore_ascii_case("patch")
            || tok.eq_ignore_ascii_case("rfc")
            || tok.eq_ignore_ascii_case("resend")
            || is_patch_version_token(tok)
            || is_patch_fraction_token(tok)
    })
}

fn is_patch_version_token(tok: &str) -> bool {
    let digits = if let Some(rest) = tok.strip_prefix('v').or_else(|| tok.strip_prefix('V')) {
        rest
    } else if tok
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("patchv"))
    {
        &tok[6..]
    } else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<u32>().ok().is_some_and(|v| v > 0)
}

fn is_patch_fraction_token(tok: &str) -> bool {
    let Some((a, b)) = tok.split_once('/') else {
        return false;
    };
    if a.is_empty()
        || b.is_empty()
        || !a.bytes().all(|c| c.is_ascii_digit())
        || !b.bytes().all(|c| c.is_ascii_digit())
    {
        return false;
    }
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(idx), Ok(total)) => total > 0 && idx <= total,
        _ => false,
    }
}
