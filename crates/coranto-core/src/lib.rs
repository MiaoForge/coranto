pub mod acp;
pub mod api;
pub mod author;
pub mod build;
pub mod diff;
pub mod domain;
pub mod ensemble;
pub mod env;
pub mod git_ref;
pub mod inbox;
pub mod logging;
pub mod mcp;
pub mod onboarding;
pub mod outbound;
pub mod reply;
pub mod sandbox;
pub mod series;
pub mod translation;
pub mod usage;
pub mod utf8;
pub mod workbench;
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
    EnsembleDiffTruncationDto, EnsembleFindingCategory, EnsembleFindingDto,
    EnsembleFindingSeverity, EnsembleProviderAttributionDto, EnsembleProviderOutcomeDto,
    EnsembleProviderStatus, EnsembleRunListResponse, EnsembleRunRecordDto, EnsembleRunResultDto,
    EnsembleRunStatus, EnsembleStance, EnsembleStanceGroupDto, StartEnsembleRunRequest,
};
pub use env::{
    is_sensitive_env_key, is_sensitive_env_key_str, SCRUBBED_ENV_KEYS, SCRUBBED_ENV_PREFIXES,
};
pub use git_ref::{validate_git_ref, validate_git_ref_strict, MAX_GIT_REF_LEN};
pub use inbox::{
    AuthorChecklistEntryDto, AuthorFeedbackChecklistDto, AuthorFeedbackKind,
    CreateRepositoryRequest, CreateSubscriptionRequest, DiscussionMessageDto, ExportBuildRecipeDto,
    ExportDraftDto, ExportRepositoryDto, ExportRoleOverrideDto, ExportSubscriptionDto,
    ExportTriageOverrideDto, ExportViewedFileDto, InboxItemSummaryDto, InboxListResponse,
    InboxTriageFilter, InboxView, ItemDetailResponse, ItemDiscussionResponse, NavigationTargetDto,
    PinnedRepoTileDto, PinnedRepoTilesResponse, PrChecksState, RepositoryDto, StateExportDto,
    SubscriptionDto, SubscriptionKind, SyncRunResultDto, SyncStatus, TriageAction,
    TriageActionRequest, TriageMutationResponse, UpdateItemReadStateRequest,
    UpdateItemReadStateResponse, UpdateItemRoleRequest, UpdateRepositoryRequest,
    UpdateSubscriptionRequest,
};
pub use logging::{
    DiagnosticLogBundleDto, FrontendLogEventRequest, FrontendLogEventResponse, LogEntryDto,
    LogFormat, LogLevel, LogListResponse,
};
pub use mcp::{
    AgentActionDto, AgentBuildNoteDto, AgentContextAttachment, AgentModelDto, AgentModelSelection,
    AgentProviderChoice, AgentProvidersResponse, AgentReviewCommentDto, AgentReviewSeverity,
    AgentReviewSide, AgentRunDto, AgentRunStatus, AgentSuggestionDecision, AgentSuggestionStatus,
    AgentSuggestionsResponse, StartAgentRunRequest, TranslateDraftRequest, TranslateDraftResponse,
    TranslateTargetKind, UpdateAgentSuggestionRequest, UpdateAgentSuggestionResponse,
    AGENT_BUILD_NOTE_SOURCE,
};
pub use onboarding::{
    DiscoveredMailingListDto, DiscoveredMailingListsResponse, GithubAuthAccountDto,
    GithubAuthStatusResponse, GithubRepoSearchItemDto, GithubRepoSearchResponse,
    InspectLocalRepoRequest, InspectLocalRepoResponse, LocalGitRemoteDto,
    SwitchGithubAccountRequest,
};
pub use outbound::{
    has_header_control_chars, is_valid_commit_sha_40, split_optional_cover_subject,
    strip_patch_subject_prefix, GithubDiffSide, GithubHeadFreshnessDto, GithubInlineCommentDto,
    GithubReviewDecision, GithubReviewSubmissionDto, GithubReviewSubmissionStatus,
    GithubThreadOperation, IssueApprovalTokenRequest, IssueApprovalTokenResponse,
    MailingListPatchDto, OutboundActionKind, OutboundMailDeliveryDto, OutboundMailDeliveryStatus,
    OutboundMailMessageRecordDto, OutboundMailMessageStatus, OutboundMailTransport,
    OutboundPayloadDto, PreSendCheckRequest, PreSendCheckResponse, PreSendIssueDto,
    PreSendIssueSeverity, PreSendValidationOptionsDto, ResumeOutboundMailPreflightRequest,
    ResumeOutboundMailPreflightResponse, ResumeOutboundMailRequest, SendOutboundMailRequest,
    SendOutboundMailResponse, SubmitGithubPrReviewRequest, SubmitGithubPrReviewResponse,
    COMMIT_SHA_HEX_LEN,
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
pub use translation::{
    AgentTranslationConfigDto, ApiProviderConfigDto, ApiProviderConfigUpdate,
    ListTranslationModelsRequest, ListTranslationModelsResponse, SaveTranslationSettingsRequest,
    TranslateMode, TranslateTextRequest, TranslateTextResponse, TranslationModelDto,
    TranslationModelInfoRequest, TranslationModelInfoResponse, TranslationProbeRequest,
    TranslationProbeResponse, TranslationSettingsDto, TranslationVendor, DEFAULT_DEEPSEEK_BASE_URL,
    DEFAULT_DEEPSEEK_MODEL, DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_MODEL, DEFAULT_OLLAMA_BASE_URL,
    DEFAULT_OLLAMA_MODEL, DEFAULT_OPENAI_BASE_URL, DEFAULT_OPENAI_MODEL,
    DEFAULT_OPENROUTER_BASE_URL, DEFAULT_OPENROUTER_MODEL,
};
pub use utf8::{utf8_safe_prefix_len, Utf8StreamDecoder};
pub use worktree::{
    PrepareWorktreeRequest, WorktreeDiskSummaryDto, WorktreeDto, WorktreeListResponse,
    WorktreeStatus,
};
pub use ws::{PtyClientFrame, PtyServerFrame, WorkbenchChangeKind, WsClientMessage, WsServerEvent};
pub mod update;
