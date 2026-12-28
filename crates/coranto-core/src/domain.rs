use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Structured `path:line` or `path:start-end` code reference extracted from email text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
pub struct FileLineRef {
    pub path: String,
    #[ts(type = "number")]
    pub start_line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub end_line: Option<u32>,
}

/// Structured RFC 822 / git patch trailer parsed from a mailing list message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
pub struct MailTrailer {
    pub key: String,
    pub value: String,
}

/// Supported upstream review protocols unified in Coranto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    MailingList,
    GithubPr,
}

impl ProtocolKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MailingList => "mailing_list",
            Self::GithubPr => "github_pr",
        }
    }
}

impl fmt::Display for ProtocolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProtocolKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "mailing_list" => Ok(Self::MailingList),
            "github_pr" => Ok(Self::GithubPr),
            other => Err(format!("unknown protocol kind `{other}`")),
        }
    }
}

/// User relationship to an inbox item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ItemRole {
    ToReview,
    Authored,
    Watching,
}

impl ItemRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ToReview => "to_review",
            Self::Authored => "authored",
            Self::Watching => "watching",
        }
    }
}

impl fmt::Display for ItemRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "to_review" => Ok(Self::ToReview),
            "authored" => Ok(Self::Authored),
            "watching" => Ok(Self::Watching),
            other => Err(format!("unknown item role `{other}`")),
        }
    }
}

/// Inbox triage lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TriageState {
    Inbox,
    Snoozed,
    Muted,
    Archived,
}

impl TriageState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Snoozed => "snoozed",
            Self::Muted => "muted",
            Self::Archived => "archived",
        }
    }
}

impl fmt::Display for TriageState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TriageState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "inbox" => Ok(Self::Inbox),
            "snoozed" => Ok(Self::Snoozed),
            "muted" => Ok(Self::Muted),
            "archived" => Ok(Self::Archived),
            other => Err(format!("unknown triage state `{other}`")),
        }
    }
}

/// Event kinds recorded in the append-only `audit_log` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AuditEventKind {
    HumanDraftEdit,
    DryRunSnapshot,
    ApprovalTokenIssued,
    OutboundSendApproved,
    OutboundBlocked,
    OutboundDeliveryCompleted,
    OutboundDeliveryPartialFailure,
    OutboundDeliveryIndeterminate,
    OutboundDeliveryFailed,
    ItemIngested,
    TriageChanged,
    RoleChanged,
    AuthorIterationRun,
    B4TrailersCollected,
    EnsembleRunSummary,
    EnsembleVoteAdjudicated,
    EnsembleSuggestionAdopted,
    EnsembleSuggestionReturned,
    BuildRecipeChanged,
    BuildRunStarted,
    BuildRunCompleted,
    BuildRunCancelled,
    GithubReviewSubmitted,
    GithubReviewFailed,
    GithubReviewRejected,
    AiSuggestion,
    AiBuildNote,
    HumanEdit,
    PermissionDenied,
    TrailerRejected,
    HumanAdoption,
    HumanReturn,
}

impl AuditEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HumanDraftEdit => "human_draft_edit",
            Self::DryRunSnapshot => "dry_run_snapshot",
            Self::ApprovalTokenIssued => "approval_token_issued",
            Self::OutboundSendApproved => "outbound_send_approved",
            Self::OutboundBlocked => "outbound_blocked",
            Self::OutboundDeliveryCompleted => "outbound_delivery_completed",
            Self::OutboundDeliveryPartialFailure => "outbound_delivery_partial_failure",
            Self::OutboundDeliveryIndeterminate => "outbound_delivery_indeterminate",
            Self::OutboundDeliveryFailed => "outbound_delivery_failed",
            Self::ItemIngested => "item_ingested",
            Self::TriageChanged => "triage_changed",
            Self::RoleChanged => "role_changed",
            Self::AuthorIterationRun => "author_iteration_run",
            Self::B4TrailersCollected => "b4_trailers_collected",
            Self::EnsembleRunSummary => "ensemble_run_summary",
            Self::EnsembleVoteAdjudicated => "ensemble_vote_adjudicated",
            Self::EnsembleSuggestionAdopted => "ensemble_suggestion_adopted",
            Self::EnsembleSuggestionReturned => "ensemble_suggestion_returned",
            Self::BuildRecipeChanged => "build_recipe_changed",
            Self::BuildRunStarted => "build_run_started",
            Self::BuildRunCompleted => "build_run_completed",
            Self::BuildRunCancelled => "build_run_cancelled",
            Self::GithubReviewSubmitted => "github_review_submitted",
            Self::GithubReviewFailed => "github_review_failed",
            Self::GithubReviewRejected => "github_review_rejected",
            Self::AiSuggestion => "ai_suggestion",
            Self::AiBuildNote => "ai_build_note",
            Self::HumanEdit => "human_edit",
            Self::PermissionDenied => "permission_denied",
            Self::TrailerRejected => "trailer_rejected",
            Self::HumanAdoption => "human_adoption",
            Self::HumanReturn => "human_return",
        }
    }
}

impl fmt::Display for AuditEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuditEventKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "human_draft_edit" => Ok(Self::HumanDraftEdit),
            "dry_run_snapshot" => Ok(Self::DryRunSnapshot),
            "approval_token_issued" => Ok(Self::ApprovalTokenIssued),
            "outbound_send_approved" => Ok(Self::OutboundSendApproved),
            "outbound_blocked" => Ok(Self::OutboundBlocked),
            "outbound_delivery_completed" => Ok(Self::OutboundDeliveryCompleted),
            "outbound_delivery_partial_failure" => Ok(Self::OutboundDeliveryPartialFailure),
            "outbound_delivery_indeterminate" => Ok(Self::OutboundDeliveryIndeterminate),
            "outbound_delivery_failed" => Ok(Self::OutboundDeliveryFailed),
            "item_ingested" => Ok(Self::ItemIngested),
            "triage_changed" => Ok(Self::TriageChanged),
            "role_changed" => Ok(Self::RoleChanged),
            "author_iteration_run" => Ok(Self::AuthorIterationRun),
            "b4_trailers_collected" => Ok(Self::B4TrailersCollected),
            "ensemble_run_summary" => Ok(Self::EnsembleRunSummary),
            "ensemble_vote_adjudicated" => Ok(Self::EnsembleVoteAdjudicated),
            "ensemble_suggestion_adopted" => Ok(Self::EnsembleSuggestionAdopted),
            "ensemble_suggestion_returned" => Ok(Self::EnsembleSuggestionReturned),
            "build_recipe_changed" => Ok(Self::BuildRecipeChanged),
            "build_run_started" => Ok(Self::BuildRunStarted),
            "build_run_completed" => Ok(Self::BuildRunCompleted),
            "build_run_cancelled" => Ok(Self::BuildRunCancelled),
            "github_review_submitted" => Ok(Self::GithubReviewSubmitted),
            "github_review_failed" => Ok(Self::GithubReviewFailed),
            "github_review_rejected" => Ok(Self::GithubReviewRejected),
            "ai_suggestion" => Ok(Self::AiSuggestion),
            "ai_build_note" => Ok(Self::AiBuildNote),
            "human_edit" => Ok(Self::HumanEdit),
            "permission_denied" => Ok(Self::PermissionDenied),
            "trailer_rejected" => Ok(Self::TrailerRejected),
            "human_adoption" => Ok(Self::HumanAdoption),
            "human_return" => Ok(Self::HumanReturn),
            other => Err(format!("unknown audit event kind `{other}`")),
        }
    }
}
