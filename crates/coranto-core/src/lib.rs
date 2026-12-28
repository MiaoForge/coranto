pub mod acp;
pub mod api;
pub mod diff;
pub mod domain;
pub mod ensemble;
pub mod inbox;
pub mod outbound;
pub mod sandbox;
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
pub use diff::{
    ContextExpandDirection, DiffContextLineDto, DiffContextResponse, DiffContextSide, DiffFileDto,
    DiffFileStatus, DiffHunkDto, DiffLineDto, DiffLineKind, ItemDiffResponse, RangeDiffEntryDto,
    RangeDiffEntryStatus, RangeDiffResponse, SetFileViewedRequest, SetFileViewedResponse,
    UnavailableReason,
};
pub use domain::{AuditEventKind, FileLineRef, ItemRole, MailTrailer, ProtocolKind, TriageState};
pub use ensemble::{
    EnsembleClusterDto, EnsembleClusterKind, EnsembleFindingCategory, EnsembleFindingDto,
    EnsembleFindingSeverity, EnsembleProviderAttributionDto, EnsembleProviderOutcomeDto,
    EnsembleProviderStatus, EnsembleRunResultDto, EnsembleStance, EnsembleStanceGroupDto,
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
pub use outbound::{
    FakeSendRequest, FakeSendResponse, GithubDiffSide, GithubInlineCommentDto,
    GithubReviewDecision, IssueApprovalTokenRequest, IssueApprovalTokenResponse,
    MailingListPatchDto, OutboundActionKind, OutboundPayloadDto, PreSendCheckRequest,
    PreSendCheckResponse, PreSendIssueDto, PreSendIssueSeverity, PreSendValidationOptionsDto,
};
pub use sandbox::{SandboxBackendKind, SandboxDiagnosticsDto};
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
