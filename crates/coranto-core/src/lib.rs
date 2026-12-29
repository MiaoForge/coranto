pub mod acp;
pub mod api;
pub mod author;
pub mod build;
pub mod diff;
pub mod domain;
pub mod ensemble;
pub mod inbox;
pub mod mcp;
pub mod outbound;
pub mod reply;
pub mod sandbox;
pub mod series;
pub mod worktree;
pub mod ws;

#[cfg(test)]
mod ts_export;

pub use acp::{
    AcpPermissionDecision, AcpSessionEvent, ProviderAuthState, ProviderKind, ProviderStatusDto,
};

pub use api::{
    ApiErrorBody, ConfirmCheckResponse, CreateSessionRequest, DaemonHealth, DaemonInfo,
    SessionInfo, API_VERSION,
};
pub use author::{
    AuthorFeedbackSelectionDto, AuthorIterationRequest, AuthorIterationResultDto,
    AuthorVerificationOutcomeDto, AuthorVersionBumpDto, B4TrailersUpdateRequest,
    B4TrailersUpdateResponse, CollectedTrailerDto, TrailerProvenance,
};
pub use build::{
    evaluate_tested_by_eligibility, format_recipe_command_summary, is_credential_env_key,
    is_sensitive_cli_flag, is_sensitive_export_env_key, redact_cli_arg_secrets, redact_recipe_env,
    BuildLogStream, BuildRecipeDto, BuildRecipeKind, BuildRecipeStepDto, BuildRunListResponse,
    CreateBuildRecipeRequest, StartBuildRequest, UpdateBuildRecipeRequest, VerificationRunDto,
    VerificationRunStatus, VerificationRunStepDto, VerificationSource, VerificationStepStatus,
    REDACTED_VALUE,
};
pub use diff::{
    ContextExpandDirection, DiffContextLineDto, DiffContextResponse, DiffContextSide, DiffFileDto,
    DiffFileStatus, DiffHunkDto, DiffLineDto, DiffLineKind, ItemDiffResponse, RangeDiffEntryDto,
    RangeDiffEntryStatus, RangeDiffResponse, SetFileViewedRequest, SetFileViewedResponse,
    UnavailableReason,
};
pub use domain::{AuditEventKind, FileLineRef, ItemRole, MailTrailer, ProtocolKind, TriageState};
pub use ensemble::{
    CancelEnsembleRunResponse, EnsembleClusterDecisionKind, EnsembleClusterDecisionRequest,
    EnsembleClusterDecisionResponse, EnsembleClusterDto, EnsembleClusterKind,
    EnsembleFindingCategory, EnsembleFindingDto, EnsembleFindingSeverity,
    EnsembleProviderAttributionDto, EnsembleProviderOutcomeDto, EnsembleProviderStatus,
    EnsembleRunListResponse, EnsembleRunRecordDto, EnsembleRunResultDto, EnsembleRunStatus,
    EnsembleStance, EnsembleStanceGroupDto, StartEnsembleRunRequest,
};
pub use inbox::{
    AuthorChecklistEntryDto, AuthorFeedbackChecklistDto, AuthorFeedbackKind,
    CreateRepositoryRequest, CreateSubscriptionRequest, DiscussionMessageDto, ExportBuildRecipeDto,
    ExportDraftDto, ExportRepositoryDto, ExportRoleOverrideDto, ExportSubscriptionDto,
    ExportTriageOverrideDto, ExportViewedFileDto, InboxItemSummaryDto, InboxListResponse,
    InboxTriageFilter, InboxView, ItemDetailResponse, ItemDiscussionResponse, NavigationTargetDto,
    PinnedRepoTileDto, PinnedRepoTilesResponse, RepositoryDto, StateExportDto, SubscriptionDto,
    SubscriptionKind, SyncRunResultDto, SyncStatus, TriageAction, TriageActionRequest,
    TriageMutationResponse, UpdateItemRoleRequest, UpdateRepositoryRequest,
    UpdateSubscriptionRequest,
};
pub use mcp::{
    AgentBuildNoteDto, AgentContextAttachment, AgentProviderChoice, AgentReviewCommentDto,
    AgentReviewSeverity, AgentReviewSide, AgentRunDto, AgentRunStatus, AgentSuggestionDecision,
    AgentSuggestionStatus, AgentSuggestionsResponse, StartAgentRunRequest, TranslateDraftRequest,
    TranslateDraftResponse, TranslateTargetKind, UpdateAgentSuggestionRequest,
    UpdateAgentSuggestionResponse, AGENT_BUILD_NOTE_SOURCE,
};
pub use outbound::{
    has_header_control_chars, is_valid_commit_sha_40, split_optional_cover_subject,
    strip_patch_subject_prefix, FakeSendRequest, FakeSendResponse, GithubDiffSide,
    GithubHeadFreshnessDto, GithubInlineCommentDto, GithubReviewDecision,
    GithubReviewSubmissionDto, GithubReviewSubmissionStatus, IssueApprovalTokenRequest,
    IssueApprovalTokenResponse, MailingListPatchDto, OutboundActionKind, OutboundMailDeliveryDto,
    OutboundMailDeliveryStatus, OutboundMailMessageRecordDto, OutboundMailMessageStatus,
    OutboundMailTransport, OutboundPayloadDto, PreSendCheckRequest, PreSendCheckResponse,
    PreSendIssueDto, PreSendIssueSeverity, PreSendValidationOptionsDto, ResumeOutboundMailRequest,
    SendOutboundMailRequest, SendOutboundMailResponse, SubmitGithubPrReviewRequest,
    SubmitGithubPrReviewResponse, COMMIT_SHA_HEX_LEN,
};
pub use reply::{
    DeleteReplyDraftResponse, DraftDryRunRequest, DraftDryRunResponse, DraftInlineCommentDto,
    GetReplyDraftResponse, ReplyDraftDto, SaveReplyDraftRequest, SaveReplyDraftResponse,
};
pub use sandbox::{SandboxBackendKind, SandboxDiagnosticsDto};
pub use series::{
    CheckpatchDiagnosticDto, CheckpatchSeverity, CoverLetterDraftDto, SaveCoverLetterRequest,
    SaveCoverLetterResponse, SeriesChangelogEntryDto, SeriesCheckpatchRequest,
    SeriesCheckpatchResponse, SeriesCommitDto, SeriesMaintainersRequest, SeriesMaintainersResponse,
    SeriesPreflightRequest, SeriesPreflightResponse, SeriesPrepResponse, SeriesRecipientDto,
    SeriesReorderRequest, SeriesReorderResponse, SeriesToolAvailabilityDto, SeriesToolStatusDto,
};
pub use worktree::{
    PrepareWorktreeRequest, WorktreeDiskSummaryDto, WorktreeDto, WorktreeListResponse,
    WorktreeStatus,
};
pub use ws::{PtyClientFrame, PtyServerFrame, WsClientMessage, WsServerEvent};

/// Core domain error shared across Coranto crates.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("internal error: {0}")]
    Internal(String),
}
