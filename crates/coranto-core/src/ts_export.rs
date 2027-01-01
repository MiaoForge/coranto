use crate::inbox::{
    CompilationStatsDto, PrLabelDto, PrPageRequest, PrPageResponse, PrRefreshRequest,
    PrRefreshStatus, ProjectStorageDto, StorageAction, StorageDetailsDto, StorageEntryDto,
    StorageTreeDto,
};
use std::fs;
use std::path::PathBuf;

use ts_rs::{Config, TS};

use crate::{
    AcpPermissionDecision, AcpSessionEvent, AgentActionDto, AgentBuildNoteDto,
    AgentContextAttachment, AgentModelDto, AgentModelSelection, AgentProviderChoice,
    AgentProvidersResponse, AgentReviewCommentDto, AgentReviewSeverity, AgentReviewSide,
    AgentRunDto, AgentRunStatus, AgentSuggestionDecision, AgentSuggestionStatus,
    AgentSuggestionsResponse, AgentTranslationConfigDto, ApiErrorBody, ApiProviderConfigDto,
    ApiProviderConfigUpdate, AuditEventKind, AuthorChecklistEntryDto, AuthorFeedbackChecklistDto,
    AuthorFeedbackKind, AuthorFeedbackSelectionDto, AuthorIterationRequest,
    AuthorIterationResultDto, AuthorVerificationOutcomeDto, AuthorVersionBumpDto,
    B4TrailersUpdateRequest, B4TrailersUpdateResponse, BuildLogStream, BuildRecipeDto,
    BuildRecipeKind, BuildRecipeStepDto, BuildRunListResponse, CancelEnsembleRunResponse,
    CheckpatchDiagnosticDto, CheckpatchSeverity, CollectedTrailerDto, ConfirmCheckResponse,
    ContextExpandDirection, CoverLetterDraftDto, CreateBuildRecipeRequest, CreateRepositoryRequest,
    CreateSessionRequest, CreateSubscriptionRequest, DaemonHealth, DaemonInfo,
    DeleteReplyDraftResponse, DiagnosticLogBundleDto, DiffContextLineDto, DiffContextResponse,
    DiffContextSide, DiffFileDto, DiffFileStatus, DiffHunkDto, DiffLineDto, DiffLineKind,
    DiscoveredMailingListDto, DiscoveredMailingListsResponse, DiscussionMessageDto,
    DraftDryRunRequest, DraftDryRunResponse, DraftInlineCommentDto, EnsembleClusterDecisionKind,
    EnsembleClusterDecisionRequest, EnsembleClusterDecisionResponse, EnsembleClusterDto,
    EnsembleClusterKind, EnsembleDiffTruncationDto, EnsembleFindingCategory, EnsembleFindingDto,
    EnsembleFindingSeverity, EnsembleProviderAttributionDto, EnsembleProviderOutcomeDto,
    EnsembleProviderStatus, EnsembleRunListResponse, EnsembleRunRecordDto, EnsembleRunResultDto,
    EnsembleRunStatus, EnsembleStance, EnsembleStanceGroupDto, ExportBuildRecipeDto,
    ExportDraftDto, ExportRepositoryDto, ExportRoleOverrideDto, ExportSubscriptionDto,
    ExportTriageOverrideDto, ExportViewedFileDto, FileLineRef, FrontendLogEventRequest,
    FrontendLogEventResponse, GetReplyDraftResponse, GithubAuthAccountDto,
    GithubAuthStatusResponse, GithubDiffSide, GithubHeadFreshnessDto, GithubInlineCommentDto,
    GithubRepoSearchItemDto, GithubRepoSearchResponse, GithubReviewDecision,
    GithubReviewSubmissionDto, GithubReviewSubmissionStatus, GithubThreadOperation,
    InboxItemSummaryDto, InboxListResponse, InboxTriageFilter, InboxView, InspectLocalRepoRequest,
    InspectLocalRepoResponse, IssueApprovalTokenRequest, IssueApprovalTokenResponse,
    ItemDetailResponse, ItemDiffResponse, ItemDiscussionResponse, ItemRole,
    ListTranslationModelsRequest, ListTranslationModelsResponse, LocalGitRemoteDto, LogEntryDto,
    LogFormat, LogLevel, LogListResponse, MailTrailer, MailingListPatchDto, NavigationTargetDto,
    OutboundActionKind, OutboundMailDeliveryDto, OutboundMailDeliveryStatus,
    OutboundMailMessageRecordDto, OutboundMailMessageStatus, OutboundMailTransport,
    OutboundPayloadDto, PinnedRepoTileDto, PinnedRepoTilesResponse, PrChecksState,
    PreSendCheckRequest, PreSendCheckResponse, PreSendIssueDto, PreSendIssueSeverity,
    PreSendValidationOptionsDto, PrepareWorktreeRequest, ProtocolKind, ProviderAuthState,
    ProviderKind, ProviderStatusDto, PtyClientFrame, PtyServerFrame, RangeDiffEntryDto,
    RangeDiffEntryStatus, RangeDiffResponse, ReplyDraftDto, RepositoryDto,
    ResumeOutboundMailPreflightRequest, ResumeOutboundMailPreflightResponse,
    ResumeOutboundMailRequest, SandboxBackendKind, SandboxDiagnosticsDto, SaveCoverLetterRequest,
    SaveCoverLetterResponse, SaveReplyDraftRequest, SaveReplyDraftResponse,
    SaveTranslationSettingsRequest, SendOutboundMailRequest, SendOutboundMailResponse,
    SeriesChangelogEntryDto, SeriesCheckpatchRequest, SeriesCheckpatchResponse, SeriesCommitDto,
    SeriesMaintainersRequest, SeriesMaintainersResponse, SeriesPreflightRequest,
    SeriesPreflightResponse, SeriesPrepResponse, SeriesRecipientDto, SeriesReorderRequest,
    SeriesReorderResponse, SeriesToolAvailabilityDto, SeriesToolStatusDto, SessionInfo,
    SetFileViewedRequest, SetFileViewedResponse, StartAgentRunRequest, StartBuildRequest,
    StartEnsembleRunRequest, StateExportDto, SubmitGithubPrReviewRequest,
    SubmitGithubPrReviewResponse, SubscriptionDto, SubscriptionKind, SwitchGithubAccountRequest,
    SyncRunResultDto, SyncStatus, TrailerProvenance, TranslateDraftRequest, TranslateDraftResponse,
    TranslateMode, TranslateTargetKind, TranslateTextRequest, TranslateTextResponse,
    TranslationModelDto, TranslationModelInfoRequest, TranslationModelInfoResponse,
    TranslationProbeRequest, TranslationProbeResponse, TranslationSettingsDto, TranslationVendor,
    TriageAction, TriageActionRequest, TriageMutationResponse, TriageState, UnavailableReason,
    UpdateAgentSuggestionRequest, UpdateAgentSuggestionResponse, UpdateBuildRecipeRequest,
    UpdateItemReadStateRequest, UpdateItemReadStateResponse, UpdateItemRoleRequest,
    UpdateRepositoryRequest, UpdateSubscriptionRequest, VerificationRunDto, VerificationRunStatus,
    VerificationRunStepDto, VerificationSource, VerificationStepStatus, WorkbenchChangeKind,
    WorktreeDiskSummaryDto, WorktreeDto, WorktreeListResponse, WorktreeStatus, WsClientMessage,
    WsServerEvent,
};

fn export_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("frontend")
        .join("src")
        .join("generated")
}

/// Exports all shared Rust contract types into `frontend/src/generated/`
/// deterministically regardless of the current working directory.
///
/// Running inside a single test avoids concurrent file writes across types
/// sharing dependencies and guarantees identical output across repeated runs.
#[test]
fn export_ts_bindings() {
    let out_dir = export_dir();
    fs::create_dir_all(&out_dir).expect("create ts-rs output directory");

    let cfg = Config::new().with_out_dir(&out_dir);

    type ExportFn = fn(&Config) -> Result<(), ts_rs::ExportError>;
    let exports: Vec<(&str, ExportFn)> = vec![
        ("UpdateStatus", crate::update::UpdateStatus::export_all),
        ("UpdateCheck", crate::update::UpdateCheck::export_all),
        ("TokenCounts", crate::usage::TokenCounts::export_all),
        ("TokenSample", crate::usage::TokenSample::export_all),
        ("SessionUsage", crate::usage::SessionUsage::export_all),
        ("QuotaWindow", crate::usage::QuotaWindow::export_all),
        ("IndexAction", crate::workbench::IndexAction::export_all),
        ("IndexStatus", crate::workbench::IndexStatus::export_all),
        ("IndexProgress", crate::workbench::IndexProgress::export_all),
        ("IndexSnapshot", crate::workbench::IndexSnapshot::export_all),
        ("SourceAction", crate::workbench::SourceAction::export_all),
        (
            "SourceAnalysis",
            crate::workbench::SourceAnalysis::export_all,
        ),
        (
            "SourceDiagnostic",
            crate::workbench::SourceDiagnostic::export_all,
        ),
        ("SymbolKind", crate::workbench::SymbolKind::export_all),
        ("SourceQuery", crate::workbench::SourceQuery::export_all),
        ("SourceSymbols", crate::workbench::SourceSymbols::export_all),
        (
            "SymbolLocation",
            crate::workbench::SymbolLocation::export_all,
        ),
        (
            "SourceCompletion",
            crate::workbench::SourceCompletion::export_all,
        ),
        ("SourceRequest", crate::workbench::SourceRequest::export_all),
        (
            "SourceResponse",
            crate::workbench::SourceResponse::export_all,
        ),
        ("WorkspaceChat", crate::workbench::WorkspaceChat::export_all),
        (
            "WorkspaceSession",
            crate::workbench::WorkspaceSession::export_all,
        ),
        ("WorkspaceTurn", crate::workbench::WorkspaceTurn::export_all),
        ("LocalScope", crate::workbench::LocalScope::export_all),
        ("LocalAction", crate::workbench::LocalAction::export_all),
        (
            "WorkbenchRequest",
            crate::workbench::WorkbenchRequest::export_all,
        ),
        ("LocalCheckout", crate::workbench::LocalCheckout::export_all),
        (
            "WorkbenchResponse",
            crate::workbench::WorkbenchResponse::export_all,
        ),
        ("UsageReport", crate::usage::UsageReport::export_all),
        ("AcpPermissionDecision", AcpPermissionDecision::export_all),
        ("AcpSessionEvent", AcpSessionEvent::export_all),
        ("AgentBuildNoteDto", AgentBuildNoteDto::export_all),
        ("AgentContextAttachment", AgentContextAttachment::export_all),
        ("AgentProviderChoice", AgentProviderChoice::export_all),
        ("AgentModelDto", AgentModelDto::export_all),
        ("AgentModelSelection", AgentModelSelection::export_all),
        (
            "ProviderPreferences",
            crate::mcp::ProviderPreferences::export_all,
        ),
        ("ProviderProbe", crate::mcp::ProviderProbe::export_all),
        (
            "ProviderProbeResult",
            crate::mcp::ProviderProbeResult::export_all,
        ),
        ("AgentProvidersResponse", AgentProvidersResponse::export_all),
        ("AgentReviewCommentDto", AgentReviewCommentDto::export_all),
        ("AgentReviewSeverity", AgentReviewSeverity::export_all),
        ("AgentReviewSide", AgentReviewSide::export_all),
        ("AgentActionDto", AgentActionDto::export_all),
        ("AgentRunDto", AgentRunDto::export_all),
        ("AgentRunStatus", AgentRunStatus::export_all),
        (
            "AgentSuggestionDecision",
            AgentSuggestionDecision::export_all,
        ),
        ("AgentSuggestionStatus", AgentSuggestionStatus::export_all),
        (
            "AgentSuggestionsResponse",
            AgentSuggestionsResponse::export_all,
        ),
        ("ApiErrorBody", ApiErrorBody::export_all),
        ("AuditEventKind", AuditEventKind::export_all),
        (
            "AuthorChecklistEntryDto",
            AuthorChecklistEntryDto::export_all,
        ),
        (
            "AuthorFeedbackChecklistDto",
            AuthorFeedbackChecklistDto::export_all,
        ),
        ("AuthorFeedbackKind", AuthorFeedbackKind::export_all),
        (
            "AuthorFeedbackSelectionDto",
            AuthorFeedbackSelectionDto::export_all,
        ),
        ("AuthorIterationRequest", AuthorIterationRequest::export_all),
        (
            "AuthorIterationResultDto",
            AuthorIterationResultDto::export_all,
        ),
        (
            "AuthorVerificationOutcomeDto",
            AuthorVerificationOutcomeDto::export_all,
        ),
        ("AuthorVersionBumpDto", AuthorVersionBumpDto::export_all),
        (
            "B4TrailersUpdateRequest",
            B4TrailersUpdateRequest::export_all,
        ),
        (
            "B4TrailersUpdateResponse",
            B4TrailersUpdateResponse::export_all,
        ),
        ("BuildLogStream", BuildLogStream::export_all),
        ("BuildRecipeDto", BuildRecipeDto::export_all),
        ("BuildRecipeKind", BuildRecipeKind::export_all),
        ("BuildRecipeStepDto", BuildRecipeStepDto::export_all),
        ("BuildRunListResponse", BuildRunListResponse::export_all),
        (
            "CancelEnsembleRunResponse",
            CancelEnsembleRunResponse::export_all,
        ),
        (
            "CheckpatchDiagnosticDto",
            CheckpatchDiagnosticDto::export_all,
        ),
        ("CheckpatchSeverity", CheckpatchSeverity::export_all),
        ("CollectedTrailerDto", CollectedTrailerDto::export_all),
        ("ConfirmCheckResponse", ConfirmCheckResponse::export_all),
        ("ContextExpandDirection", ContextExpandDirection::export_all),
        ("CoverLetterDraftDto", CoverLetterDraftDto::export_all),
        (
            "CreateBuildRecipeRequest",
            CreateBuildRecipeRequest::export_all,
        ),
        (
            "CreateRepositoryRequest",
            CreateRepositoryRequest::export_all,
        ),
        ("CreateSessionRequest", CreateSessionRequest::export_all),
        (
            "CreateSubscriptionRequest",
            CreateSubscriptionRequest::export_all,
        ),
        ("DaemonHealth", DaemonHealth::export_all),
        ("DaemonInfo", DaemonInfo::export_all),
        (
            "DeleteReplyDraftResponse",
            DeleteReplyDraftResponse::export_all,
        ),
        ("DiagnosticLogBundleDto", DiagnosticLogBundleDto::export_all),
        ("DiffContextLineDto", DiffContextLineDto::export_all),
        ("DiffContextResponse", DiffContextResponse::export_all),
        ("DiffContextSide", DiffContextSide::export_all),
        ("DiffFileDto", DiffFileDto::export_all),
        ("DiffFileStatus", DiffFileStatus::export_all),
        ("DiffHunkDto", DiffHunkDto::export_all),
        ("DiffLineDto", DiffLineDto::export_all),
        ("DiffLineKind", DiffLineKind::export_all),
        (
            "DiscoveredMailingListDto",
            DiscoveredMailingListDto::export_all,
        ),
        (
            "DiscoveredMailingListsResponse",
            DiscoveredMailingListsResponse::export_all,
        ),
        ("DiscussionMessageDto", DiscussionMessageDto::export_all),
        ("DraftDryRunRequest", DraftDryRunRequest::export_all),
        ("DraftDryRunResponse", DraftDryRunResponse::export_all),
        ("DraftInlineCommentDto", DraftInlineCommentDto::export_all),
        (
            "EnsembleClusterDecisionKind",
            EnsembleClusterDecisionKind::export_all,
        ),
        (
            "EnsembleClusterDecisionRequest",
            EnsembleClusterDecisionRequest::export_all,
        ),
        (
            "EnsembleClusterDecisionResponse",
            EnsembleClusterDecisionResponse::export_all,
        ),
        ("EnsembleClusterDto", EnsembleClusterDto::export_all),
        ("EnsembleClusterKind", EnsembleClusterKind::export_all),
        (
            "EnsembleDiffTruncationDto",
            EnsembleDiffTruncationDto::export_all,
        ),
        (
            "EnsembleFindingCategory",
            EnsembleFindingCategory::export_all,
        ),
        ("EnsembleFindingDto", EnsembleFindingDto::export_all),
        (
            "EnsembleFindingSeverity",
            EnsembleFindingSeverity::export_all,
        ),
        (
            "EnsembleProviderAttributionDto",
            EnsembleProviderAttributionDto::export_all,
        ),
        (
            "EnsembleProviderOutcomeDto",
            EnsembleProviderOutcomeDto::export_all,
        ),
        ("EnsembleProviderStatus", EnsembleProviderStatus::export_all),
        (
            "EnsembleRunListResponse",
            EnsembleRunListResponse::export_all,
        ),
        ("EnsembleRunRecordDto", EnsembleRunRecordDto::export_all),
        ("EnsembleRunResultDto", EnsembleRunResultDto::export_all),
        ("EnsembleRunStatus", EnsembleRunStatus::export_all),
        ("EnsembleStance", EnsembleStance::export_all),
        ("EnsembleStanceGroupDto", EnsembleStanceGroupDto::export_all),
        ("ExportBuildRecipeDto", ExportBuildRecipeDto::export_all),
        ("ExportDraftDto", ExportDraftDto::export_all),
        ("ExportRepositoryDto", ExportRepositoryDto::export_all),
        ("ExportRoleOverrideDto", ExportRoleOverrideDto::export_all),
        ("ExportSubscriptionDto", ExportSubscriptionDto::export_all),
        (
            "ExportTriageOverrideDto",
            ExportTriageOverrideDto::export_all,
        ),
        ("ExportViewedFileDto", ExportViewedFileDto::export_all),
        ("FileLineRef", FileLineRef::export_all),
        (
            "FrontendLogEventRequest",
            FrontendLogEventRequest::export_all,
        ),
        (
            "FrontendLogEventResponse",
            FrontendLogEventResponse::export_all,
        ),
        ("GetReplyDraftResponse", GetReplyDraftResponse::export_all),
        ("GithubAuthAccountDto", GithubAuthAccountDto::export_all),
        (
            "GithubAuthStatusResponse",
            GithubAuthStatusResponse::export_all,
        ),
        ("GithubDiffSide", GithubDiffSide::export_all),
        ("GithubHeadFreshnessDto", GithubHeadFreshnessDto::export_all),
        ("GithubInlineCommentDto", GithubInlineCommentDto::export_all),
        (
            "GithubRepoSearchItemDto",
            GithubRepoSearchItemDto::export_all,
        ),
        (
            "GithubRepoSearchResponse",
            GithubRepoSearchResponse::export_all,
        ),
        ("GithubThreadOperation", GithubThreadOperation::export_all),
        ("GithubReviewDecision", GithubReviewDecision::export_all),
        (
            "GithubReviewSubmissionDto",
            GithubReviewSubmissionDto::export_all,
        ),
        (
            "GithubReviewSubmissionStatus",
            GithubReviewSubmissionStatus::export_all,
        ),
        ("InboxItemSummaryDto", InboxItemSummaryDto::export_all),
        ("PrRefreshRequest", PrRefreshRequest::export_all),
        ("PrRefreshStatus", PrRefreshStatus::export_all),
        ("PrPageRequest", PrPageRequest::export_all),
        ("PrPageResponse", PrPageResponse::export_all),
        ("PrLabelDto", PrLabelDto::export_all),
        ("ProjectStorageDto", ProjectStorageDto::export_all),
        ("CompilationStatsDto", CompilationStatsDto::export_all),
        ("StorageAction", StorageAction::export_all),
        ("StorageDetailsDto", StorageDetailsDto::export_all),
        ("StorageEntryDto", StorageEntryDto::export_all),
        ("StorageTreeDto", StorageTreeDto::export_all),
        ("InboxListResponse", InboxListResponse::export_all),
        ("InboxTriageFilter", InboxTriageFilter::export_all),
        ("InboxView", InboxView::export_all),
        (
            "InspectLocalRepoRequest",
            InspectLocalRepoRequest::export_all,
        ),
        (
            "InspectLocalRepoResponse",
            InspectLocalRepoResponse::export_all,
        ),
        (
            "IssueApprovalTokenRequest",
            IssueApprovalTokenRequest::export_all,
        ),
        (
            "IssueApprovalTokenResponse",
            IssueApprovalTokenResponse::export_all,
        ),
        ("ItemDetailResponse", ItemDetailResponse::export_all),
        ("ItemDiffResponse", ItemDiffResponse::export_all),
        ("ItemDiscussionResponse", ItemDiscussionResponse::export_all),
        ("ItemRole", ItemRole::export_all),
        ("LocalGitRemoteDto", LocalGitRemoteDto::export_all),
        ("LogEntryDto", LogEntryDto::export_all),
        ("LogFormat", LogFormat::export_all),
        ("LogLevel", LogLevel::export_all),
        ("LogListResponse", LogListResponse::export_all),
        ("MailTrailer", MailTrailer::export_all),
        ("MailingListPatchDto", MailingListPatchDto::export_all),
        ("NavigationTargetDto", NavigationTargetDto::export_all),
        ("OutboundActionKind", OutboundActionKind::export_all),
        (
            "OutboundMailDeliveryDto",
            OutboundMailDeliveryDto::export_all,
        ),
        (
            "OutboundMailDeliveryStatus",
            OutboundMailDeliveryStatus::export_all,
        ),
        (
            "OutboundMailMessageRecordDto",
            OutboundMailMessageRecordDto::export_all,
        ),
        (
            "OutboundMailMessageStatus",
            OutboundMailMessageStatus::export_all,
        ),
        ("OutboundMailTransport", OutboundMailTransport::export_all),
        ("OutboundPayloadDto", OutboundPayloadDto::export_all),
        ("PinnedRepoTileDto", PinnedRepoTileDto::export_all),
        (
            "PinnedRepoTilesResponse",
            PinnedRepoTilesResponse::export_all,
        ),
        ("PreSendCheckRequest", PreSendCheckRequest::export_all),
        ("PreSendCheckResponse", PreSendCheckResponse::export_all),
        ("PreSendIssueDto", PreSendIssueDto::export_all),
        ("PreSendIssueSeverity", PreSendIssueSeverity::export_all),
        (
            "PreSendValidationOptionsDto",
            PreSendValidationOptionsDto::export_all,
        ),
        ("PrChecksState", PrChecksState::export_all),
        ("PrepareWorktreeRequest", PrepareWorktreeRequest::export_all),
        ("ProtocolKind", ProtocolKind::export_all),
        ("ProviderAuthState", ProviderAuthState::export_all),
        ("ProviderKind", ProviderKind::export_all),
        ("ProviderStatusDto", ProviderStatusDto::export_all),
        ("PtyClientFrame", PtyClientFrame::export_all),
        ("PtyServerFrame", PtyServerFrame::export_all),
        ("RangeDiffEntryDto", RangeDiffEntryDto::export_all),
        ("RangeDiffEntryStatus", RangeDiffEntryStatus::export_all),
        ("RangeDiffResponse", RangeDiffResponse::export_all),
        ("ReplyDraftDto", ReplyDraftDto::export_all),
        ("RepositoryDto", RepositoryDto::export_all),
        (
            "ResumeOutboundMailPreflightRequest",
            ResumeOutboundMailPreflightRequest::export_all,
        ),
        (
            "ResumeOutboundMailPreflightResponse",
            ResumeOutboundMailPreflightResponse::export_all,
        ),
        (
            "ResumeOutboundMailRequest",
            ResumeOutboundMailRequest::export_all,
        ),
        ("SandboxBackendKind", SandboxBackendKind::export_all),
        ("SandboxDiagnosticsDto", SandboxDiagnosticsDto::export_all),
        ("SaveCoverLetterRequest", SaveCoverLetterRequest::export_all),
        (
            "SaveCoverLetterResponse",
            SaveCoverLetterResponse::export_all,
        ),
        ("SaveReplyDraftRequest", SaveReplyDraftRequest::export_all),
        ("SaveReplyDraftResponse", SaveReplyDraftResponse::export_all),
        (
            "SendOutboundMailRequest",
            SendOutboundMailRequest::export_all,
        ),
        (
            "SendOutboundMailResponse",
            SendOutboundMailResponse::export_all,
        ),
        (
            "SeriesChangelogEntryDto",
            SeriesChangelogEntryDto::export_all,
        ),
        (
            "SeriesCheckpatchRequest",
            SeriesCheckpatchRequest::export_all,
        ),
        (
            "SeriesCheckpatchResponse",
            SeriesCheckpatchResponse::export_all,
        ),
        ("SeriesCommitDto", SeriesCommitDto::export_all),
        (
            "SeriesMaintainersRequest",
            SeriesMaintainersRequest::export_all,
        ),
        (
            "SeriesMaintainersResponse",
            SeriesMaintainersResponse::export_all,
        ),
        ("SeriesPreflightRequest", SeriesPreflightRequest::export_all),
        (
            "SeriesPreflightResponse",
            SeriesPreflightResponse::export_all,
        ),
        ("SeriesPrepResponse", SeriesPrepResponse::export_all),
        ("SeriesRecipientDto", SeriesRecipientDto::export_all),
        ("SeriesReorderRequest", SeriesReorderRequest::export_all),
        ("SeriesReorderResponse", SeriesReorderResponse::export_all),
        (
            "SeriesToolAvailabilityDto",
            SeriesToolAvailabilityDto::export_all,
        ),
        ("SeriesToolStatusDto", SeriesToolStatusDto::export_all),
        ("SessionInfo", SessionInfo::export_all),
        ("SetFileViewedRequest", SetFileViewedRequest::export_all),
        ("SetFileViewedResponse", SetFileViewedResponse::export_all),
        ("StartAgentRunRequest", StartAgentRunRequest::export_all),
        ("StartBuildRequest", StartBuildRequest::export_all),
        (
            "StartEnsembleRunRequest",
            StartEnsembleRunRequest::export_all,
        ),
        ("StateExportDto", StateExportDto::export_all),
        (
            "SubmitGithubPrReviewRequest",
            SubmitGithubPrReviewRequest::export_all,
        ),
        (
            "SubmitGithubPrReviewResponse",
            SubmitGithubPrReviewResponse::export_all,
        ),
        ("SubscriptionDto", SubscriptionDto::export_all),
        ("SubscriptionKind", SubscriptionKind::export_all),
        (
            "SwitchGithubAccountRequest",
            SwitchGithubAccountRequest::export_all,
        ),
        ("SyncRunResultDto", SyncRunResultDto::export_all),
        ("SyncStatus", SyncStatus::export_all),
        ("TrailerProvenance", TrailerProvenance::export_all),
        ("TranslateDraftRequest", TranslateDraftRequest::export_all),
        ("TranslateDraftResponse", TranslateDraftResponse::export_all),
        ("TranslateMode", TranslateMode::export_all),
        ("TranslateTargetKind", TranslateTargetKind::export_all),
        ("TranslateTextRequest", TranslateTextRequest::export_all),
        ("TranslateTextResponse", TranslateTextResponse::export_all),
        ("TranslationVendor", TranslationVendor::export_all),
        (
            "AgentTranslationConfigDto",
            AgentTranslationConfigDto::export_all,
        ),
        ("ApiProviderConfigDto", ApiProviderConfigDto::export_all),
        (
            "ApiProviderConfigUpdate",
            ApiProviderConfigUpdate::export_all,
        ),
        (
            "ListTranslationModelsRequest",
            ListTranslationModelsRequest::export_all,
        ),
        (
            "ListTranslationModelsResponse",
            ListTranslationModelsResponse::export_all,
        ),
        ("TranslationModelDto", TranslationModelDto::export_all),
        (
            "TranslationModelInfoRequest",
            TranslationModelInfoRequest::export_all,
        ),
        (
            "TranslationModelInfoResponse",
            TranslationModelInfoResponse::export_all,
        ),
        (
            "SaveTranslationSettingsRequest",
            SaveTranslationSettingsRequest::export_all,
        ),
        (
            "TranslationProbeRequest",
            TranslationProbeRequest::export_all,
        ),
        (
            "TranslationProbeResponse",
            TranslationProbeResponse::export_all,
        ),
        ("TranslationSettingsDto", TranslationSettingsDto::export_all),
        ("TriageAction", TriageAction::export_all),
        ("TriageActionRequest", TriageActionRequest::export_all),
        ("TriageMutationResponse", TriageMutationResponse::export_all),
        ("TriageState", TriageState::export_all),
        ("UnavailableReason", UnavailableReason::export_all),
        (
            "UpdateAgentSuggestionRequest",
            UpdateAgentSuggestionRequest::export_all,
        ),
        (
            "UpdateAgentSuggestionResponse",
            UpdateAgentSuggestionResponse::export_all,
        ),
        (
            "UpdateBuildRecipeRequest",
            UpdateBuildRecipeRequest::export_all,
        ),
        (
            "UpdateItemReadStateRequest",
            UpdateItemReadStateRequest::export_all,
        ),
        (
            "UpdateItemReadStateResponse",
            UpdateItemReadStateResponse::export_all,
        ),
        ("UpdateItemRoleRequest", UpdateItemRoleRequest::export_all),
        (
            "UpdateRepositoryRequest",
            UpdateRepositoryRequest::export_all,
        ),
        (
            "UpdateSubscriptionRequest",
            UpdateSubscriptionRequest::export_all,
        ),
        ("VerificationRunDto", VerificationRunDto::export_all),
        ("VerificationRunStatus", VerificationRunStatus::export_all),
        ("VerificationRunStepDto", VerificationRunStepDto::export_all),
        ("VerificationSource", VerificationSource::export_all),
        ("VerificationStepStatus", VerificationStepStatus::export_all),
        ("WorktreeDiskSummaryDto", WorktreeDiskSummaryDto::export_all),
        ("WorktreeDto", WorktreeDto::export_all),
        ("WorktreeListResponse", WorktreeListResponse::export_all),
        ("WorktreeStatus", WorktreeStatus::export_all),
        ("WorkbenchChangeKind", WorkbenchChangeKind::export_all),
        ("WsClientMessage", WsClientMessage::export_all),
        ("WsServerEvent", WsServerEvent::export_all),
    ];

    for (name, export_fn) in &exports {
        export_fn(&cfg).unwrap_or_else(|err| panic!("failed to export {name}: {err}"));
    }

    let mut index = String::from(
        "// This file was generated by `coranto-core` ts-rs export tests. Do not edit manually.\n",
    );
    for (name, _) in &exports {
        index.push_str(&format!("export type {{ {name} }} from \"./{name}\";\n"));
    }

    let index_path = out_dir.join("index.ts");
    fs::write(&index_path, index).expect("write generated index.ts");
}
